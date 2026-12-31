//! The synthetic API server of the M6.0 performance baseline, on loopback only.
//! See `docs/decisions/performance-baseline.md`.
#![allow(dead_code)] // the example and the tests use different subsets

#[path = "baseline_data.rs"]
pub mod data;

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures::Stream;
use http::{Request, Response, StatusCode};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use data::{
    BaselineCase, CHURNED, FINAL_STATUS, GROUPS, KINDS, PODS, created_minute, pod_identity,
    refreshed_status, waits_for,
};

pub const PAGE: usize = 100;
pub const CONTEXT: &str = "baseline";
pub const EVENTS_PER_SECOND: u32 = 100;
pub const EVENTS: usize = 1_000;
/// Events a client may lag behind before the sample is void.
const QUEUE: usize = 256;
const CREATED: &str = "2026-01-01T00:00:00Z";
const PODS_RESOURCE: &str = "pods";
const DEPLOYMENTS: &str = "deployments";

type Body = BoxBody<Bytes, Infallible>;

/// What a test breaks on purpose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fault {
    #[default]
    None,
    MissingPage,
    RepeatedUid,
    /// Half of the changes come, and then nothing.
    StalledChurn,
}

#[derive(Clone, Debug, Default)]
pub struct Churn {
    pub sent: usize,
    pub elapsed: Duration,
    /// Every change was sent.
    pub done: bool,
    pub failed: Option<String>,
}

struct Watcher {
    id: u64,
    resource: &'static str,
    tx: mpsc::Sender<Bytes>,
}

#[derive(Default)]
struct State {
    /// The list and its watch agree on this.
    version: u64,
    /// The Pods of each page, as they stand within `items`.
    pages: Vec<Bytes>,
    watchers: Vec<Watcher>,
    next_watcher: u64,
    pages_served: usize,
    requests: BTreeMap<String, usize>,
    unexpected: Vec<String>,
    churn: Churn,
}

struct Shared {
    case: BaselineCase,
    fault: Fault,
    state: Mutex<State>,
    /// Whether the last page of a list has to wait.
    hold: watch::Sender<bool>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("fixture state")
    }
}

pub struct BaselineFixture {
    shared: Arc<Shared>,
    dir: tempfile::TempDir,
    _server: JoinSet<()>,
}

impl BaselineFixture {
    pub async fn start(case: BaselineCase) -> io::Result<Self> {
        Self::start_with(case, Fault::None).await
    }

    pub async fn start_with(case: BaselineCase, fault: Fault) -> io::Result<Self> {
        let pages = match case {
            BaselineCase::Discovery => Vec::new(),
            _ => (0..PODS / PAGE)
                .map(|page| page_items(case, fault, page))
                .collect(),
        };
        let shared = Arc::new(Shared {
            case,
            fault,
            state: Mutex::new(State {
                version: 1_000,
                pages,
                ..State::default()
            }),
            hold: watch::Sender::new(false),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let dir = tempfile::Builder::new().prefix("kyb-baseline-").tempdir()?;
        std::fs::write(dir.path().join("kubeconfig"), kubeconfig(port))?;

        let served = shared.clone();
        let mut server = JoinSet::new();
        server.spawn(async move {
            // Dropped with this task, so no connection outlives the fixture.
            let mut connections = JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                let shared = served.clone();
                connections.spawn(async move {
                    let service = service_fn(move |request| answer(shared.clone(), request));
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
                while connections.try_join_next().is_some() {}
            }
        });
        Ok(Self {
            shared,
            dir,
            _server: server,
        })
    }

    pub fn kubeconfig_path(&self) -> std::path::PathBuf {
        self.dir.path().join("kubeconfig")
    }

    pub fn directory(&self) -> &Path {
        self.dir.path()
    }

    pub fn active_watches(&self, resource: &str) -> usize {
        let state = self.shared.state();
        let watchers = state.watchers.iter();
        watchers.filter(|w| w.resource == resource).count()
    }

    pub fn unexpected_routes(&self) -> Vec<String> {
        self.shared.state().unexpected.clone()
    }

    pub fn pages_served(&self) -> usize {
        self.shared.state().pages_served
    }

    /// Requests by path, without their queries.
    pub fn requests(&self) -> BTreeMap<String, usize> {
        self.shared.state().requests.clone()
    }

    pub fn page_bytes(&self) -> Vec<usize> {
        self.shared.state().pages.iter().map(Bytes::len).collect()
    }

    pub fn hold_last_page(&self) {
        self.shared.hold.send_replace(true);
    }

    pub fn release(&self) {
        self.shared.hold.send_replace(false);
    }

    pub fn churn(&self) -> Churn {
        self.shared.state().churn.clone()
    }

    /// Gives the first Pod the status of the `round`th refresh and tells no watch,
    /// so that only a new list shows it. Fails as [`refreshed_status`] does.
    pub fn renew(&self, round: usize) -> Result<(), String> {
        let case = self.shared.case;
        let status = refreshed_status(case, round)?;
        let mut state = self.shared.state();
        state.version += 1;
        let first = pod(case, 0, 0, Some(&status), state.version);
        let untouched = (1..PAGE).map(|ix| pod(case, ix, 0, None, 1));
        state.pages[0] = join(std::iter::once(first).chain(untouched));
        Ok(())
    }

    /// Changes one of the first rows [`EVENTS_PER_SECOND`] times a second. Fails
    /// without exactly one open watch, or when the client cannot keep up.
    pub async fn run_churn(&self) -> Churn {
        let step = Duration::from_secs(1) / EVENTS_PER_SECOND;
        let start = Instant::now();
        // Against a fixed schedule, so that a late tick does not lower the rate.
        let mut ticks = tokio::time::interval(step);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Burst);
        let events = match self.shared.fault {
            Fault::StalledChurn => EVENTS / 2,
            _ => EVENTS,
        };
        self.shared.state().churn = Churn::default();
        for event in 0..events {
            ticks.tick().await;
            let sent = self.send_change(event);
            let mut state = self.shared.state();
            state.churn.elapsed = start.elapsed();
            match sent {
                Ok(()) => state.churn.sent += 1,
                Err(why) => {
                    state.churn.failed = Some(why);
                    break;
                }
            }
        }
        if self.churn().sent == EVENTS {
            // The next list has to agree with what the watch told.
            let page = changed_page(self.shared.case);
            let mut state = self.shared.state();
            state.pages[0] = page;
            state.churn.done = true;
        }
        self.churn()
    }

    fn send_change(&self, event: usize) -> Result<(), String> {
        let mut state = self.shared.state();
        state.version += 1;
        let object = changed(self.shared.case, event, state.version);
        let mut line = serde_json::to_vec(&json!({"type": "MODIFIED", "object": object}))
            .expect("serialize an event");
        line.push(b'\n');
        let mut watchers = state
            .watchers
            .iter()
            .filter(|w| w.resource == PODS_RESOURCE);
        let (Some(watcher), None) = (watchers.next(), watchers.next()) else {
            return Err("there is not exactly one Pod watch".into());
        };
        watcher
            .tx
            .try_send(line.into())
            .map_err(|_| format!("the client is more than {QUEUE} events behind"))
    }
}

fn kubeconfig(port: u16) -> String {
    format!(
        "apiVersion: v1\nkind: Config\ncurrent-context: {CONTEXT}\n\
         clusters:\n- name: {CONTEXT}\n  cluster:\n    server: http://127.0.0.1:{port}\n\
         users:\n- name: {CONTEXT}\n  user: {{}}\n\
         contexts:\n- name: {CONTEXT}\n  context:\n    cluster: {CONTEXT}\n    user: {CONTEXT}\n    namespace: ns-000\n"
    )
}

// ---- data ------------------------------------------------------------------

fn page_items(case: BaselineCase, fault: Fault, page: usize) -> Bytes {
    let first = page * PAGE;
    join((first..first + PAGE).map(|ix| {
        let mut pod = pod(case, ix, 0, None, 1);
        if fault == Fault::RepeatedUid && ix == PODS / 2 {
            pod["metadata"]["uid"] = json!(pod_identity(case, ix - 1).2);
        }
        pod
    }))
}

/// The first page after every change.
fn changed_page(case: BaselineCase) -> Bytes {
    let untouched = (CHURNED..PAGE).map(|ix| pod(case, ix, 0, None, 1));
    let last = EVENTS - CHURNED;
    join(
        (last..EVENTS)
            .map(|event| changed(case, event, 1))
            .chain(untouched),
    )
}

fn join(pods: impl Iterator<Item = Value>) -> Bytes {
    let pods: Vec<_> = pods.map(|pod| pod.to_string()).collect();
    pods.join(",").into()
}

/// The Pod that `event` changes, as it is then. No two are the same.
fn changed(case: BaselineCase, event: usize, version: u64) -> Value {
    let waiting = (event + 1 == EVENTS).then_some(FINAL_STATUS);
    pod(case, event % CHURNED, event + 1, waiting, version)
}

/// As large as a real one: a bare Pod would make decoding look several times cheaper.
fn pod(
    case: BaselineCase,
    ix: usize,
    restarts: usize,
    waiting: Option<&str>,
    version: u64,
) -> Value {
    let (namespace, name, uid) = pod_identity(case, ix);
    let varied = case.is_varied();
    let waiting = waiting.or_else(|| waits_for(ix).filter(|_| varied));
    let created = if varied {
        let minute = created_minute(ix);
        let (day, hour) = (minute / 1_440 + 1, minute / 60 % 24);
        format!("2026-01-{day:02}T{hour:02}:{:02}:00Z", minute % 60)
    } else {
        CREATED.into()
    };
    let names = ["app", "proxy"];
    let containers: Vec<_> = names.iter().map(|name| container(name)).collect();
    let statuses: Vec<_> = names
        .iter()
        .map(|container| {
            let state = match waiting {
                Some(reason) => json!({"waiting": {"reason": reason}}),
                None => json!({"running": {"startedAt": CREATED}}),
            };
            json!({
                "name": container, "ready": waiting.is_none(), "started": waiting.is_none(),
                "restartCount": if *container == "app" { restarts } else { 0 },
                "image": format!("registry.example.invalid/team/{container}:1.27.4"),
                "imageID": format!("registry.example.invalid/team/{container}@sha256:{:064x}", 7),
                "containerID": format!("containerd://{ix:064x}"),
                "state": state, "lastState": {},
            })
        })
        .collect();
    let conditions: Vec<_> = [
        "PodReadyToStartContainers",
        "Initialized",
        "Ready",
        "ContainersReady",
        "PodScheduled",
    ]
    .iter()
    .map(|kind| {
        json!({"type": kind, "status": "True", "lastProbeTime": null, "lastTransitionTime": CREATED})
    })
    .collect();
    let label = |key: &str| format!("app.example.invalid/{key}");
    let labels: BTreeMap<_, _> = (0..8)
        .map(|n| {
            let value = if varied && n == 0 { ix % 8 } else { n };
            (
                label(&format!("label-{n}")),
                format!("value-of-label-{value}"),
            )
        })
        .collect();
    let annotations: BTreeMap<_, _> = (0..4)
        .map(|n| (label(&format!("annotation-{n}")), format!("{n:064x}")))
        .collect();
    json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {
            "name": name, "generateName": "web-6d4b75cb6d-", "namespace": namespace, "uid": uid,
            "resourceVersion": version.to_string(), "creationTimestamp": created,
            "labels": labels, "annotations": annotations,
            "ownerReferences": [{
                "apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web-6d4b75cb6d",
                "uid": "00000000-0000-4000-9000-000000000000",
                "controller": true, "blockOwnerDeletion": true,
            }],
            "managedFields": [
                managed("kube-controller-manager", None),
                managed("kubelet", Some("status")),
            ],
        },
        "spec": {
            "containers": containers,
            "volumes": [
                {"name": "config", "configMap": {"name": "web-config", "defaultMode": 420}},
                {"name": "cache", "emptyDir": {}},
                {"name": "api-access", "projected": {"defaultMode": 420, "sources": [
                    {"serviceAccountToken": {"expirationSeconds": 3607, "path": "token"}},
                    {"configMap": {"name": "kube-root-ca.crt",
                        "items": [{"key": "ca.crt", "path": "ca.crt"}]}},
                ]}},
            ],
            "nodeName": format!("node-{:03}", ix % 100),
            "restartPolicy": "Always", "dnsPolicy": "ClusterFirst",
            "serviceAccountName": "web", "schedulerName": "default-scheduler",
            "terminationGracePeriodSeconds": 30, "securityContext": {},
            "tolerations": [{"key": "node.kubernetes.io/not-ready", "operator": "Exists",
                "effect": "NoExecute", "tolerationSeconds": 300}],
        },
        "status": {
            "phase": "Running", "conditions": conditions, "containerStatuses": statuses,
            "hostIP": "192.0.2.1", "podIP": format!("10.0.{}.{}", ix / 250, ix % 250 + 1),
            "startTime": CREATED, "qosClass": "Burstable",
        },
    })
}

fn container(name: &str) -> Value {
    let env: Vec<_> = (0..15)
        .map(|n| json!({"name": format!("SETTING_{n:02}"), "value": format!("synthetic-value-{n:02}")}))
        .collect();
    let probe = |path: &str| {
        json!({"httpGet": {"path": path, "port": 8080, "scheme": "HTTP"},
            "periodSeconds": 10, "timeoutSeconds": 1, "successThreshold": 1, "failureThreshold": 3})
    };
    json!({
        "name": name, "image": format!("registry.example.invalid/team/{name}:1.27.4"),
        "imagePullPolicy": "IfNotPresent",
        "ports": [{"name": "http", "containerPort": 8080, "protocol": "TCP"}],
        "env": env,
        "resources": {"limits": {"cpu": "500m", "memory": "512Mi"},
            "requests": {"cpu": "100m", "memory": "128Mi"}},
        "livenessProbe": probe("/healthz"), "readinessProbe": probe("/readyz"),
        "volumeMounts": [
            {"name": "config", "mountPath": "/etc/web", "readOnly": true},
            {"name": "cache", "mountPath": "/var/cache/web"},
            {"name": "api-access", "readOnly": true,
                "mountPath": "/var/run/secrets/kubernetes.io/serviceaccount"},
        ],
    })
}

/// The shape of a real entry, whose keys are most of its size.
fn managed(manager: &str, subresource: Option<&str>) -> Value {
    let fields = match subresource {
        Some(_) => {
            let condition = |kind: &str| {
                let key = format!("k:{{\"type\":\"{kind}\"}}");
                (
                    key,
                    json!({".": {}, "f:lastProbeTime": {}, "f:lastTransitionTime": {},
                    "f:status": {}, "f:type": {}}),
                )
            };
            let conditions: BTreeMap<_, _> = ["ContainersReady", "Initialized", "Ready"]
                .map(condition)
                .into();
            json!({"f:status": {"f:conditions": conditions, "f:containerStatuses": {},
                "f:hostIP": {}, "f:phase": {}, "f:podIP": {}, "f:startTime": {}}})
        }
        None => {
            let env: BTreeMap<_, _> = (0..15)
                .map(|n| {
                    let key = format!("k:{{\"name\":\"SETTING_{n:02}\"}}");
                    (key, json!({".": {}, "f:name": {}, "f:value": {}}))
                })
                .collect();
            json!({"f:metadata": {"f:generateName": {}, "f:labels": {".": {}}},
                "f:spec": {"f:containers": {"k:{\"name\":\"app\"}": {".": {}, "f:env": env,
                    "f:image": {}, "f:livenessProbe": {}, "f:readinessProbe": {}, "f:resources": {}}}}})
        }
    };
    let mut entry = json!({"manager": manager, "operation": "Update", "apiVersion": "v1",
        "time": CREATED, "fieldsType": "FieldsV1", "fieldsV1": fields});
    if let Some(subresource) = subresource {
        entry["subresource"] = json!(subresource);
    }
    entry
}

fn deployments(version: u64) -> Value {
    let items: Vec<_> = ["api", "web", "worker"]
        .iter()
        .enumerate()
        .map(|(ix, name)| {
            json!({
                "metadata": {"name": name, "namespace": "ns-000", "creationTimestamp": CREATED,
                    "uid": format!("00000000-0000-4000-a000-{ix:012}"), "resourceVersion": "1"},
                "spec": {"replicas": 1, "selector": {}, "template": {}},
                "status": {"replicas": 1, "readyReplicas": 1, "updatedReplicas": 1,
                    "availableReplicas": 1},
            })
        })
        .collect();
    json!({"apiVersion": "apps/v1", "kind": "DeploymentList",
        "metadata": {"resourceVersion": version.to_string()}, "items": items})
}

fn group(ix: usize) -> String {
    format!("g{ix:02}.baseline.example")
}

/// The kinds of the synthetic group at `ix`: 10 each, but 9 in the last two.
pub fn group_size(ix: usize) -> usize {
    let kinds = KINDS - 2; // Pods and Deployments
    kinds / GROUPS + usize::from(ix < kinds % GROUPS)
}

fn kinds(group_version: &str, kinds: &[(String, String)]) -> Value {
    let resources: Vec<_> = kinds
        .iter()
        .map(|(plural, kind)| {
            json!({"name": plural, "singularName": kind.to_lowercase(), "kind": kind,
                "namespaced": true, "verbs": ["get", "list", "watch"]})
        })
        .collect();
    json!({"kind": "APIResourceList", "apiVersion": "v1", "groupVersion": group_version,
        "resources": resources})
}

fn discovery(case: BaselineCase, path: &str) -> Option<Value> {
    let synthetic = match case {
        BaselineCase::Discovery => GROUPS,
        _ => 0,
    };
    let of = |plural: &str, kind: &str| [(plural.to_string(), kind.to_string())];
    Some(match path {
        "/api" => {
            json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []})
        }
        "/api/v1" => kinds("v1", &of(PODS_RESOURCE, "Pod")),
        "/apis/apps/v1" => kinds("apps/v1", &of(DEPLOYMENTS, "Deployment")),
        "/apis" => {
            let groups: Vec<_> = std::iter::once("apps".to_string())
                .chain((0..synthetic).map(group))
                .map(|name| {
                    let version = json!({"groupVersion": format!("{name}/v1"), "version": "v1"});
                    json!({"name": name, "versions": [version.clone()], "preferredVersion": version})
                })
                .collect();
            json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": groups})
        }
        _ => {
            let ix = (0..synthetic).find(|ix| path == format!("/apis/{}/v1", group(*ix)))?;
            let named = |n| (format!("widget{ix:02}x{n}s"), format!("Widget{ix:02}x{n}"));
            let named: Vec<_> = (0..group_size(ix)).map(named).collect();
            kinds(&format!("{}/v1", group(ix)), &named)
        }
    })
}

// ---- server ----------------------------------------------------------------

fn reply(code: StatusCode, body: impl Into<Bytes>) -> Response<Body> {
    Response::builder()
        .status(code)
        .header("content-type", "application/json")
        .body(Full::new(body.into()).boxed())
        .expect("build a response")
}

fn refuse(shared: &Shared, code: StatusCode, reason: &str, request: String) -> Response<Body> {
    shared.state().unexpected.push(request);
    let status = json!({"kind": "Status", "apiVersion": "v1", "metadata": {}, "status": "Failure",
        "message": "refused by the baseline fixture", "reason": reason, "code": code.as_u16()});
    reply(code, status.to_string())
}

async fn answer(
    shared: Arc<Shared>,
    request: Request<Incoming>,
) -> Result<Response<Body>, Infallible> {
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();
    let line = format!("{} {path}?{query}", request.method());
    if request.method() != http::Method::GET {
        return Ok(refuse(
            &shared,
            StatusCode::METHOD_NOT_ALLOWED,
            "MethodNotAllowed",
            line,
        ));
    }
    *shared.state().requests.entry(path.clone()).or_default() += 1;
    if let Some(body) = discovery(shared.case, &path) {
        return Ok(reply(StatusCode::OK, body.to_string()));
    }
    let param = |key: &str| {
        let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        pairs.find(|(k, _)| *k == key).map(|(_, value)| value)
    };
    // Each case is listed in one way, so that no client measures another by mistake.
    let resource = match (shared.case, path.as_str()) {
        (
            BaselineCase::One | BaselineCase::OneVaried | BaselineCase::Refresh,
            "/api/v1/namespaces/ns-000/pods",
        )
        | (BaselineCase::All | BaselineCase::AllVaried, "/api/v1/pods") => PODS_RESOURCE,
        (_, "/apis/apps/v1/namespaces/ns-000/deployments" | "/apis/apps/v1/deployments") => {
            DEPLOYMENTS
        }
        _ => return Ok(refuse(&shared, StatusCode::NOT_FOUND, "NotFound", line)),
    };
    if matches!(param("watch"), Some("true" | "1")) {
        let version = shared.state().version.to_string();
        if param("resourceVersion") != Some(&*version) {
            return Ok(refuse(&shared, StatusCode::GONE, "Expired", line));
        }
        return Ok(open_watch(shared, resource));
    }
    if resource == DEPLOYMENTS {
        let version = shared.state().version;
        return Ok(reply(StatusCode::OK, deployments(version).to_string()));
    }
    let limit = PAGE.to_string();
    let page = match param("continue") {
        _ if param("limit") != Some(&*limit) => None,
        None => Some(0),
        Some(token) => page_of(token, shared.state().version),
    };
    let Some(page) = page else {
        return Ok(refuse(&shared, StatusCode::BAD_REQUEST, "BadRequest", line));
    };
    let last = PODS / PAGE - 1;
    if page == last {
        let mut hold = shared.hold.subscribe();
        let _ = hold.wait_for(|held| !held).await;
    }
    let next = match shared.fault {
        Fault::MissingPage if page == last / 2 => page + 2,
        _ => page + 1,
    };
    let mut state = shared.state();
    state.pages_served += 1;
    let version = state.version;
    let mut metadata = json!({"resourceVersion": version.to_string()});
    if next <= last {
        metadata["continue"] = json!(token_of(next, version));
    }
    let items = state.pages[page].clone();
    drop(state);
    let mut body = Vec::with_capacity(items.len() + 256);
    body.extend(
        format!(r#"{{"kind":"PodList","apiVersion":"v1","metadata":{metadata},"items":["#).bytes(),
    );
    body.extend_from_slice(&items);
    body.extend(b"]}");
    Ok(reply(StatusCode::OK, body))
}

/// Says nothing to a client, and is good only for the version it was made for.
fn token_of(page: usize, version: u64) -> String {
    format!(
        "{:016x}",
        (version << 16 | page as u64) ^ 0x6b79_6265_726e_6574
    )
}

fn page_of(token: &str, version: u64) -> Option<usize> {
    (1..PODS / PAGE).find(|page| token_of(*page, version) == token)
}

struct Events {
    rx: mpsc::Receiver<Bytes>,
    shared: Arc<Shared>,
    id: u64,
}

impl Stream for Events {
    type Item = Result<Frame<Bytes>, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx
            .poll_recv(cx)
            .map(|line| line.map(|line| Ok(Frame::data(line))))
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        self.shared.state().watchers.retain(|w| w.id != self.id);
    }
}

fn open_watch(shared: Arc<Shared>, resource: &'static str) -> Response<Body> {
    let (tx, rx) = mpsc::channel(QUEUE);
    let id = {
        let mut state = shared.state();
        state.next_watcher += 1;
        let id = state.next_watcher;
        state.watchers.push(Watcher { id, resource, tx });
        id
    };
    Response::builder()
        .header("content-type", "application/json")
        .body(StreamBody::new(Events { rx, shared, id }).boxed())
        .expect("build a watch")
}
