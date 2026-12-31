//! One level of object links, and the object's Events, read through the connected
//! client. Only what the panel needs is projected; raw objects are dropped at once
//! and no server message is kept, shown, or logged. An Event's own message is kept
//! to be shown, but it may quote a container, so `ObjectEvent` keeps it out of Debug.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;

use ::kube::api::{Api, ApiResource, DynamicObject, GroupVersionKind, ListParams, ObjectList};
use ::kube::core::ObjectMeta;
use ::kube::{Client, Error};
use k8s_openapi::api::core::v1::Event;
use k8s_openapi::jiff::Timestamp;
use k8s_openapi::serde_json::Value;
use kybernetra::catalog::Resource;
use kybernetra::events::{Events, ObjectEvent};
use kybernetra::logs::clean;
use kybernetra::session::Failure;
use kybernetra::topology::{
    ContainerKind, Facts, Input, IssueKind, Kind, Mount, ObjectRef, Owner, PodFacts, Relation,
    Snapshot, TopologyError,
};

use super::discovery::retried;
use super::{REQUEST_TIMEOUT, classify};
use crate::{input, issue};

const PAGE: u32 = 500;
/// A server that never stops offering a continuation is treated as failing.
const MAX_PAGES: usize = 200;
const TIMEOUT_TEXT: &str = "request timed out";

/// A failed request: safe text, plus whether the server said 404.
struct Failed {
    failure: Failure,
    not_found: bool,
}

impl Failed {
    /// The branch outcome, or the failure that must end the whole request.
    /// A 401 is never a branch issue: it ends the whole read and reaches the
    /// panel as an authentication failure. The table learns of it from its own watch.
    fn issue(&self) -> Result<IssueKind, Failure> {
        match &self.failure {
            Failure::Unauthorized(_) => Err(self.failure.clone()),
            Failure::Forbidden(_) => Ok(IssueKind::Forbidden),
            _ if self.not_found => Ok(IssueKind::UnavailableKind),
            _ => Ok(IssueKind::Transient),
        }
    }
}

/// One request, retried like discovery's while the server says it is busy.
async fn call<T, Fut>(
    deadline: Instant,
    per_request: Duration,
    action: &str,
    request: impl FnMut() -> Fut,
) -> Result<T, Failed>
where
    Fut: Future<Output = Result<T, Error>>,
{
    let timeout = || Failed {
        failure: Failure::Disconnected(TIMEOUT_TEXT.into()),
        not_found: false,
    };
    let now = Instant::now();
    if now >= deadline {
        return Err(timeout());
    }
    match retried(deadline.min(now + per_request), request).await {
        Some(Ok(value)) => Ok(value),
        Some(Err(err)) => Err(Failed {
            not_found: matches!(&err, Error::Api(status) if status.code == 404),
            failure: classify(&err, action),
        }),
        None => Err(timeout()),
    }
}

/// Every page of a list, following continuation tokens. Each page is
/// projected by `project` as it arrives, so raw objects never pile up. A
/// failure keeps the pages already read.
async fn pages<T, U, Fut>(
    deadline: Instant,
    action: &str,
    fetch: impl Fn(ListParams) -> Fut,
    project: impl Fn(T) -> U,
) -> (Vec<U>, Option<Failed>)
where
    T: Clone,
    Fut: Future<Output = Result<ObjectList<T>, Error>>,
{
    let mut items = Vec::new();
    let failed = each_page(deadline, action, fetch, |page| {
        items.extend(page.into_iter().map(&project));
    })
    .await;
    (items, failed)
}

/// Gives `take` each page of a list as it arrives, until the last or a failure.
async fn each_page<T, Fut>(
    deadline: Instant,
    action: &str,
    fetch: impl Fn(ListParams) -> Fut,
    mut take: impl FnMut(Vec<T>),
) -> Option<Failed>
where
    T: Clone,
    Fut: Future<Output = Result<ObjectList<T>, Error>>,
{
    let mut token = None;
    for _ in 0..MAX_PAGES {
        let mut params = ListParams::default().limit(PAGE);
        params.continue_token = token.take();
        match call(deadline, REQUEST_TIMEOUT, action, || fetch(params.clone())).await {
            Ok(list) => {
                take(list.items);
                // Without a token this was the last page, and nothing failed.
                token = Some(list.metadata.continue_.filter(|t| !t.is_empty())?);
            }
            Err(failed) => return Some(failed),
        }
    }
    Some(Failed {
        failure: Failure::Disconnected("too many pages".into()),
        not_found: false,
    })
}

fn api(client: &Client, resource: &Resource, namespace: &str) -> Api<DynamicObject> {
    let gvk = GroupVersionKind::gvk(&resource.group, &resource.version, &resource.kind);
    let ar = ApiResource::from_gvk_with_plural(&gvk, &resource.plural);
    Api::namespaced_with(client.clone(), namespace, &ar)
}

fn facts(resource: &Resource, namespace: &str, meta: &ObjectMeta) -> Facts {
    let name = meta.name.clone().unwrap_or_default();
    let uid = meta.uid.clone().unwrap_or_default();
    Facts {
        object: ObjectRef {
            resource: resource.clone(),
            namespace: meta.namespace.clone().unwrap_or_else(|| namespace.into()),
            name,
            uid,
        },
        labels: meta.labels.clone().unwrap_or_default(),
        owners: meta
            .owner_references
            .iter()
            .flatten()
            .map(|o| Owner {
                uid: o.uid.clone(),
                group: o.api_version.split_once('/').map_or("", |(g, _)| g).into(),
                kind: o.kind.clone(),
            })
            .collect(),
        pod: None,
        service_selector: None,
    }
}

/// A Service selector. One malformed value rejects the whole selector: a
/// partial one would match more Pods than the Service selects, and an empty
/// selector links nothing.
fn selector(value: Option<&Value>) -> BTreeMap<String, String> {
    value
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
        .collect::<Option<_>>()
        .unwrap_or_default()
}

/// The ConfigMaps a volume carries, each with whether it is `optional`: a
/// direct one, or those among a projected volume's sources (every Pod's
/// service-account token volume projects `kube-root-ca.crt`). Secrets and other
/// sources are dropped.
fn volume_config_maps(volume: &Value) -> Vec<(String, bool)> {
    std::iter::once(volume)
        .chain(
            volume["projected"]["sources"]
                .as_array()
                .into_iter()
                .flatten(),
        )
        .filter(|source| source["configMap"].is_object())
        .map(|source| {
            let reference = &source["configMap"];
            let name = reference["name"].as_str().unwrap_or_default().to_owned();
            (name, reference["optional"] == true)
        })
        .collect()
}

/// ConfigMap volumes and the mounts that reach them. Everything else in the
/// Pod spec (env, Secret volumes, other sources) is dropped here.
fn pod_facts(spec: &Value) -> PodFacts {
    let (mut optional, mut required) = (BTreeSet::new(), BTreeSet::new());
    let config_maps_by_volume: BTreeMap<String, Vec<String>> = spec["volumes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let mut names = Vec::new();
            for (name, is_optional) in volume_config_maps(v) {
                let set = if is_optional {
                    &mut optional
                } else {
                    &mut required
                };
                set.insert(name.clone());
                names.push(name);
            }
            names.sort();
            names.dedup();
            Some((v["name"].as_str()?.into(), names)).filter(|(_, names)| !names.is_empty())
        })
        .collect();
    let mut mounts = Vec::new();
    for (field, container_kind) in [
        ("containers", ContainerKind::Regular),
        ("initContainers", ContainerKind::Init),
        ("ephemeralContainers", ContainerKind::Ephemeral),
    ] {
        for container in spec[field].as_array().into_iter().flatten() {
            let container_name = container["name"].as_str().unwrap_or_default();
            for mount in container["volumeMounts"].as_array().into_iter().flatten() {
                let Some(volume) = mount["name"].as_str() else {
                    continue;
                };
                if config_maps_by_volume.contains_key(volume) {
                    mounts.push(Mount {
                        container: container_name.into(),
                        container_kind,
                        volume: volume.into(),
                        path: mount["mountPath"].as_str().unwrap_or_default().into(),
                    });
                }
            }
        }
    }
    PodFacts {
        config_maps_by_volume,
        optional_config_maps: &optional - &required,
        mounts,
    }
}

/// Children of `source` named by owner reference: metadata only.
async fn owns(
    deadline: Instant,
    client: &Client,
    catalog: &[Resource],
    ns: &str,
    child: Kind,
) -> Result<Input, Failure> {
    let Some(resource) = child.find(catalog) else {
        return Ok(input(
            Relation::Owns,
            vec![],
            vec![issue(None, IssueKind::UnavailableKind)],
        ));
    };
    let api = api(client, resource, ns);
    let action = format!("list {} in {ns}", resource.plural);
    let (candidates, failed) = pages(
        deadline,
        &action,
        |lp| {
            let api = &api;
            async move { api.list_metadata(&lp).await }
        },
        |p| facts(resource, ns, &p.metadata),
    )
    .await;
    let issues = match failed {
        Some(failed) => vec![issue(None, failed.issue()?)],
        None => vec![],
    };
    Ok(input(Relation::Owns, candidates, issues))
}

/// The ConfigMaps a Pod mounts: one metadata GET per distinct name.
async fn mounts(
    deadline: Instant,
    client: &Client,
    catalog: &[Resource],
    ns: &str,
    pod: &PodFacts,
) -> Result<Input, Failure> {
    let (names, mut issues) = crate::mount_targets(pod);
    if names.is_empty() {
        return Ok(input(Relation::Mounts, vec![], issues));
    }
    let Some(resource) = Kind::ConfigMap.find(catalog) else {
        issues.push(issue(None, IssueKind::UnavailableKind));
        return Ok(input(Relation::Mounts, vec![], issues));
    };
    let api = api(client, resource, ns);
    let mut candidates = Vec::new();
    // shortcut: sequential GETs; fetch concurrently if Pods mount many ConfigMaps.
    for name in names {
        let action = format!("read configmaps in {ns}");
        let get = || api.get_metadata_opt(&name);
        match call(deadline, REQUEST_TIMEOUT, &action, get).await {
            Ok(Some(found)) => candidates.push(facts(resource, ns, &found.metadata)),
            Ok(None) => issues.push(crate::missing_config_map(pod, name)),
            Err(failed) => {
                let kind = failed.issue()?;
                // RBAC can allow one ConfigMap and deny another, so a denial
                // is that name's alone. An outage applies to the rest.
                if kind == IssueKind::Forbidden {
                    issues.push(issue(Some(name), kind));
                    continue;
                }
                issues.push(issue(None, kind));
                break;
            }
        }
    }
    Ok(input(Relation::Mounts, candidates, issues))
}

/// Services in the namespace, with their selectors, to match against a Pod.
async fn selected_by(
    deadline: Instant,
    client: &Client,
    catalog: &[Resource],
    ns: &str,
) -> Result<Input, Failure> {
    let Some(resource) = Kind::Service.find(catalog) else {
        return Ok(input(
            Relation::SelectedBy,
            vec![],
            vec![issue(None, IssueKind::UnavailableKind)],
        ));
    };
    let api = api(client, resource, ns);
    let action = format!("list {} in {ns}", resource.plural);
    let (candidates, failed) = pages(
        deadline,
        &action,
        |lp| {
            let api = &api;
            async move { api.list(&lp).await }
        },
        |s| {
            // Kubernetes ignores the selector of an ExternalName Service.
            let external = s.data.pointer("/spec/type").and_then(Value::as_str);
            let selects = match external {
                Some("ExternalName") => BTreeMap::new(),
                _ => selector(s.data.pointer("/spec/selector")),
            };
            Facts {
                service_selector: Some(selects),
                ..facts(resource, ns, &s.metadata)
            }
        },
    )
    .await;
    let issues = match failed {
        Some(failed) => vec![issue(None, failed.issue()?)],
        None => vec![],
    };
    Ok(input(Relation::SelectedBy, candidates, issues))
}

/// Of a message, in characters.
const LONGEST_MESSAGE: usize = 1024;

/// The UID that Events of the object carry. The kubelet reports on a static Pod
/// under the UID it gave it, which the Pod in the API has only as an annotation.
fn event_uid(kind: Kind, meta: &ObjectMeta) -> &str {
    let plain = |uid: &&String| {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
        !uid.is_empty() && uid.chars().all(is_plain)
    };
    let annotations = meta.annotations.as_ref().filter(|_| kind == Kind::Pod);
    annotations
        .and_then(|all| all.get("kubernetes.io/config.mirror"))
        .filter(plain)
        .or(meta.uid.as_ref())
        .map_or("", String::as_str)
}

/// The Events about `name` with `uid`, matched here again: a name can be reused,
/// and the annotation of a static Pod could name another object.
async fn events(
    deadline: Instant,
    client: &Client,
    ns: &str,
    name: &str,
    uid: &str,
) -> Result<Events, Failure> {
    let api: Api<Event> = Api::namespaced(client.clone(), ns);
    let selector = format!("involvedObject.uid={uid}");
    let mut events = Events::default();
    let failed = each_page(
        deadline,
        &format!("list events in {ns}"),
        |lp| {
            let (api, lp) = (&api, lp.fields(&selector));
            async move { api.list(&lp).await }
        },
        |page| {
            let own = page.into_iter().filter(|event| {
                let about = &event.involved_object;
                about.uid.as_deref() == Some(uid) && about.name.as_deref() == Some(name)
            });
            events.add(own.map(object_event).collect());
        },
    )
    .await;
    events.issue = failed.map(|failed| failed.issue()).transpose()?;
    Ok(events)
}

/// Times and count as kubectl takes them.
fn object_event(event: Event) -> ObjectEvent {
    let name = event.metadata.name.unwrap_or_default();
    let exact = event.event_time.map(|at| at.0.as_microsecond());
    let started = event.first_timestamp.map(|at| refined(at.0, &name));
    let ended = event.last_timestamp.map(|at| refined(at.0, &name));
    let (observed, repeated) = event.series.map_or((None, None), |series| {
        (series.last_observed_time, series.count)
    });
    let observed = observed.map(|at| at.0.as_microsecond());
    let count = repeated.or(event.count).unwrap_or(1).max(1);
    let source = event.source.and_then(|source| source.component);
    let container = event.involved_object.field_path.and_then(|path| {
        let (field, name) = path.strip_suffix('}')?.split_once('{')?;
        let named = matches!(
            field,
            "spec.containers" | "spec.initContainers" | "spec.ephemeralContainers"
        );
        (named && !name.is_empty()).then(|| name.to_owned())
    });
    ObjectEvent {
        kind: event.type_.unwrap_or_default(),
        reason: event.reason.unwrap_or_default(),
        message: message(&event.message.unwrap_or_default()),
        source: source
            .filter(|source| !source.is_empty())
            .or(event.reporting_component)
            .unwrap_or_default(),
        container,
        first: exact.or(started),
        last: observed.or(ended).or(exact).or(started),
        count: count.unsigned_abs(),
        name,
    }
}

/// The microseconds of a time that came in whole seconds. client-go ends the name
/// of an Event with the same moment in hexadecimal nanoseconds. That is used only
/// within the very second: a repeated Event keeps the name of its first time.
fn refined(at: Timestamp, name: &str) -> i64 {
    const SECOND: i64 = 1_000_000;
    let whole = at.as_microsecond();
    name.rsplit_once('.')
        .and_then(|(_, nanos)| i64::from_str_radix(nanos, 16).ok())
        .map(|nanos| nanos / 1000)
        .filter(|exact| whole % SECOND == 0 && exact - exact.rem_euclid(SECOND) == whole)
        .unwrap_or(whole)
}

fn message(raw: &str) -> String {
    let lines: Vec<_> = raw.trim().lines().map(clean).collect();
    let mut text = lines.join("\n");
    if let Some((end, _)) = text.char_indices().nth(LONGEST_MESSAGE) {
        text.truncate(end);
        text.push('\u{2026}');
    }
    text
}

/// The longest the source read may take, and then the longest its links may.
/// The source read has all of it, because kube refreshes an expired token
/// inside that request and a plugin gets 30 s. Each later request has its own
/// `REQUEST_TIMEOUT`, but a server that keeps offering continuation tokens
/// could otherwise keep the panel loading for as many pages as it likes.
pub const READ_DEADLINE: Duration = Duration::from_secs(30);

pub async fn read(
    client: &Client,
    source: ObjectRef,
    catalog: &[Resource],
) -> Result<Snapshot, TopologyError> {
    read_within(client, source, catalog, READ_DEADLINE).await
}

/// [`read`] with an explicit deadline for the whole read.
pub async fn read_within(
    client: &Client,
    source: ObjectRef,
    catalog: &[Resource],
    limit: Duration,
) -> Result<Snapshot, TopologyError> {
    let source_deadline = Instant::now() + limit;
    crate::validate_source(&source)?;
    let kind = Kind::of(&source.resource).ok_or(TopologyError::Unsupported)?;
    let resource = kind.find(catalog).ok_or(TopologyError::Unsupported)?;
    let ns = source.namespace.as_str();
    let api_ = api(client, resource, ns);
    let action = format!("read {} in {ns}", resource.plural);
    let fail = |f: Failed| TopologyError::Failure(f.failure);

    // Only a Pod needs its spec; it is projected here and the raw object is
    // dropped before any further request.
    let (meta, pod) = if kind == Kind::Pod {
        let get = || api_.get_opt(&source.name);
        let found = call(source_deadline, limit, &action, get)
            .await
            .map_err(fail)?;
        found.map(|o| (o.metadata, Some(pod_facts(&o.data["spec"]))))
    } else {
        let get = || api_.get_metadata_opt(&source.name);
        let found = call(source_deadline, limit, &action, get)
            .await
            .map_err(fail)?;
        found.map(|o| (o.metadata, None))
    }
    .ok_or(TopologyError::Missing)?;
    let mut facts = facts(resource, ns, &meta);
    crate::validate_source(&facts.object)?;
    if facts.object.uid != source.uid {
        return Err(TopologyError::Replaced);
    }
    facts.pod = pod;
    // Bound each request by the same deadline so completed pages and branches survive.
    let deadline = Instant::now() + limit;
    // `?` after each read: a 401 ends the request before the next one is sent.
    let inputs = async {
        Ok(match kind {
            Kind::Deployment | Kind::ReplicaSet => {
                let child = kind.owned_child().expect("owner kinds have a child");
                vec![owns(deadline, client, catalog, ns, child).await?]
            }
            Kind::Pod => {
                let pod = facts.pod.clone().unwrap_or(PodFacts {
                    config_maps_by_volume: BTreeMap::new(),
                    optional_config_maps: BTreeSet::new(),
                    mounts: vec![],
                });
                vec![
                    mounts(deadline, client, catalog, ns, &pod).await?,
                    selected_by(deadline, client, catalog, ns).await?,
                ]
            }
            Kind::Service | Kind::ConfigMap => vec![],
        })
    };
    let events = events(deadline, client, ns, &source.name, event_uid(kind, &meta));
    let (inputs, events) = tokio::try_join!(inputs, events).map_err(TopologyError::Failure)?;
    Ok(Snapshot {
        source: facts,
        inputs,
        events,
    })
}
