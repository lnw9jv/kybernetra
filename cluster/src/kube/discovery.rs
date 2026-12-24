use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::time::Duration;

use ::kube::Client;
use futures::{StreamExt as _, stream};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::APIResourceList;
use kybernetra::catalog::Resource;
use kybernetra::session::{Failure, Skipped};

use super::classify;
use crate::Discovery;

const ACTION: &str = "discover API resources";

/// Longest one group listing or topology link request, retries included, may
/// take. kube
/// sets no read timeout, so a silent connection or a broken aggregated API
/// would otherwise hang the catalog. The shared client config is left alone:
/// watches need long reads.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// The core and group listings have longer: kube refreshes a token with under a
/// minute left inside the request itself, and a plugin gets 30 s.
const REQUIRED_TIMEOUT: Duration = Duration::from_secs(30);
const TIMEOUT_TEXT: &str = "request timed out";
/// Group-version requests in flight at once.
const MAX_CONCURRENT_REQUESTS: usize = 12;
const MAX_TRANSIENT_RETRIES: u32 = 2;
const RETRY_BASE_DELAY: Duration = Duration::from_millis(50);
/// The least a 429 waits when the server's answer does not say how long.
const THROTTLED_DELAY: Duration = Duration::from_secs(1);

/// Lists every kind that supports `list` and `watch`: core `v1`, then each
/// API group's versions, preferred first (custom resources included). A kind
/// served by several versions is listed once, at the first.
///
/// Failures on `/api`, `/api/v1`, or `/apis` fail the whole discovery. Any
/// failure on a group version, a 401 included (a misconfigured aggregated API
/// answers one to valid credentials), skips just that group version and counts
/// its group.
pub async fn discover(client: &Client) -> Result<Discovery, Failure> {
    report_within(client, REQUIRED_TIMEOUT, REQUEST_TIMEOUT).await
}

/// The kinds of [`discover`], with one explicit timeout for every request. A request that exceeds
/// it fails the discovery, or skips the group when it was a group request.
/// Group requests also share an overall deadline of three times that limit,
/// so many silent aggregated APIs cannot hold the catalog for minutes.
///
/// Transient 429, 503, and 504 responses are retried up to
/// `MAX_TRANSIENT_RETRIES` times within the same per-request deadline because
/// the shared client disables kube's hidden `default_retry` layer so watches
/// can surface outages immediately.
pub async fn discover_within(client: &Client, limit: Duration) -> Result<Vec<Resource>, Failure> {
    Ok(report_within(client, limit, limit).await?.resources)
}

/// `required` bounds `/api`, `/api/v1` and `/apis`, `limit` each group request.
async fn report_within(
    client: &Client,
    required: Duration,
    limit: Duration,
) -> Result<Discovery, Failure> {
    let core = within(required, || client.list_core_api_versions()).await?;
    let mut found = match core
        .versions
        .iter()
        .find(|v| *v == "v1")
        .or(core.versions.first())
    {
        Some(version) => {
            let list = within(required, || client.list_core_api_resources(version)).await?;
            resources_from_list(&list, "", version)
        }
        None => Vec::new(),
    };

    let groups = within(required, || client.list_api_groups()).await?;
    // shortcut: healthy groups still queued behind hung ones at the deadline
    // count as unavailable; retry them separately if that shows up.
    let deadline = tokio::time::Instant::now() + limit * 3;
    // shortcut: one request per group version; switch to aggregated discovery
    // (run_aggregated) when large clusters make this slow.
    // Every version is read, the preferred one first: a kind that only an
    // older or newer version serves must not vanish from the picker.
    // Owned (group, version, group_version) triples keep the request futures
    // free of borrows into `groups`, which `spawn` needs to be `Send`.
    let mut wanted: Vec<(String, String, String)> = Vec::new();
    for group in &groups.groups {
        let preferred = group.preferred_version.as_ref().map(|v| &v.group_version);
        let mut versions: Vec<_> = group.versions.iter().collect();
        versions.sort_by_key(|v| Some(&v.group_version) != preferred); // stable: preferred first
        for v in versions {
            wanted.push((
                group.name.clone(),
                v.version.clone(),
                v.group_version.clone(),
            ));
        }
    }
    let requests =
        wanted
            .into_iter()
            .enumerate()
            .map(|(index, (group, version, group_version))| async move {
                let left = deadline.saturating_duration_since(tokio::time::Instant::now());
                let list = if left.is_zero() {
                    Err(Failure::Disconnected(TIMEOUT_TEXT.into()))
                } else {
                    within(limit.min(left), || {
                        client.list_api_group_resources(&group_version)
                    })
                    .await
                };
                (index, group, version, list)
            });
    // One count per group, by its first failure, however many versions failed.
    // Counted even if another version answered: the unread one may serve more.
    let mut failed: BTreeMap<String, bool> = BTreeMap::new(); // group -> forbidden?
    let mut seen: HashSet<(String, String)> = HashSet::new();
    // A bounded few at a time: hundreds at once would be throttled by the
    // server, and each would then lose its 10 s budget waiting. Unordered, so
    // a hung request holds only its own slot; sorted back afterwards so the
    // preferred version still comes first.
    let mut results: Vec<_> = stream::iter(requests)
        .buffer_unordered(MAX_CONCURRENT_REQUESTS)
        .collect()
        .await;
    results.sort_by_key(|(index, ..)| *index);
    for (_, group, version, list) in results {
        match list {
            Ok(list) => {
                for resource in resources_from_list(&list, &group, &version) {
                    // The first version that serves a kind is the one listed.
                    if seen.insert((group.clone(), resource.plural.clone())) {
                        found.push(resource);
                    }
                }
            }
            Err(Failure::Forbidden(_)) => {
                failed.entry(group.clone()).or_insert(true);
            }
            Err(_) => {
                failed.entry(group.clone()).or_insert(false); // timeout, 5xx, a broken aggregated API
            }
        }
    }
    let forbidden = failed.values().filter(|forbidden| **forbidden).count();
    let skipped = Skipped {
        forbidden,
        unavailable: failed.len() - forbidden,
    };
    Ok(Discovery {
        resources: found,
        skipped,
    })
}

fn is_retryable_status(err: &::kube::Error) -> bool {
    matches!(err, ::kube::Error::Api(status) if matches!(status.code, 429 | 503 | 504))
}

fn retry_delay(err: &::kube::Error, attempt: u32) -> Duration {
    let backoff = RETRY_BASE_DELAY.saturating_mul(1 << attempt);
    let ::kube::Error::Api(status) = err else {
        return backoff;
    };
    match status.details.as_ref().map(|d| d.retry_after_seconds) {
        Some(seconds) if seconds > 0 => Duration::from_secs(u64::from(seconds)).max(backoff),
        // kube drops the `Retry-After` header, and a plain-text body has no
        // details, yet a throttled server needs more than the short backoff.
        _ if status.code == 429 => THROTTLED_DELAY.max(backoff),
        _ => backoff,
    }
}

/// Sends a request, again after a short wait while the server says it is busy,
/// all before `deadline`. `None` means the deadline passed.
pub(super) async fn retried<T, Fut>(
    deadline: tokio::time::Instant,
    mut make_request: impl FnMut() -> Fut,
) -> Option<Result<T, ::kube::Error>>
where
    Fut: Future<Output = Result<T, ::kube::Error>>,
{
    let mut attempt = 0;
    loop {
        match tokio::time::timeout_at(deadline, make_request())
            .await
            .ok()?
        {
            Err(err) if attempt < MAX_TRANSIENT_RETRIES && is_retryable_status(&err) => {
                let delay = retry_delay(&err, attempt);
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining <= delay {
                    return Some(Err(err));
                }
                tokio::time::sleep(delay).await;
                // A delayed wakeup can outlast the remaining request budget.
                if tokio::time::Instant::now() >= deadline {
                    return None;
                }
                attempt += 1;
            }
            result => return Some(result),
        }
    }
}

async fn within<T, Fut>(limit: Duration, make_request: impl FnMut() -> Fut) -> Result<T, Failure>
where
    Fut: Future<Output = Result<T, ::kube::Error>>,
{
    match retried(tokio::time::Instant::now() + limit, make_request).await {
        Some(result) => result.map_err(|err| classify(&err, ACTION)),
        None => Err(Failure::Disconnected(TIMEOUT_TEXT.into())),
    }
}

/// The listable and watchable kinds of one `APIResourceList`. Subresources
/// (`pods/log`) and kinds without `list` and `watch` are left out.
pub fn resources_from_list(list: &APIResourceList, group: &str, version: &str) -> Vec<Resource> {
    list.resources
        .iter()
        .filter(|r| !r.name.contains('/'))
        .filter(|r| {
            ["list", "watch"]
                .iter()
                .all(|verb| r.verbs.iter().any(|v| v == verb))
        })
        .map(|r| Resource {
            group: group.into(),
            version: version.into(),
            kind: r.kind.clone(),
            singular: if r.singular_name.is_empty() {
                r.kind.to_lowercase()
            } else {
                r.singular_name.clone()
            },
            plural: r.name.clone(),
            short_names: r.short_names.clone().unwrap_or_default(),
            namespaced: r.namespaced,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn late_wakeup_does_not_start_another_discovery_request() {
        let mut calls = 0;
        let request = within(Duration::from_millis(200), || {
            calls += 1;
            let status = ::kube::core::Status::failure("busy", "ServiceUnavailable").with_code(503);
            std::future::ready(Err::<(), _>(::kube::Error::Api(status.boxed())))
        });
        let mut request = Box::pin(request);
        // Poll through the first response, then skip past both backoff and deadline.
        assert!(futures::poll!(&mut request).is_pending());
        tokio::time::advance(Duration::from_millis(250)).await;
        let result = request.await;
        assert_eq!(calls, 1);
        assert_eq!(result, Err(Failure::Disconnected(TIMEOUT_TEXT.into())));
    }
}
