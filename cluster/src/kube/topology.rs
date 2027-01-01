//! One level of object links, and the object's Events, read through the connected
//! client. Only what the panel needs is projected; raw objects are dropped at once
//! and no server message is kept, shown, or logged. The messages of Events, conditions
//! and containers and the annotations of a Pod are kept to be shown, but they may
//! quote a container or hold a secret, so `ObjectEvent` and `Quoted` keep them out
//! of Debug.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;

use ::kube::api::{Api, ApiResource, DynamicObject, GroupVersionKind, ListParams, ObjectList};
use ::kube::core::{ObjectMeta, Selector};
use ::kube::{Client, Error};
use k8s_openapi::api::apps::v1::{Deployment, ReplicaSet};
use k8s_openapi::api::core::v1::{
    ContainerStateTerminated, ContainerStatus, Event, Pod, PodStatus,
};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{LabelSelector, Time};
use k8s_openapi::jiff::Timestamp;
use k8s_openapi::serde_json::{self, Value};
use kybernetra::catalog::Resource;
use kybernetra::events::{Events, ObjectEvent};
use kybernetra::health::{Health, PodLife, PodReport, summarize};
use kybernetra::logs::clean;
use kybernetra::pod::{Condition, ContainerState, Ended, Now, PodState, Quoted, Resources};
use kybernetra::session::Failure;
use kybernetra::topology::{
    ClaimFacts, ClaimRef, ContainerKind, Endpoint, EndpointTarget, Facts, Input, Issue, IssueKind,
    Kind, Mount, ObjectRef, Owner, PodFacts, PodHealth, Relation, Snapshot, TopologyError, Unread,
    is_claim,
};

use super::discovery::retried;
use super::status::{RowSource, desired, pod_report};
use super::{REQUEST_TIMEOUT, classify};
use crate::{input, issue, unread_of};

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
                name: o.name.clone(),
            })
            .collect(),
        pod: None,
        service_selector: None,
        endpoint: None,
        claim: None,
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

/// The containers of a Pod: where the spec has them, and where the status does.
const CONTAINERS: [(&str, &str, ContainerKind); 3] = [
    ("containers", "containerStatuses", ContainerKind::Regular),
    (
        "initContainers",
        "initContainerStatuses",
        ContainerKind::Init,
    ),
    (
        "ephemeralContainers",
        "ephemeralContainerStatuses",
        ContainerKind::Ephemeral,
    ),
];

/// ConfigMap and claim volumes, the mounts that reach them, and the state of the
/// Pod. Its annotations are in the metadata, which is not in `pod`.
/// Everything else in it (env, commands, Secret volumes) is dropped here.
fn pod_facts(name: &str, pod: &Value) -> PodFacts {
    let spec = &pod["spec"];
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
    let claims_by_volume: BTreeMap<String, ClaimRef> = spec["volumes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let volume = v["name"].as_str()?.to_string();
            let (claim_name, ephemeral) = if v["persistentVolumeClaim"].is_object() {
                (
                    v["persistentVolumeClaim"]["claimName"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    false,
                )
            } else if v["ephemeral"].is_object() {
                (format!("{name}-{volume}"), true)
            } else {
                return None;
            };
            Some((
                volume,
                ClaimRef {
                    name: claim_name,
                    ephemeral,
                },
            ))
        })
        .collect();
    let mut mounts = Vec::new();
    for (field, _, container_kind) in CONTAINERS {
        for container in spec[field].as_array().into_iter().flatten() {
            let container_name = container["name"].as_str().unwrap_or_default();
            for (list, path_field) in [
                ("volumeMounts", "mountPath"),
                ("volumeDevices", "devicePath"),
            ] {
                for entry in container[list].as_array().into_iter().flatten() {
                    let Some(volume) = entry["name"].as_str() else {
                        continue;
                    };
                    if config_maps_by_volume.contains_key(volume)
                        || claims_by_volume.contains_key(volume)
                    {
                        mounts.push(Mount {
                            container: container_name.into(),
                            container_kind,
                            volume: volume.into(),
                            path: entry[path_field].as_str().unwrap_or_default().into(),
                        });
                    }
                }
            }
        }
    }
    PodFacts {
        config_maps_by_volume,
        optional_config_maps: &optional - &required,
        claims_by_volume,
        mounts,
        state: pod_state(pod),
        annotations: vec![],
    }
}

/// It repeats the whole manifest, the values of env included.
const LAST_APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";

fn annotations(meta: &ObjectMeta) -> Vec<(String, Quoted)> {
    let kept = meta.annotations.iter().flatten().map(|(key, value)| {
        let value = match key.as_str() {
            LAST_APPLIED => "Not shown here. The YAML has it.",
            _ => value.as_str(),
        };
        (message(key), quoted(Some(value)))
    });
    kept.collect()
}

/// The requests and limits of a container's spec, or of a Pod's. A name is never
/// cut: two could become one, and an amount would be lost.
fn resources(spec: &Value) -> Resources {
    let amounts = |field: &str| {
        let amounts = spec["resources"][field].as_object().into_iter().flatten();
        amounts
            .map(|(name, amount)| {
                let amount = amount.as_str().or(Some("unknown"));
                (clean(name), reason(amount))
            })
            .collect()
    };
    Resources {
        requests: amounts("requests"),
        limits: amounts("limits"),
    }
}

/// `None` when the status is not one.
fn pod_state(pod: &Value) -> Option<PodState> {
    let (spec, raw) = (&pod["spec"], &pod["status"]);
    let status: Option<PodStatus> = serde_json::from_value(raw.clone()).ok()?;
    let status = status.unwrap_or_default();
    let has_node = spec["nodeName"].as_str().is_some_and(|n| !n.is_empty());
    let mut containers = Vec::new();
    for (field, statuses, kind) in CONTAINERS {
        let known = match kind {
            ContainerKind::Init => &status.init_container_statuses,
            ContainerKind::Regular => &status.container_statuses,
            ContainerKind::Ephemeral => &status.ephemeral_container_statuses,
        };
        for container in spec[field].as_array().into_iter().flatten() {
            let name = container["name"].as_str().unwrap_or_default();
            let mut known = known.iter().flatten().enumerate();
            let found = known.find(|(_, status)| status.name == name);
            containers.push(ContainerState {
                name: name.into(),
                kind,
                sidecar: kind == ContainerKind::Init && container["restartPolicy"] == "Always",
                ready: found.is_some_and(|(_, status)| status.ready),
                restarts: found.map_or(0, |(_, s)| s.restart_count.max(0).unsigned_abs()),
                now: match found {
                    Some((ix, status)) => now(status, &raw[statuses][ix]),
                    None if has_node => Now::Unknown,
                    None => Now::NotStarted,
                },
                last: found.and_then(|(ix, status)| {
                    let last = status.last_state.as_ref()?.terminated.as_ref()?;
                    Some(ended(last, &raw[statuses][ix]["lastState"]["terminated"]))
                }),
                image: message(container["image"].as_str().unwrap_or_default()),
                image_id: found.map_or_else(String::new, |(_, s)| message(&s.image_id)),
                resources: resources(container),
            });
        }
    }
    // As they run: init containers first.
    containers.sort_by_key(|c| c.kind != ContainerKind::Init);
    let conditions = status.conditions.into_iter().flatten();
    let ip = status.pod_ip.as_deref().and_then(super::status::address);
    Some(PodState {
        phase: status.phase.unwrap_or_default(),
        reason: reason(status.reason.as_deref()),
        message: quoted(status.message.as_deref()),
        node: clean(spec["nodeName"].as_str().unwrap_or_default()),
        ip: ip.unwrap_or_default(),
        qos: reason(status.qos_class.as_deref()),
        resources: resources(spec),
        conditions: conditions
            .map(|c| Condition {
                reason: reason(c.reason.as_deref()),
                message: quoted(c.message.as_deref()),
                since: seconds(c.last_transition_time.as_ref()),
                kind: c.type_,
                status: c.status,
            })
            .collect(),
        containers,
    })
}

/// `raw` is the same status as the server sent it.
fn now(status: &ContainerStatus, raw: &Value) -> Now {
    let Some(state) = &status.state else {
        return Now::Unknown;
    };
    if let Some(stopped) = &state.terminated {
        Now::Ended(ended(stopped, &raw["state"]["terminated"]))
    } else if let Some(running) = &state.running {
        Now::Running {
            since: seconds(running.started_at.as_ref()),
        }
    } else if let Some(waiting) = &state.waiting {
        Now::Waiting {
            reason: reason(waiting.reason.as_deref()),
            message: quoted(waiting.message.as_deref()),
        }
    } else {
        Now::Unknown
    }
}

/// The library reads a missing exit code as 0, so only `raw` tells them apart.
fn ended(ended: &ContainerStateTerminated, raw: &Value) -> Ended {
    Ended {
        reason: reason(ended.reason.as_deref()),
        message: Quoted(message_end(ended.message.as_deref().unwrap_or_default())),
        exit_code: raw["exitCode"].is_number().then_some(ended.exit_code),
        signal: ended.signal.filter(|signal| *signal != 0),
        started: seconds(ended.started_at.as_ref()),
        finished: seconds(ended.finished_at.as_ref()),
    }
}

fn seconds(time: Option<&Time>) -> Option<i64> {
    time.map(|time| time.0.as_second())
}

fn quoted(raw: Option<&str>) -> Quoted {
    Quoted(message(raw.unwrap_or_default()))
}

fn reason(raw: Option<&str>) -> String {
    cut(clean(raw.unwrap_or_default()), LONGEST_REASON)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Controller {
    uid: String,
    group: String,
    kind: String,
}

impl Controller {
    fn is(&self, source: &ObjectRef) -> bool {
        self.uid == source.uid
            && self.group == source.resource.group
            && self.kind == source.resource.kind
    }
}

fn controller_of(meta: &ObjectMeta) -> Option<Controller> {
    let owner = meta
        .owner_references
        .iter()
        .flatten()
        .find(|owner| owner.controller == Some(true))?;
    Some(Controller {
        uid: owner.uid.clone(),
        group: owner
            .api_version
            .split_once('/')
            .map_or("", |(group, _)| group)
            .into(),
        kind: owner.kind.clone(),
    })
}

struct WorkloadSource {
    desired: u32,
    selector: LabelSelector,
    health: Option<Health>,
}

fn deployment_source(object: DynamicObject) -> Option<WorkloadSource> {
    let deployment: Deployment = object.try_parse().ok()?;
    Some(WorkloadSource {
        desired: desired(deployment.spec.replicas),
        selector: deployment.spec.selector.clone(),
        health: deployment.health(),
    })
}

fn replica_set_source(object: DynamicObject) -> Option<WorkloadSource> {
    let replica_set: ReplicaSet = object.try_parse().ok()?;
    Some(WorkloadSource {
        desired: desired(replica_set.spec.replicas),
        selector: replica_set.spec.selector.clone(),
        health: None,
    })
}

fn pod_selector(selector: &LabelSelector) -> Option<Selector> {
    let labels = selector
        .match_labels
        .as_ref()
        .is_some_and(|labels| !labels.is_empty());
    let expressions = selector.match_expressions.as_ref().map_or(0, Vec::len);
    if !labels && expressions == 0 {
        return None;
    }
    for requirement in selector.match_expressions.iter().flatten() {
        match requirement.operator.as_str() {
            "In" | "NotIn" => {
                if requirement
                    .values
                    .as_ref()
                    .is_none_or(|values| values.is_empty())
                {
                    return None;
                }
            }
            "Exists" | "DoesNotExist" => {}
            _ => return None,
        }
    }
    Selector::try_from(selector.clone()).ok()
}

struct Listed {
    input: Input,
    /// Every listed child with a UID, and its controller when it has one.
    controllers: BTreeMap<String, Option<Controller>>,
}

/// Children of `source` named by owner reference: metadata only.
async fn owns(
    deadline: Instant,
    client: &Client,
    catalog: &[Resource],
    ns: &str,
    child: Kind,
) -> Result<Listed, Failure> {
    let Some(resource) = child.find(catalog) else {
        return Ok(Listed {
            input: input(
                Relation::Owns,
                vec![],
                vec![issue(None, IssueKind::UnavailableKind)],
            ),
            controllers: BTreeMap::new(),
        });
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
        |p| (facts(resource, ns, &p.metadata), controller_of(&p.metadata)),
    )
    .await;
    let mut controllers = BTreeMap::new();
    let candidates: Vec<Facts> = candidates
        .into_iter()
        .map(|(facts, controller)| {
            if !facts.object.uid.is_empty() {
                controllers.insert(facts.object.uid.clone(), controller);
            }
            facts
        })
        .collect();
    let issues = match failed {
        Some(failed) => vec![issue(None, failed.issue()?)],
        None => vec![],
    };
    Ok(Listed {
        input: input(Relation::Owns, candidates, issues),
        controllers,
    })
}

struct ReportedPod {
    uid: String,
    controller: Option<Controller>,
    report: PodReport,
}

async fn read_pod_health(
    deadline: Instant,
    client: &Client,
    catalog: &[Resource],
    ns: &str,
    source: &ObjectRef,
    listed: &Listed,
    workload: Option<&WorkloadSource>,
) -> Result<PodHealth, Failure> {
    let Some(workload) = workload else {
        return Ok(PodHealth::Unknown(Kind::Pod, Unread::Incomplete));
    };
    if Kind::Pod.find(catalog).is_none() {
        return Ok(PodHealth::Unknown(Kind::Pod, Unread::UnavailableKind));
    }
    let Some(selector) = pod_selector(&workload.selector) else {
        return Ok(PodHealth::Unknown(Kind::Pod, Unread::Incomplete));
    };
    let selector = selector.to_string();
    let api: Api<Pod> = Api::namespaced(client.clone(), ns);
    let action = format!("list pods in {ns}");
    let mut parsed: Vec<ReportedPod> = Vec::new();
    let failed = each_page(
        deadline,
        &action,
        |lp| {
            let api = &api;
            let selector = selector.clone();
            async move { api.list(&lp.labels(&selector)).await }
        },
        |page| {
            for pod in page {
                let controller = controller_of(&pod.metadata);
                let report = pod_report(&pod);
                let uid = pod.metadata.uid.clone().unwrap_or_default();
                parsed.push(ReportedPod {
                    uid,
                    controller,
                    report,
                });
            }
        },
    )
    .await;
    if let Some(failed) = failed {
        let kind = failed.issue()?;
        return Ok(PodHealth::Unknown(Kind::Pod, unread_of(kind)));
    }
    let source_kind = Kind::of(&source.resource);
    let mut reports: Vec<PodReport> = Vec::new();
    for ReportedPod {
        uid,
        controller,
        report,
    } in parsed
    {
        match source_kind {
            Some(Kind::Deployment) => {
                let Some(controller) = controller.as_ref() else {
                    continue;
                };
                if controller.group != "apps" || controller.kind != "ReplicaSet" {
                    continue;
                }
                match listed.controllers.get(&controller.uid) {
                    None if report.life == PodLife::Active => {
                        return Ok(PodHealth::Unknown(Kind::Pod, Unread::Changed));
                    }
                    None => continue,
                    Some(child) if !child.as_ref().is_some_and(|c| c.is(source)) => continue,
                    Some(_) => reports.push(report),
                }
            }
            Some(Kind::ReplicaSet) => {
                let Some(controller) = controller.as_ref() else {
                    continue;
                };
                if !controller.is(source) {
                    continue;
                }
                if report.life == PodLife::Active && !listed.controllers.contains_key(&uid) {
                    return Ok(PodHealth::Unknown(Kind::Pod, Unread::Changed));
                }
                reports.push(report);
            }
            _ => {}
        }
    }
    Ok(PodHealth::Known(summarize(
        workload.desired,
        workload.health.as_ref(),
        &reports,
    )))
}

/// One `call` per name, with its retries. `project` gets the name asked for and may
/// turn an answer into an issue. That, like a refusal, is that name's alone; an
/// outage ends the loop.
async fn named<T, Fut>(
    deadline: Instant,
    action: &str,
    names: Vec<String>,
    issues: &mut Vec<Issue>,
    get: impl Fn(String) -> Fut,
    project: impl Fn(&str, T) -> Result<Facts, Issue>,
    missing: impl Fn(String) -> Issue,
) -> Result<Vec<Facts>, Failure>
where
    Fut: Future<Output = Result<Option<T>, Error>>,
{
    let mut candidates = Vec::new();
    // shortcut: sequential GETs; fetch concurrently if Pods use many ConfigMaps or claims.
    for name in names {
        let get = || get(name.clone());
        match call(deadline, REQUEST_TIMEOUT, action, get).await {
            Ok(Some(found)) => match project(&name, found) {
                Ok(fact) => candidates.push(fact),
                Err(issue_) => issues.push(issue_),
            },
            Ok(None) => issues.push(missing(name)),
            Err(failed) => {
                let kind = failed.issue()?;
                // RBAC can allow one object and deny another, so a denial is
                // that name's alone. An outage applies to the rest.
                if kind == IssueKind::Forbidden {
                    issues.push(issue(Some(name), kind));
                    continue;
                }
                issues.push(issue(None, kind));
                break;
            }
        }
    }
    Ok(candidates)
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
    let action = format!("read configmaps in {ns}");
    let get = |name: String| {
        let api = &api;
        async move { api.get_metadata_opt(&name).await }
    };
    let candidates = named(
        deadline,
        &action,
        names,
        &mut issues,
        get,
        |_, found| Ok(facts(resource, ns, &found.metadata)),
        |name| crate::missing_config_map(pod, name),
    )
    .await?;
    Ok(input(Relation::Mounts, candidates, issues))
}

/// The PersistentVolumeClaims a Pod names, read in full because metadata alone
/// has no phase. A claim of an ephemeral volume must be controlled by this Pod.
async fn claims_of(
    deadline: Instant,
    client: &Client,
    catalog: &[Resource],
    ns: &str,
    source: &Facts,
) -> Result<Option<Input>, Failure> {
    let Some(pod) = source.pod.as_ref() else {
        return Ok(None);
    };
    if pod.claims_by_volume.is_empty() {
        return Ok(None);
    }
    let (names, mut issues) = crate::claim_targets(pod);
    if names.is_empty() {
        return Ok(Some(crate::claims(source, vec![], issues)));
    }
    let Some(resource) = catalog.iter().find(|resource| is_claim(resource)) else {
        issues.push(issue(None, IssueKind::UnavailableKind));
        return Ok(Some(crate::claims(source, vec![], issues)));
    };
    let api = api(client, resource, ns);
    let action = format!("read persistentvolumeclaims in {ns}");
    let get = |name: String| {
        let api = &api;
        async move { api.get_opt(&name).await }
    };
    let candidates = named(
        deadline,
        &action,
        names,
        &mut issues,
        get,
        |asked, found| {
            if found.metadata.name.as_deref() != Some(asked) {
                return Err(issue(Some(asked.to_owned()), IssueKind::Transient));
            }
            if let Some(namespace) = found.metadata.namespace.as_deref()
                && namespace != ns
            {
                return Err(issue(Some(asked.to_owned()), IssueKind::Transient));
            }
            let controller = found
                .metadata
                .owner_references
                .as_ref()
                .into_iter()
                .flatten()
                .find(|owner| owner.controller == Some(true))
                .map(|owner| owner.uid.clone());
            let state = if found.metadata.deletion_timestamp.is_some() {
                "Terminating".into()
            } else {
                reason(found.data.pointer("/status/phase").and_then(Value::as_str))
            };
            let mut fact = facts(resource, ns, &found.metadata);
            fact.claim = Some(ClaimFacts { state, controller });
            Ok(fact)
        },
        |name| issue(Some(name), IssueKind::MissingTarget),
    )
    .await?;
    Ok(Some(crate::claims(source, candidates, issues)))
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

/// EndpointSlices labelled for one Service, projected to endpoints.
async fn endpoints(
    deadline: Instant,
    client: &Client,
    catalog: &[Resource],
    ns: &str,
    service: &str,
) -> Result<Input, Failure> {
    let Some(resource) = crate::endpoint_slice_resource(catalog) else {
        return Ok(input(
            Relation::Endpoints,
            vec![],
            vec![issue(None, IssueKind::UnavailableKind)],
        ));
    };
    let api = api(client, resource, ns);
    let action = format!("list {} in {ns}", resource.plural);
    let selector = format!("kubernetes.io/service-name={service}");
    let (found, failed) = pages(
        deadline,
        &action,
        |lp| {
            let api = &api;
            let selector = selector.clone();
            async move { api.list(&lp.labels(&selector)).await }
        },
        |slice| {
            let slice_ns = slice.metadata.namespace.as_deref().unwrap_or(ns);
            endpoints_of(&slice.data, slice_ns)
        },
    )
    .await;
    let mut endpoints = Vec::new();
    let mut malformed = false;
    for page in found {
        match page {
            Ok(page) => endpoints.extend(page),
            Err(()) => malformed = true,
        }
    }
    let mut branch = crate::endpoints(ns, catalog, endpoints);
    let failed = failed.map(|failed| failed.issue()).transpose()?;
    if malformed {
        branch.issues.push(issue(None, IssueKind::Transient));
    }
    if let Some(kind) = failed
        && !(malformed && kind == IssueKind::Transient)
    {
        branch.issues.push(issue(None, kind));
    }
    Ok(branch)
}

/// A raw target field: absent is empty, a non-string is marked malformed.
fn raw_string(target: &Value, field: &str) -> (String, bool) {
    match target.get(field) {
        None => (String::new(), false),
        Some(Value::String(value)) => (value.clone(), false),
        Some(_) => (String::new(), true),
    }
}

/// Raw endpoint values. Identity is validated before any `clean`, in
/// `crate::endpoints`; an absent `apiVersion` stays empty, as the controller
/// writes it. `Err(())` means `endpoints` was present with a non-list value.
fn endpoints_of(data: &Value, slice_namespace: &str) -> Result<Vec<Endpoint>, ()> {
    let items = match data.get("endpoints") {
        None | Some(Value::Null) => return Ok(vec![]),
        Some(Value::Array(items)) => items,
        Some(_) => return Err(()),
    };
    Ok(items
        .iter()
        .map(|endpoint| {
            let addresses = endpoint["addresses"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            let ready = endpoint
                .pointer("/conditions/ready")
                .and_then(Value::as_bool);
            let target = endpoint
                .get("targetRef")
                .filter(|target| target.is_object())
                .map(|target| {
                    let (api_version, bad_api) = raw_string(target, "apiVersion");
                    let (kind, bad_kind) = raw_string(target, "kind");
                    let (name, bad_name) = raw_string(target, "name");
                    let (uid, bad_uid) = raw_string(target, "uid");
                    let (namespace, bad_namespace) = match target.get("namespace") {
                        None => (slice_namespace.to_owned(), false),
                        Some(Value::String(value)) if value.is_empty() => {
                            (slice_namespace.to_owned(), false)
                        }
                        Some(Value::String(value)) => (value.clone(), false),
                        Some(_) => (String::new(), true),
                    };
                    EndpointTarget {
                        api_version,
                        kind,
                        namespace,
                        name,
                        uid,
                        malformed: bad_api || bad_kind || bad_name || bad_uid || bad_namespace,
                    }
                });
            Endpoint {
                addresses,
                ready,
                target,
            }
        })
        .collect())
}

/// Of a message, in characters.
const LONGEST_MESSAGE: usize = 1024;
const LONGEST_REASON: usize = 128;

/// The UID that Events of the object carry. The kubelet reports on a static Pod
/// under the UID it gave it, which the Pod in the API has only as an annotation.
fn event_uid(kind: Option<Kind>, meta: &ObjectMeta) -> &str {
    let plain = |uid: &&String| {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
        !uid.is_empty() && uid.chars().all(is_plain)
    };
    let annotations = meta
        .annotations
        .as_ref()
        .filter(|_| kind == Some(Kind::Pod));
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
    cut(clean_lines(raw), LONGEST_MESSAGE)
}

/// A termination message can be the end of a log, and the cause of a crash is
/// at its end.
fn message_end(raw: &str) -> String {
    let text = clean_lines(raw);
    match text.char_indices().rev().nth(LONGEST_MESSAGE - 1) {
        Some((start, _)) if start > 0 => format!("\u{2026}{}", &text[start..]),
        _ => text,
    }
}

fn clean_lines(raw: &str) -> String {
    let lines: Vec<_> = raw.trim().lines().map(clean).collect();
    lines.join("\n")
}

fn cut(mut text: String, longest: usize) -> String {
    if let Some((end, _)) = text.char_indices().nth(longest) {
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
    let kind = Kind::of(&source.resource);
    let resource = catalog
        .iter()
        .find(|r| r.namespaced && r.same_kind(&source.resource))
        .ok_or(TopologyError::Unsupported)?;
    let ns = source.namespace.as_str();
    let api_ = api(client, resource, ns);
    let action = format!("read {} in {ns}", resource.plural);
    let fail = |f: Failed| TopologyError::Failure(f.failure);

    // A Pod needs its spec, and a workload its selector and own health; both
    // are projected here and the raw object is dropped before any further request.
    let mut workload = None;
    let (meta, pod) = if kind == Some(Kind::Pod) {
        let get = || api_.get_opt(&source.name);
        let found = call(source_deadline, limit, &action, get)
            .await
            .map_err(fail)?;
        found.map(|o| {
            let name = o.metadata.name.clone().unwrap_or_default();
            let pod = PodFacts {
                annotations: annotations(&o.metadata),
                ..pod_facts(&name, &o.data)
            };
            (o.metadata, Some(pod))
        })
    } else if matches!(kind, Some(Kind::Deployment | Kind::ReplicaSet)) {
        let get = || api_.get_opt(&source.name);
        let found = call(source_deadline, limit, &action, get)
            .await
            .map_err(fail)?;
        found.map(|o| {
            let meta = o.metadata.clone();
            workload = if kind == Some(Kind::Deployment) {
                deployment_source(o)
            } else {
                replica_set_source(o)
            };
            (meta, None)
        })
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
    let read = async {
        let mut pod_health = None;
        let mut inputs = match kind {
            Some(kind @ (Kind::Deployment | Kind::ReplicaSet)) => {
                let child = kind.owned_child().expect("owner kinds have a child");
                let listed = owns(deadline, client, catalog, ns, child).await?;
                let health = if let Some(issue) = listed.input.issues.first() {
                    PodHealth::Unknown(child, unread_of(issue.kind))
                } else {
                    read_pod_health(
                        deadline,
                        client,
                        catalog,
                        ns,
                        &facts.object,
                        &listed,
                        workload.as_ref(),
                    )
                    .await?
                };
                pod_health = Some(health);
                vec![listed.input]
            }
            Some(Kind::Pod) => {
                let none = PodFacts::default();
                let pod = facts.pod.as_ref().unwrap_or(&none);
                let mounted = mounts(deadline, client, catalog, ns, pod).await?;
                let selected = selected_by(deadline, client, catalog, ns).await?;
                let claims = claims_of(deadline, client, catalog, ns, &facts).await?;
                let mut inputs = vec![mounted];
                if let Some(claims) = claims {
                    inputs.push(claims);
                }
                inputs.push(selected);
                inputs
            }
            Some(Kind::Service) => {
                vec![endpoints(deadline, client, catalog, ns, &source.name).await?]
            }
            _ => vec![],
        };
        inputs.extend(crate::owned_by(&facts, catalog));
        Ok::<_, Failure>((inputs, pod_health))
    };
    let events = events(deadline, client, ns, &source.name, event_uid(kind, &meta));
    let ((inputs, pod_health), events) =
        tokio::try_join!(read, events).map_err(TopologyError::Failure)?;
    Ok(Snapshot {
        source: facts,
        inputs,
        events,
        pod_health,
    })
}
