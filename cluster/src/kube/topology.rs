//! One level of object links read through the connected client. Only the
//! facts topology needs are projected; raw objects are dropped at once and no
//! body or server message is kept, shown, or logged.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;

use ::kube::api::{Api, ApiResource, DynamicObject, GroupVersionKind, ListParams, ObjectList};
use ::kube::core::ObjectMeta;
use ::kube::{Client, Error};
use k8s_openapi::serde_json::Value;
use kybernetra::catalog::Resource;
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
    let mut token = None;
    for _ in 0..MAX_PAGES {
        let mut params = ListParams::default().limit(PAGE);
        params.continue_token = token.take();
        match call(deadline, REQUEST_TIMEOUT, action, || fetch(params.clone())).await {
            Ok(list) => {
                items.extend(list.items.into_iter().map(&project));
                token = list.metadata.continue_.filter(|t| !t.is_empty());
                if token.is_none() {
                    return (items, None);
                }
            }
            Err(failed) => return (items, Some(failed)),
        }
    }
    let failed = Failed {
        failure: Failure::Disconnected("too many pages".into()),
        not_found: false,
    };
    (items, Some(failed))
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
        Ok::<_, Failure>(match kind {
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
    }
    .await
    .map_err(TopologyError::Failure)?;
    Ok(Snapshot {
        source: facts,
        inputs,
    })
}
