//! A container's log. Kubernetes serves it by Pod name, so the Pod's UID is
//! checked before the stream opens and again after it: a Pod recreated under
//! the same name is never shown as the old one.

use std::time::Duration;

use ::kube::api::{Api, LogParams};
use ::kube::{Client, Error};
use futures::{AsyncBufReadExt as _, pin_mut};
use k8s_openapi::api::core::v1::{ContainerStatus, Pod};
use kybernetra::logs::{Container, LogEnd, LogEvent, LogRequest, MAX_LINE_BYTES, TAIL_LINES};
use kybernetra::session::Failure;
use kybernetra::topology::{ContainerKind, ObjectRef};
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::discovery::retried;
use super::{classify, plain_reason};

/// The longest a Pod read, or a wait for a previous run's log, may take. As long as
/// the topology source read, because kube refreshes an expired token inside it.
pub(super) const LIMIT: Duration = Duration::from_secs(30);
const TIMEOUT_TEXT: &str = "request timed out";
/// How often, and how far apart, a Pod that still reads as running is read
/// again after its log ended: the kubelet reports that a little later.
const END_CHECKS: u32 = 5;
const END_CHECK_EVERY: Duration = Duration::from_secs(1);
/// How the kubelet's answer begins when it has removed the run asked for.
const REMOVED: &str = "unable to retrieve container logs for ";
/// No limit in practice, for the wait that only the user ends.
const UNLIMITED: Duration = Duration::from_secs(365 * 24 * 60 * 60);

pub(super) async fn get(api: &Api<Pod>, pod: &ObjectRef) -> Result<Pod, LogEnd> {
    let action = format!("read pods in {}", pod.namespace);
    let request = || api.get_opt(&pod.name);
    let found = match retried(Instant::now() + LIMIT, request).await {
        Some(Ok(Some(found))) => found,
        Some(Ok(None)) => return Err(LogEnd::Gone),
        Some(Err(err)) => return Err(LogEnd::Failed(classify(&err, &action))),
        None => return Err(timed_out()),
    };
    if found.metadata.uid.as_deref() != Some(pod.uid.as_str()) {
        return Err(LogEnd::Replaced);
    }
    Ok(found)
}

fn timed_out() -> LogEnd {
    LogEnd::Failed(Failure::Disconnected(TIMEOUT_TEXT.into()))
}

fn list(pod: &Pod) -> Vec<Container> {
    let Some(spec) = &pod.spec else {
        return Vec::new();
    };
    let regular = spec.containers.iter().map(|c| &c.name);
    let init = spec.init_containers.iter().flatten().map(|c| &c.name);
    let ephemeral = spec.ephemeral_containers.iter().flatten().map(|c| &c.name);
    regular
        .map(|name| (name, ContainerKind::Regular))
        .chain(init.map(|name| (name, ContainerKind::Init)))
        .chain(ephemeral.map(|name| (name, ContainerKind::Ephemeral)))
        .map(|(name, kind)| {
            let status = status_of(pod, name);
            Container {
                name: name.clone(),
                kind,
                restarts: status.map_or(0, |s| s.restart_count.max(0).unsigned_abs()),
                waiting: status
                    .and_then(|s| s.state.as_ref()?.waiting.as_ref()?.reason.as_deref())
                    .and_then(plain_reason)
                    .map(str::to_owned),
            }
        })
        .collect()
}

pub(super) fn status_of<'a>(pod: &'a Pod, container: &str) -> Option<&'a ContainerStatus> {
    let status = pod.status.as_ref()?;
    [
        &status.container_statuses,
        &status.init_container_statuses,
        &status.ephemeral_container_statuses,
    ]
    .into_iter()
    .flatten()
    .flatten()
    .find(|status| status.name == container)
}

/// Why a followed log ended, going by what the Pod says.
async fn why_ended(
    api: &Api<Pod>,
    pod: &ObjectRef,
    container: &str,
    restarts_before: i32,
) -> Result<LogEnd, LogEnd> {
    for check in 0.. {
        let found = get(api, pod).await?;
        let Some(status) = status_of(&found, container) else {
            break;
        };
        if status.restart_count > restarts_before {
            return Ok(LogEnd::Restarted);
        }
        if status.state.as_ref().is_none_or(|s| s.running.is_none()) {
            return Ok(LogEnd::Stopped);
        }
        if check == END_CHECKS {
            return Ok(LogEnd::Interrupted);
        }
        tokio::time::sleep(END_CHECK_EVERY).await;
    }
    Ok(LogEnd::Finished)
}

/// Whether `text` is the kubelet's answer for a run it has removed: its words,
/// then a container ID such as `containerd://0a1b2c` and nothing more.
fn is_removed(text: &str) -> bool {
    text.strip_prefix(REMOVED)
        .and_then(|id| id.split_once("://"))
        .is_some_and(|(runtime, id)| {
            !runtime.is_empty()
                && !runtime.contains(char::is_whitespace)
                && !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

/// Containers of `pod`, regular then init then ephemeral, after checking its UID.
pub async fn containers(client: &Client, pod: &ObjectRef) -> Result<Vec<Container>, LogEnd> {
    let api = Api::<Pod>::namespaced(client.clone(), &pod.namespace);
    Ok(list(&get(&api, pod).await?))
}

/// Sends lines until the stream ends, then exactly one `Ended`. Returns as soon
/// as `tx` closes, whatever it is waiting for.
pub async fn follow(client: Client, request: LogRequest, tx: mpsc::Sender<LogEvent>) {
    let end = tokio::select! {
        _ = tx.closed() => return,
        end = stream(&client, &request, &tx) => end.unwrap_or_else(|end| end),
    };
    let _ = tx.send(LogEvent::Ended(end)).await;
}

async fn stream(
    client: &Client,
    request: &LogRequest,
    tx: &mpsc::Sender<LogEvent>,
) -> Result<LogEnd, LogEnd> {
    let LogRequest {
        pod,
        container,
        previous,
    } = request;
    let api = Api::<Pod>::namespaced(client.clone(), &pod.namespace);
    let found = get(&api, pod).await?;
    let node = found
        .spec
        .as_ref()
        .and_then(|spec| spec.node_name.as_deref());
    // The server answers this one with an empty log, not with an error.
    if node.is_none_or(str::is_empty) {
        let text = "the Pod has not been scheduled to a node yet";
        return Err(LogEnd::Failed(Failure::Unavailable(text.into())));
    }
    let before = list(&found).into_iter().find(|c| c.name == *container);
    let restarts_before = status_of(&found, container).map_or(0, |s| s.restart_count);
    let params = LogParams {
        container: Some(container.clone()),
        follow: !previous,
        previous: *previous,
        tail_lines: Some(TAIL_LINES),
        ..LogParams::default()
    };
    let open = || api.log_stream(&pod.name, &params);
    // The server sends no headers until the container prints, however long that
    // takes. A previous run is all there already, so only it has a limit.
    let wait = if *previous { LIMIT } else { UNLIMITED };
    let body = match retried(Instant::now() + wait, open).await {
        Some(Ok(body)) => body,
        Some(Err(err)) => {
            // Not there: say whether it is this Pod that went.
            if matches!(&err, Error::Api(status) if status.code == 404) {
                get(&api, pod).await?;
            }
            let waiting = before.and_then(|c| c.waiting);
            let failure = match (&err, waiting) {
                (Error::Api(status), _) if status.code == 400 && *previous => {
                    Failure::Unavailable("the previous run's log is no longer kept".into())
                }
                (Error::Api(status), Some(reason)) if status.code == 400 => {
                    Failure::Unavailable(format!("the container is waiting ({reason})"))
                }
                _ => classify(&err, &format!("read logs in {}", pod.namespace)),
            };
            return Err(LogEnd::Failed(failure));
        }
        None => return Err(timed_out()),
    };
    // Nothing is passed on until the name is known to still mean this Pod.
    get(&api, pod).await?;

    pin_mut!(body);
    let mut line = Vec::new();
    // Dropping the rest of a line that was too long, up to its newline.
    let mut skipping = false;
    let mut sent = false;
    loop {
        // Silence means a broken connection only where nothing is being waited for.
        let next = match tokio::time::timeout(wait, body.fill_buf()).await {
            Ok(Ok(chunk)) => Ok(chunk),
            Ok(Err(err)) => {
                let text = format!("network error ({:?})", err.kind());
                Err(LogEnd::Failed(Failure::Disconnected(text)))
            }
            Err(_) => Err(timed_out()),
        };
        let chunk = match next {
            Ok(chunk) => chunk,
            Err(end) => {
                // What came of an unfinished line may be what matters.
                if !line.is_empty() {
                    let part = String::from_utf8_lossy(&line).into_owned();
                    let _ = tx.send(LogEvent::Lines(vec![part])).await;
                }
                return Err(end);
            }
        };
        let read = chunk.len();
        let mut lines = Vec::new();
        let mut take = |line: &mut Vec<u8>| {
            lines.push(String::from_utf8_lossy(&std::mem::take(line)).into_owned());
        };
        for &byte in chunk {
            if byte == b'\n' {
                if !std::mem::take(&mut skipping) {
                    take(&mut line);
                }
            } else if !skipping {
                line.push(byte);
                // One byte over the limit tells the buffer the line was cut.
                // It goes at once: its newline may never come.
                if line.len() > MAX_LINE_BYTES {
                    take(&mut line);
                    skipping = true;
                }
            }
        }
        body.as_mut().consume_unpin(read);
        if read == 0 && !line.is_empty() {
            let last = String::from_utf8_lossy(&line);
            // A successful answer in the kubelet's words, not the container's:
            // it is the whole of it and has no newline.
            if !sent && is_removed(&last) {
                let text = if *previous {
                    "the previous run's log is no longer kept"
                } else {
                    "the log is no longer kept"
                };
                return Err(LogEnd::Failed(Failure::Unavailable(text.into())));
            }
            lines.push(last.into_owned());
        }
        if !lines.is_empty() {
            sent = true;
            if tx.send(LogEvent::Lines(lines)).await.is_err() {
                return Ok(LogEnd::Finished); // nobody is listening any more
            }
        }
        if read == 0 {
            break;
        }
    }
    if *previous {
        return Ok(LogEnd::Finished);
    }
    why_ended(&api, pod, container, restarts_before).await
}
