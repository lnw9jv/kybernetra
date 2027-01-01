//! Reusable local HTTP Kubernetes API fixture for `kube_http` and `mock_api`.
//!
//! Binds one ephemeral loopback listener per context (`127.0.0.1:0`), writes a
//! private temporary kubeconfig with synthetic endpoints only, and exposes
//! deterministic controls for watch mutations, HTTP 503 outages, auth gating,
//! and held `GET /api` cancellation checks.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};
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
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;

pub const CTX_A: &str = "fixture-a";
pub const CTX_B: &str = "fixture-b";
pub const CTX_UNAUTHORIZED: &str = "fixture-unauthorized";
pub const CTX_FORBIDDEN: &str = "fixture-forbidden";
/// The M3.1 topology scenario: checkout Deployment → ReplicaSet → Pod →
/// ConfigMap and Service, in `payments`.
pub const CTX_TOPO: &str = "fixture-topology";

pub const CANCEL_CUTOFF: Duration = Duration::from_secs(7);
pub const FIXTURE_HOLD_DEADLINE: Duration = Duration::from_secs(10);

const SYNTHETIC_TOKEN: &str = "synthetic-fixture-token";

type RespBody = BoxBody<Bytes, io::Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldOutcome {
    Active,
    Cancelled,
    LateDisconnect,
    Released,
    TimedOut,
}

impl HoldOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            HoldOutcome::Active => "active",
            HoldOutcome::Cancelled => "cancelled",
            HoldOutcome::LateDisconnect => "late disconnect",
            HoldOutcome::Released => "released",
            HoldOutcome::TimedOut => "timed out",
        }
    }
}

#[derive(Debug, Clone)]
pub struct HoldRecord {
    pub id: u64,
    pub received_at: Instant,
    pub disconnected_at: Option<Instant>,
    pub finished_at: Option<Instant>,
    pub outcome: HoldOutcome,
    pub b_first_api_after: Option<Duration>,
}

impl HoldRecord {
    pub fn disconnect_elapsed(&self) -> Option<Duration> {
        self.disconnected_at
            .map(|t| t.duration_since(self.received_at))
    }

    pub fn elapsed_since_receipt(&self) -> Duration {
        self.finished_at
            .unwrap_or_else(Instant::now)
            .duration_since(self.received_at)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ContextKind {
    A,
    B,
    Unauthorized,
    Forbidden,
    Topo,
}

const ALL_KINDS: [ContextKind; 5] = [
    ContextKind::A,
    ContextKind::B,
    ContextKind::Unauthorized,
    ContextKind::Forbidden,
    ContextKind::Topo,
];

impl ContextKind {
    fn name(self) -> &'static str {
        match self {
            ContextKind::A => CTX_A,
            ContextKind::B => CTX_B,
            ContextKind::Unauthorized => CTX_UNAUTHORIZED,
            ContextKind::Forbidden => CTX_FORBIDDEN,
            ContextKind::Topo => CTX_TOPO,
        }
    }

    fn namespace(self) -> &'static str {
        match self {
            ContextKind::A | ContextKind::Topo => "payments",
            ContextKind::B => "orders",
            ContextKind::Unauthorized | ContextKind::Forbidden => "default",
        }
    }
}

#[derive(Clone)]
struct WatchEvent {
    rv: u64,
    kind: &'static str,
    object: Value,
}

impl WatchEvent {
    fn to_ndjson_bytes(&self) -> Bytes {
        let mut line = serde_json::to_vec(&json!({
            "type": self.kind,
            "object": self.object,
        }))
        .expect("serialize watch event");
        line.push(b'\n');
        Bytes::from(line)
    }
}

struct WatchSender {
    id: u64,
    resource: &'static str,
    tx: mpsc::UnboundedSender<Result<Frame<Bytes>, io::Error>>,
}

struct CtxState {
    route_counts: BTreeMap<String, usize>,
    unexpected_routes: Vec<String>,
    status_503_count: usize,
    offline: bool,
    auth_ok: bool,
    rv: u64,
    configmaps: Vec<Value>,
    cm_events: Vec<WatchEvent>,
    watches: Vec<WatchSender>,
    next_watch_id: u64,
    pending_hold_id: Option<u64>,
    active_release: Option<(u64, oneshot::Sender<()>)>,
    last_hold: Option<HoldRecord>,
    topo: Topo,
    notify: Arc<Notify>,
}

impl CtxState {
    fn new(kind: ContextKind) -> Self {
        let configmaps = match kind {
            ContextKind::A => vec![configmap("payments", "baseline", "uid-a-cm-baseline", 1)],
            ContextKind::B
            | ContextKind::Unauthorized
            | ContextKind::Forbidden
            | ContextKind::Topo => vec![],
        };
        Self {
            route_counts: BTreeMap::new(),
            unexpected_routes: Vec::new(),
            status_503_count: 0,
            offline: false,
            auth_ok: kind != ContextKind::Unauthorized,
            rv: 1,
            configmaps,
            cm_events: Vec::new(),
            watches: Vec::new(),
            next_watch_id: 1,
            pending_hold_id: None,
            active_release: None,
            last_hold: None,
            topo: Topo::default(),
            notify: Arc::new(Notify::new()),
        }
    }

    fn record_route(&mut self, route: &str) {
        *self.route_counts.entry(route.to_string()).or_insert(0) += 1;
        self.notify.notify_waiters();
    }

    fn record_unexpected(&mut self, route: &str) {
        self.unexpected_routes.push(route.to_string());
        self.notify.notify_waiters();
    }

    fn total_requests(&self) -> usize {
        self.route_counts.values().sum::<usize>() + self.unexpected_routes.len()
    }

    fn active_watches(&self, resource: Option<&str>) -> usize {
        match resource {
            Some(r) => self.watches.iter().filter(|w| w.resource == r).count(),
            None => self.watches.len(),
        }
    }

    fn has_active_hold(&self) -> bool {
        self.last_hold
            .as_ref()
            .is_some_and(|h| h.outcome == HoldOutcome::Active)
    }
}

/// The mutable facts of `fixture-topology`.
struct Topo {
    pod_uid: String,
    services_denied: bool,
    /// Every request in arrival order: `VERB path [metadata]`.
    trace: Vec<String>,
    hold_armed: bool,
    hold_release: Option<oneshot::Sender<()>>,
    held: usize,
    cancelled: usize,
    /// Followed log streams whose client is still there.
    open_logs: usize,
}

impl Default for Topo {
    fn default() -> Self {
        Self {
            pod_uid: "uid-t-pod-abcde".into(),
            services_denied: false,
            trace: Vec::new(),
            hold_armed: false,
            hold_release: None,
            held: 0,
            cancelled: 0,
            open_logs: 0,
        }
    }
}

struct Shared {
    states: BTreeMap<&'static str, Arc<Mutex<CtxState>>>,
    next_hold_id: AtomicU64,
}

impl Shared {
    fn state(&self, name: &str) -> Arc<Mutex<CtxState>> {
        self.states[name].clone()
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Fixture {
    shared: Arc<Shared>,
    _owned_dir: Option<TempDir>,
    kubeconfig_dir: PathBuf,
    kubeconfig_path: PathBuf,
    tasks: Vec<JoinHandle<()>>,
    ports: BTreeMap<&'static str, u16>,
}

impl Fixture {
    pub async fn start() -> io::Result<Self> {
        let temp_dir = TempDir::new("kyb-http-fixture")?;
        let dir_path = temp_dir.path().to_path_buf();
        Self::start_with_dir(dir_path, Some(temp_dir)).await
    }

    /// Starts the fixture writing its synthetic `kubeconfig` into a
    /// caller-owned directory. The directory is not removed on drop so a
    /// parent process can clean it up even after killing a timed-out child.
    pub async fn start_in(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        Self::start_with_dir(dir.to_path_buf(), None).await
    }

    async fn start_with_dir(
        kubeconfig_dir: PathBuf,
        owned_dir: Option<TempDir>,
    ) -> io::Result<Self> {
        let kinds = ALL_KINDS;

        let mut states = BTreeMap::new();
        for kind in kinds {
            states.insert(kind.name(), Arc::new(Mutex::new(CtxState::new(kind))));
        }
        let shared = Arc::new(Shared {
            states,
            next_hold_id: AtomicU64::new(1),
        });

        let mut tasks = Vec::new();
        let mut ports = BTreeMap::new();

        for kind in kinds {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let port = listener.local_addr()?.port();
            ports.insert(kind.name(), port);
            let shared_for_listener = shared.clone();
            let task = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let io = TokioIo::new(stream);
                    let shared_for_conn = shared_for_listener.clone();
                    tokio::spawn(async move {
                        let svc = service_fn(move |req| {
                            handle_request(kind, shared_for_conn.clone(), req)
                        });
                        let _ = http1::Builder::new().serve_connection(io, svc).await;
                    });
                }
            });
            tasks.push(task);
        }

        let kubeconfig_path = kubeconfig_dir.join("kubeconfig");
        let yaml = render_kubeconfig(&ports);
        fs::write(&kubeconfig_path, yaml)?;

        Ok(Self {
            shared,
            _owned_dir: owned_dir,
            kubeconfig_dir,
            kubeconfig_path,
            tasks,
            ports,
        })
    }

    pub fn kubeconfig_path(&self) -> &Path {
        &self.kubeconfig_path
    }

    pub fn temp_dir(&self) -> &Path {
        &self.kubeconfig_dir
    }

    pub fn total_requests(&self) -> usize {
        self.shared
            .states
            .values()
            .map(|s| s.lock().unwrap().total_requests())
            .sum()
    }

    pub fn route_count(&self, ctx: &str, route: &str) -> usize {
        self.shared
            .state(ctx)
            .lock()
            .unwrap()
            .route_counts
            .get(route)
            .copied()
            .unwrap_or(0)
    }

    pub fn unexpected_routes(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (name, state) in &self.shared.states {
            for r in &state.lock().unwrap().unexpected_routes {
                out.push(((*name).to_string(), r.clone()));
            }
        }
        out
    }

    pub fn status_503_count(&self, ctx: &str) -> usize {
        self.shared.state(ctx).lock().unwrap().status_503_count
    }

    pub fn active_watches(&self, ctx: &str, resource: Option<&str>) -> usize {
        self.shared
            .state(ctx)
            .lock()
            .unwrap()
            .active_watches(resource)
    }

    pub async fn wait_for_watch(&self, ctx: &str, resource: &str, timeout: Duration) -> bool {
        let state = self.shared.state(ctx);
        let notify = state.lock().unwrap().notify.clone();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = notify.notified();
            if state.lock().unwrap().active_watches(Some(resource)) > 0 {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return state.lock().unwrap().active_watches(Some(resource)) > 0;
            }
        }
    }

    pub async fn wait_for_503(&self, ctx: &str, min_count: usize, timeout: Duration) -> bool {
        let state = self.shared.state(ctx);
        let notify = state.lock().unwrap().notify.clone();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = notify.notified();
            if state.lock().unwrap().status_503_count >= min_count {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return state.lock().unwrap().status_503_count >= min_count;
            }
        }
    }

    /// Adds ConfigMap `m2-probe` to `fixture-a/payments`, even while offline.
    pub fn add_probe(&self) -> bool {
        let state = self.shared.state(CTX_A);
        let mut s = state.lock().unwrap();
        if s.configmaps
            .iter()
            .any(|cm| cm["metadata"]["name"] == "m2-probe")
        {
            return false;
        }
        s.rv += 1;
        let rv = s.rv;
        let cm = configmap("payments", "m2-probe", "uid-a-cm-m2-probe", rv);
        s.configmaps.push(cm.clone());
        let event = WatchEvent {
            rv,
            kind: "ADDED",
            object: cm,
        };
        s.cm_events.push(event.clone());
        if !s.offline {
            let bytes = event.to_ndjson_bytes();
            s.watches.retain(|w| {
                if w.resource == "configmaps" {
                    w.tx.send(Ok(Frame::data(bytes.clone()))).is_ok()
                } else {
                    true
                }
            });
        }
        s.notify.notify_waiters();
        true
    }

    /// Deletes ConfigMap `m2-probe` from `fixture-a/payments`, even while offline.
    pub fn delete_probe(&self) -> bool {
        let state = self.shared.state(CTX_A);
        let mut s = state.lock().unwrap();
        let Some(idx) = s
            .configmaps
            .iter()
            .position(|cm| cm["metadata"]["name"] == "m2-probe")
        else {
            return false;
        };
        s.rv += 1;
        let rv = s.rv;
        let mut cm = s.configmaps.remove(idx);
        cm["metadata"]["resourceVersion"] = json!(rv.to_string());
        let event = WatchEvent {
            rv,
            kind: "DELETED",
            object: cm,
        };
        s.cm_events.push(event.clone());
        if !s.offline {
            let bytes = event.to_ndjson_bytes();
            s.watches.retain(|w| {
                if w.resource == "configmaps" {
                    w.tx.send(Ok(Frame::data(bytes.clone()))).is_ok()
                } else {
                    true
                }
            });
        }
        s.notify.notify_waiters();
        true
    }

    /// Marks `fixture-a` offline BEFORE cutting all active watch streams with
    /// an I/O error so reconnect attempts hit HTTP 503 immediately.
    pub fn offline(&self) {
        let state = self.shared.state(CTX_A);
        let mut s = state.lock().unwrap();
        s.offline = true;
        let watches = std::mem::take(&mut s.watches);
        for w in watches {
            let _ = w.tx.send(Err(io::Error::new(
                ErrorKind::ConnectionReset,
                "fixture offline",
            )));
        }
        s.notify.notify_waiters();
    }

    /// Restores `fixture-a` so subsequent LIST/WATCH requests succeed again.
    pub fn online(&self) {
        let state = self.shared.state(CTX_A);
        let mut s = state.lock().unwrap();
        s.offline = false;
        s.notify.notify_waiters();
    }

    /// Allows `fixture-unauthorized` to pass discovery and list Pods.
    pub fn auth_ok(&self) {
        let state = self.shared.state(CTX_UNAUTHORIZED);
        let mut s = state.lock().unwrap();
        s.auth_ok = true;
        s.notify.notify_waiters();
    }

    /// Arms a hold on `fixture-a`'s next `GET /api`. Returns the hold ID.
    pub fn hold(&self) -> u64 {
        let id = self.shared.next_hold_id.fetch_add(1, Ordering::Relaxed);
        let state = self.shared.state(CTX_A);
        let mut s = state.lock().unwrap();
        s.pending_hold_id = Some(id);
        s.notify.notify_waiters();
        id
    }

    /// Releases the currently held `GET /api` on `fixture-a`, if still active.
    /// Safe to call after cancellation, timeout, or an earlier release.
    pub fn release(&self) -> bool {
        let state = self.shared.state(CTX_A);
        let mut s = state.lock().unwrap();
        s.pending_hold_id = None;
        if let Some((_, tx)) = s.active_release.take() {
            let _ = tx.send(());
            s.notify.notify_waiters();
            return true;
        }
        s.notify.notify_waiters();
        false
    }

    pub fn last_hold(&self) -> Option<HoldRecord> {
        self.shared.state(CTX_A).lock().unwrap().last_hold.clone()
    }

    pub async fn wait_for_hold_active(&self, id: u64, timeout: Duration) -> bool {
        let state = self.shared.state(CTX_A);
        let notify = state.lock().unwrap().notify.clone();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = notify.notified();
            if state
                .lock()
                .unwrap()
                .last_hold
                .as_ref()
                .is_some_and(|h| h.id == id && h.outcome == HoldOutcome::Active)
            {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return false;
            }
        }
    }

    pub async fn wait_for_hold_done(&self, id: u64, timeout: Duration) -> Option<HoldRecord> {
        let state = self.shared.state(CTX_A);
        let notify = state.lock().unwrap().notify.clone();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = notify.notified();
            if let Some(record) = state
                .lock()
                .unwrap()
                .last_hold
                .as_ref()
                .filter(|h| h.id == id && h.outcome != HoldOutcome::Active)
                .cloned()
            {
                return Some(record);
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return None;
            }
        }
    }

    // ---- fixture-topology controls ----------------------------------------

    /// Every request `fixture-topology` has seen, oldest first.
    pub fn topology_trace(&self) -> Vec<String> {
        self.shared
            .state(CTX_TOPO)
            .lock()
            .unwrap()
            .topo
            .trace
            .clone()
    }

    /// From now on every Service request on `fixture-topology` is a 403.
    pub fn deny_services(&self) {
        let state = self.shared.state(CTX_TOPO);
        let mut s = state.lock().unwrap();
        s.topo.services_denied = true;
        s.notify.notify_waiters();
    }

    /// Replaces the checkout Pod with one of the same name and a new UID.
    /// Returns the new UID.
    pub fn recreate_pod(&self) -> String {
        let state = self.shared.state(CTX_TOPO);
        let mut s = state.lock().unwrap();
        s.topo.pod_uid = format!("{}-again", s.topo.pod_uid);
        s.notify.notify_waiters();
        s.topo.pod_uid.clone()
    }

    /// The next `GET` of the checkout Pod waits until released or cancelled.
    pub fn hold_pod_get(&self) {
        let state = self.shared.state(CTX_TOPO);
        let mut s = state.lock().unwrap();
        s.topo.hold_armed = true;
        s.notify.notify_waiters();
    }

    /// Lets a held Pod `GET` answer. `false` when none is waiting.
    pub fn release_pod_get(&self) -> bool {
        let state = self.shared.state(CTX_TOPO);
        let mut s = state.lock().unwrap();
        s.topo.hold_armed = false;
        let sent = s.topo.hold_release.take().map(|tx| tx.send(()).is_ok());
        s.notify.notify_waiters();
        sent.unwrap_or(false)
    }

    pub fn pod_gets_held(&self) -> usize {
        self.shared.state(CTX_TOPO).lock().unwrap().topo.held
    }

    /// Held Pod reads whose client went away before the release.
    pub fn pod_gets_cancelled(&self) -> usize {
        self.shared.state(CTX_TOPO).lock().unwrap().topo.cancelled
    }

    pub fn open_logs(&self) -> usize {
        self.shared.state(CTX_TOPO).lock().unwrap().topo.open_logs
    }

    /// Waits until `check` holds for `fixture-topology`, or the timeout passes.
    pub async fn wait_topology(&self, timeout: Duration, check: impl Fn(&Self) -> bool) -> bool {
        let notify = self.shared.state(CTX_TOPO).lock().unwrap().notify.clone();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = notify.notified();
            if check(self) {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return check(self);
            }
        }
    }

    /// Formats a safe status summary without making any HTTP requests.
    pub fn status_report(&self) -> String {
        let mut lines = Vec::new();
        for name in [CTX_A, CTX_B, CTX_UNAUTHORIZED, CTX_FORBIDDEN, CTX_TOPO] {
            let state = self.shared.state(name);
            let s = state.lock().unwrap();
            let port = self.ports[name];
            let held = usize::from(s.has_active_hold());
            lines.push(format!(
                "{name} (127.0.0.1:{port}): total={} watches={} held={held} 503={} offline={} auth_ok={}",
                s.total_requests(),
                s.active_watches(None),
                s.status_503_count,
                s.offline,
                s.auth_ok,
            ));
            for (route, count) in &s.route_counts {
                lines.push(format!("  {route}: {count}"));
            }
            if !s.unexpected_routes.is_empty() {
                lines.push(format!("  unexpected: {:?}", s.unexpected_routes));
            }
            if name == CTX_TOPO {
                lines.push(format!(
                    "  topology: {} requests traced, open logs={}, denied services={}, pod GET held={} cancelled={}",
                    s.topo.trace.len(),
                    s.topo.open_logs,
                    s.topo.services_denied,
                    s.topo.held,
                    s.topo.cancelled,
                ));
            }
            if name == CTX_A
                && let Some(h) = &s.last_hold
            {
                let b_rel = h
                    .b_first_api_after
                    .map(|d| format!("{}ms", d.as_millis()))
                    .unwrap_or_else(|| "none".into());
                let disc = h
                    .disconnect_elapsed()
                    .map(|d| format!("{}ms", d.as_millis()))
                    .unwrap_or_else(|| "none".into());
                lines.push(format!(
                    "  hold #{}: outcome={} elapsed={}ms disconnect={disc} b_after_a={b_rel}",
                    h.id,
                    h.outcome.as_str(),
                    h.elapsed_since_receipt().as_millis(),
                ));
            }
        }
        lines.join("\n")
    }

    pub fn shutdown(mut self) {
        self.abort_all();
    }

    fn abort_all(&mut self) {
        for state in self.shared.states.values() {
            let mut s = state.lock().unwrap();
            s.watches.clear();
            if let Some((_, tx)) = s.active_release.take() {
                let _ = tx.send(());
            }
        }
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.abort_all();
    }
}

fn render_kubeconfig(ports: &BTreeMap<&'static str, u16>) -> String {
    let mut yaml =
        String::from("apiVersion: v1\nkind: Config\ncurrent-context: fixture-a\nclusters:\n");
    for kind in ALL_KINDS {
        let name = kind.name();
        let port = ports[name];
        yaml.push_str(&format!(
            "- name: {name}\n  cluster:\n    server: http://127.0.0.1:{port}\n"
        ));
    }
    yaml.push_str(&format!(
        "users:\n- name: fixture-user\n  user:\n    token: {SYNTHETIC_TOKEN}\ncontexts:\n"
    ));
    for kind in ALL_KINDS {
        let name = kind.name();
        let ns = kind.namespace();
        yaml.push_str(&format!(
            "- name: {name}\n  context:\n    cluster: {name}\n    user: fixture-user\n    namespace: {ns}\n"
        ));
    }
    yaml
}

fn full_json(code: StatusCode, body: &Value) -> Response<RespBody> {
    let bytes = Bytes::from(serde_json::to_vec(body).expect("serialize JSON"));
    let body = Full::new(bytes)
        .map_err(|never: Infallible| match never {})
        .boxed();
    Response::builder()
        .status(code)
        .header("content-type", "application/json")
        .body(body)
        .expect("build response")
}

fn status_response(code: StatusCode, reason: &str, message: &str) -> Response<RespBody> {
    full_json(
        code,
        &json!({
            "kind": "Status",
            "apiVersion": "v1",
            "metadata": {},
            "status": "Failure",
            "message": message,
            "reason": reason,
            "code": code.as_u16(),
        }),
    )
}

fn resource_entry(name: &str, kind: &str, short: &[&str], namespaced: bool) -> Value {
    json!({
        "name": name,
        "singularName": kind.to_lowercase(),
        "namespaced": namespaced,
        "kind": kind,
        "verbs": ["get", "list", "watch"],
        "shortNames": short,
    })
}

fn pod(namespace: &str, name: &str, uid: &str) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {
            "name": name,
            "namespace": namespace,
            "uid": uid,
            "resourceVersion": "1",
        },
        "spec": {"containers": []},
    })
}

fn configmap(namespace: &str, name: &str, uid: &str, rv: u64) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "ConfigMap",
        "metadata": {
            "name": name,
            "namespace": namespace,
            "uid": uid,
            "resourceVersion": rv.to_string(),
        },
        "data": {},
    })
}

fn node(name: &str, uid: &str) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Node",
        "metadata": {
            "name": name,
            "uid": uid,
            "resourceVersion": "1",
        },
    })
}

fn slowwidget(namespace: &str, name: &str, uid: &str) -> Value {
    json!({
        "apiVersion": "slow.example/v1alpha1",
        "kind": "SlowWidget",
        "metadata": {
            "name": name,
            "namespace": namespace,
            "uid": uid,
            "resourceVersion": "1",
        },
    })
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then_some(v)
    })
}

fn is_watch_query(query: &str) -> bool {
    matches!(query_param(query, "watch"), Some("true" | "1"))
}

struct WatchStream {
    rx: mpsc::UnboundedReceiver<Result<Frame<Bytes>, io::Error>>,
    state: Arc<Mutex<CtxState>>,
    watch_id: u64,
}

impl Stream for WatchStream {
    type Item = Result<Frame<Bytes>, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

impl Drop for WatchStream {
    fn drop(&mut self) {
        let mut s = self.state.lock().unwrap();
        s.watches.retain(|w| w.id != self.watch_id);
        s.notify.notify_waiters();
    }
}

fn start_watch(
    state: Arc<Mutex<CtxState>>,
    resource: &'static str,
    initial_events: Vec<Bytes>,
) -> Response<RespBody> {
    let (tx, rx) = mpsc::unbounded_channel();
    for bytes in initial_events {
        let _ = tx.send(Ok(Frame::data(bytes)));
    }
    let watch_id = {
        let mut s = state.lock().unwrap();
        let id = s.next_watch_id;
        s.next_watch_id += 1;
        s.watches.push(WatchSender { id, resource, tx });
        s.notify.notify_waiters();
        id
    };
    let stream = WatchStream {
        rx,
        state,
        watch_id,
    };
    let body = StreamBody::new(stream).boxed();
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .body(body)
        .expect("build watch response")
}

struct HoldGuard {
    state: Arc<Mutex<CtxState>>,
    id: u64,
    received_at: Instant,
}

impl Drop for HoldGuard {
    fn drop(&mut self) {
        let mut s = self.state.lock().unwrap();
        if let Some(record) = s.last_hold.as_mut()
            && record.id == self.id
            && record.outcome == HoldOutcome::Active
        {
            let now = Instant::now();
            let elapsed = now.duration_since(self.received_at);
            record.disconnected_at = Some(now);
            record.finished_at = Some(now);
            record.outcome = if elapsed <= CANCEL_CUTOFF {
                HoldOutcome::Cancelled
            } else {
                HoldOutcome::LateDisconnect
            };
            s.active_release = None;
            s.notify.notify_waiters();
        }
    }
}

async fn handle_request(
    kind: ContextKind,
    shared: Arc<Shared>,
    req: Request<Incoming>,
) -> Result<Response<RespBody>, Infallible> {
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let state = shared.state(kind.name());
    if kind == ContextKind::Topo {
        let method = req.method().to_string();
        let accept = req
            .headers()
            .get(http::header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        return Ok(handle_topology(state, method, path, query, accept).await);
    }

    // Auth gate for `fixture-unauthorized` until `auth-ok`.
    {
        let mut s = state.lock().unwrap();
        if !s.auth_ok {
            s.record_route(&path);
            return Ok(status_response(
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
                "SYNTHETIC-UNAUTHORIZED-DO-NOT-LEAK",
            ));
        }
    }

    // Track B's first `GET /api` relative to A's held `GET /api`.
    if kind == ContextKind::B && path == "/api" {
        let a_state = shared.state(CTX_A);
        let mut a = a_state.lock().unwrap();
        if let Some(record) = a.last_hold.as_mut()
            && record.b_first_api_after.is_none()
        {
            record.b_first_api_after = Some(Instant::now().duration_since(record.received_at));
            a.notify.notify_waiters();
        }
    }

    // Hold gate on A's next `GET /api`.
    if kind == ContextKind::A && path == "/api" {
        let maybe_hold = {
            let mut s = state.lock().unwrap();
            s.record_route(&path);
            s.pending_hold_id.take().map(|id| {
                let received_at = Instant::now();
                let (tx, rx) = oneshot::channel();
                s.active_release = Some((id, tx));
                s.last_hold = Some(HoldRecord {
                    id,
                    received_at,
                    disconnected_at: None,
                    finished_at: None,
                    outcome: HoldOutcome::Active,
                    b_first_api_after: None,
                });
                s.notify.notify_waiters();
                (id, received_at, rx)
            })
        };

        if let Some((id, received_at, rx)) = maybe_hold {
            let _guard = HoldGuard {
                state: state.clone(),
                id,
                received_at,
            };
            let deadline = tokio::time::Instant::from_std(received_at + FIXTURE_HOLD_DEADLINE);
            return Ok(tokio::select! {
                _ = rx => {
                    let mut s = state.lock().unwrap();
                    if let Some(record) = s.last_hold.as_mut()
                        && record.id == id
                        && record.outcome == HoldOutcome::Active
                    {
                        record.outcome = HoldOutcome::Released;
                        record.finished_at = Some(Instant::now());
                        s.active_release = None;
                        s.notify.notify_waiters();
                    }
                    full_json(StatusCode::OK, &api_versions_body())
                }
                _ = tokio::time::sleep_until(deadline) => {
                    let mut s = state.lock().unwrap();
                    if let Some(record) = s.last_hold.as_mut()
                        && record.id == id
                        && record.outcome == HoldOutcome::Active
                    {
                        record.outcome = HoldOutcome::TimedOut;
                        record.finished_at = Some(Instant::now());
                        s.active_release = None;
                        s.notify.notify_waiters();
                    }
                    status_response(StatusCode::GATEWAY_TIMEOUT, "Timeout", "fixture hold expired")
                }
            });
        }
        return Ok(full_json(StatusCode::OK, &api_versions_body()));
    }

    let watch = is_watch_query(&query);
    let client_rv: u64 = query_param(&query, "resourceVersion")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);

    match (kind, path.as_str()) {
        // Core & group discovery.
        (_, "/api") => {
            state.lock().unwrap().record_route(&path);
            Ok(full_json(StatusCode::OK, &api_versions_body()))
        }
        (_, "/api/v1") => {
            state.lock().unwrap().record_route(&path);
            Ok(full_json(
                StatusCode::OK,
                &json!({
                    "kind": "APIResourceList",
                    "groupVersion": "v1",
                    "resources": [
                        resource_entry("pods", "Pod", &["po"], true),
                        resource_entry("configmaps", "ConfigMap", &["cm"], true),
                        resource_entry("nodes", "Node", &["no"], false),
                    ],
                }),
            ))
        }
        (ContextKind::A, "/apis") => {
            state.lock().unwrap().record_route(&path);
            Ok(full_json(
                StatusCode::OK,
                &json!({
                    "kind": "APIGroupList",
                    "apiVersion": "v1",
                    "groups": [{
                        "name": "slow.example",
                        "versions": [{"groupVersion": "slow.example/v1alpha1", "version": "v1alpha1"}],
                        "preferredVersion": {"groupVersion": "slow.example/v1alpha1", "version": "v1alpha1"},
                    }],
                }),
            ))
        }
        (_, "/apis") => {
            state.lock().unwrap().record_route(&path);
            Ok(full_json(
                StatusCode::OK,
                &json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": []}),
            ))
        }
        (ContextKind::A, "/apis/slow.example/v1alpha1") => {
            state.lock().unwrap().record_route(&path);
            Ok(full_json(
                StatusCode::OK,
                &json!({
                    "kind": "APIResourceList",
                    "apiVersion": "v1",
                    "groupVersion": "slow.example/v1alpha1",
                    "resources": [
                        resource_entry("slowwidgets", "SlowWidget", &["sw"], true),
                    ],
                }),
            ))
        }

        // Pods (namespaced).
        (ContextKind::A, "/api/v1/namespaces/payments/pods") => Ok(serve_collection(
            state,
            &path,
            "pods",
            watch,
            "PodList",
            vec![pod("payments", "checkout", "uid-a-pod-checkout")],
        )),
        (ContextKind::B, "/api/v1/namespaces/orders/pods") => Ok(serve_collection(
            state,
            &path,
            "pods",
            watch,
            "PodList",
            vec![pod("orders", "orders-api", "uid-b-pod-orders-api")],
        )),
        (ContextKind::Unauthorized, "/api/v1/namespaces/default/pods") => Ok(serve_collection(
            state,
            &path,
            "pods",
            watch,
            "PodList",
            vec![pod("default", "auth-probe", "uid-u-pod-auth-probe")],
        )),
        (ContextKind::Forbidden, "/api/v1/namespaces/default/pods") => {
            state.lock().unwrap().record_route(&path);
            Ok(status_response(
                StatusCode::FORBIDDEN,
                "Forbidden",
                "SYNTHETIC-FORBIDDEN-DO-NOT-LEAK",
            ))
        }

        // ConfigMaps (namespaced).
        (ContextKind::A, "/api/v1/namespaces/payments/configmaps") => {
            Ok(serve_configmaps_a(state, &path, watch, client_rv))
        }
        (ContextKind::B, "/api/v1/namespaces/orders/configmaps")
        | (ContextKind::Unauthorized, "/api/v1/namespaces/default/configmaps")
        | (ContextKind::Forbidden, "/api/v1/namespaces/default/configmaps") => Ok(
            serve_collection(state, &path, "configmaps", watch, "ConfigMapList", vec![]),
        ),

        // Nodes (cluster-scoped: no `/namespaces/` segment).
        (_, "/api/v1/nodes") => {
            let items = match kind {
                ContextKind::A => vec![node("node-a-1", "uid-a-node-1")],
                ContextKind::B => vec![node("node-b-1", "uid-b-node-1")],
                ContextKind::Unauthorized | ContextKind::Forbidden | ContextKind::Topo => vec![],
            };
            Ok(serve_collection(
                state, &path, "nodes", watch, "NodeList", items,
            ))
        }

        // The Pods of every node, as a table.
        (_, "/api/v1/pods") if !watch => {
            state.lock().unwrap().record_route(&path);
            let table = json!({
                "apiVersion": "meta.k8s.io/v1", "kind": "Table", "metadata": {},
                "columnDefinitions": [{"name": "Name"}, {"name": "Node"}],
                "rows": [{"cells": ["checkout", "node-a-1"]}],
            });
            Ok(full_json(StatusCode::OK, &table))
        }

        // A-only custom resource.
        (ContextKind::A, "/apis/slow.example/v1alpha1/namespaces/payments/slowwidgets") => {
            Ok(serve_collection(
                state,
                &path,
                "slowwidgets",
                watch,
                "SlowWidgetList",
                vec![slowwidget("payments", "slow-widget-1", "uid-a-sw-1")],
            ))
        }

        // Anything else is unexpected and recorded for test assertions.
        _ => {
            state.lock().unwrap().record_unexpected(&path);
            Ok(status_response(
                StatusCode::NOT_FOUND,
                "NotFound",
                "unexpected fixture route",
            ))
        }
    }
}

fn api_versions_body() -> Value {
    json!({
        "kind": "APIVersions",
        "versions": ["v1"],
        "serverAddressByClientCIDRs": [],
    })
}

fn serve_collection(
    state: Arc<Mutex<CtxState>>,
    path: &str,
    resource: &'static str,
    watch: bool,
    list_kind: &str,
    items: Vec<Value>,
) -> Response<RespBody> {
    let rv = {
        let mut s = state.lock().unwrap();
        s.record_route(path);
        if s.offline {
            s.status_503_count += 1;
            s.notify.notify_waiters();
            return status_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "ServiceUnavailable",
                "fixture offline",
            );
        }
        s.rv
    };
    if watch {
        return start_watch(state, resource, Vec::new());
    }
    full_json(
        StatusCode::OK,
        &json!({
            "apiVersion": if list_kind == "SlowWidgetList" { "slow.example/v1alpha1" } else { "v1" },
            "kind": list_kind,
            "metadata": {"resourceVersion": rv.to_string()},
            "items": items,
        }),
    )
}

fn serve_configmaps_a(
    state: Arc<Mutex<CtxState>>,
    path: &str,
    watch: bool,
    client_rv: u64,
) -> Response<RespBody> {
    if watch {
        let (tx, rx) = mpsc::unbounded_channel();
        let watch_id = {
            let mut s = state.lock().unwrap();
            s.record_route(path);
            if s.offline {
                s.status_503_count += 1;
                s.notify.notify_waiters();
                return status_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ServiceUnavailable",
                    "fixture offline",
                );
            }
            // Replay events missed since the client's resourceVersion (or send
            // current objects as ADDED when no resourceVersion was supplied).
            if client_rv == 0 {
                for cm in &s.configmaps {
                    let ev = WatchEvent {
                        rv: s.rv,
                        kind: "ADDED",
                        object: cm.clone(),
                    };
                    let _ = tx.send(Ok(Frame::data(ev.to_ndjson_bytes())));
                }
            } else {
                for ev in &s.cm_events {
                    if ev.rv > client_rv {
                        let _ = tx.send(Ok(Frame::data(ev.to_ndjson_bytes())));
                    }
                }
            }
            let id = s.next_watch_id;
            s.next_watch_id += 1;
            s.watches.push(WatchSender {
                id,
                resource: "configmaps",
                tx,
            });
            s.notify.notify_waiters();
            id
        };
        let stream = WatchStream {
            rx,
            state,
            watch_id,
        };
        return Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(StreamBody::new(stream).boxed())
            .expect("build watch response");
    }

    let (rv, items) = {
        let mut s = state.lock().unwrap();
        s.record_route(path);
        if s.offline {
            s.status_503_count += 1;
            s.notify.notify_waiters();
            return status_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "ServiceUnavailable",
                "fixture offline",
            );
        }
        (s.rv, s.configmaps.clone())
    };
    full_json(
        StatusCode::OK,
        &json!({
            "apiVersion": "v1",
            "kind": "ConfigMapList",
            "metadata": {"resourceVersion": rv.to_string()},
            "items": items,
        }),
    )
}

// ---- fixture-topology ------------------------------------------------------

/// Most trace lines kept; the oldest go first, so a fixture left running for
/// hours (the `mock_api` runner) does not grow without bound.
pub const TRACE_LIMIT: usize = 10_000;

/// Appends a line, forgetting the oldest ones past `TRACE_LIMIT`.
pub fn push_trace(trace: &mut Vec<String>, line: String) {
    if trace.len() >= TRACE_LIMIT {
        trace.drain(..TRACE_LIMIT / 2);
    }
    trace.push(line);
}

const TOPO_NS: &str = "payments";
const TOPO_POD: &str = "checkout-7d9f-abcde";

fn topo_object(
    api_version: &str,
    kind: &str,
    name: &str,
    uid: &str,
    owner: Option<(&str, &str, &str)>,
    extra: Value,
) -> Value {
    let owners: Vec<Value> = owner
        .map(|(api_version, kind, uid)| {
            json!({"apiVersion": api_version, "kind": kind, "name": "owner", "uid": uid})
        })
        .into_iter()
        .collect();
    let mut object = json!({
        "apiVersion": api_version,
        "kind": kind,
        "metadata": {
            "name": name,
            "namespace": TOPO_NS,
            "uid": uid,
            "resourceVersion": "1",
            "labels": {"app": "checkout"},
            "ownerReferences": owners,
        },
    });
    if let (Some(target), Some(extra)) = (object.as_object_mut(), extra.as_object()) {
        target.extend(extra.clone());
    }
    object
}

/// What the cluster holds of one kind. Specs carry only synthetic values.
fn topo_items(topo: &Topo, group: &str, resource: &str) -> Vec<Value> {
    match (group, resource) {
        ("apps", "deployments") => vec![topo_object(
            "apps/v1",
            "Deployment",
            "checkout",
            "uid-t-deploy-checkout",
            None,
            json!({"spec": {"selector": {"matchLabels": {"app": "checkout"}}}}),
        )],
        ("apps", "replicasets") => vec![topo_object(
            "apps/v1",
            "ReplicaSet",
            "checkout-7d9f",
            "uid-t-rs-checkout-7d9f",
            Some(("apps/v1", "Deployment", "uid-t-deploy-checkout")),
            json!({"spec": {"selector": {"matchLabels": {"app": "checkout"}}}}),
        )],
        ("", "pods") => vec![topo_object(
            "v1",
            "Pod",
            TOPO_POD,
            &topo.pod_uid,
            Some(("apps/v1", "ReplicaSet", "uid-t-rs-checkout-7d9f")),
            json!({"spec": {
                "nodeName": "node-1",
                "volumes": [{"name": "config", "configMap": {"name": "checkout-config"}}],
                "containers": [{
                    "name": "app",
                    "volumeMounts": [{"name": "config", "mountPath": "/etc/checkout"}],
                }],
            },
            "status": {"containerStatuses": [{
                "name": "app", "restartCount": 1, "image": "i", "imageID": "",
                "ready": true, "state": {},
            }]}}),
        )],
        ("", "configmaps") => vec![topo_object(
            "v1",
            "ConfigMap",
            "checkout-config",
            "uid-t-cm-checkout-config",
            None,
            json!({"data": {}}),
        )],
        ("", "services") => vec![topo_object(
            "v1",
            "Service",
            "checkout",
            "uid-t-svc-checkout",
            None,
            json!({"spec": {"selector": {"app": "checkout"}}}),
        )],
        ("discovery.k8s.io", "endpointslices") => {
            let mut slice = topo_object(
                "discovery.k8s.io/v1",
                "EndpointSlice",
                "checkout-7d9f",
                "uid-t-es-checkout-7d9f",
                None,
                json!({
                    "addressType": "IPv4",
                    "endpoints": [{
                        "addresses": ["10.1.2.11"],
                        "conditions": {"ready": true},
                        "targetRef": {
                            "kind": "Pod",
                            "namespace": TOPO_NS,
                            "name": TOPO_POD,
                            "uid": topo.pod_uid,
                        },
                    }],
                }),
            );
            slice["metadata"]["labels"]["kubernetes.io/service-name"] = json!("checkout");
            vec![slice]
        }
        // Every Event of the namespace, whatever the field selector asks for.
        ("", "events") => [
            (TOPO_POD, topo.pod_uid.as_str()),
            (TOPO_POD, "uid-of-an-earlier-pod"),
        ]
        .map(|(name, uid)| {
            topo_object(
                "v1",
                "Event",
                &format!("{name}.{uid}"),
                &format!("uid-t-event-{uid}"),
                None,
                json!({
                    "involvedObject": {"kind": "Pod", "name": name, "uid": uid},
                    "type": "Warning", "reason": "BackOff", "message": "synthetic",
                    "lastTimestamp": "2026-12-31T12:00:00Z", "count": 3,
                }),
            )
        })
        .into(),
        _ => vec![],
    }
}

fn topo_static(resource: &str) -> Option<(&'static str, &'static str)> {
    Some(match resource {
        "deployments" => ("deployments", "DeploymentList"),
        "replicasets" => ("replicasets", "ReplicaSetList"),
        "pods" => ("pods", "PodList"),
        "configmaps" => ("configmaps", "ConfigMapList"),
        "services" => ("services", "ServiceList"),
        "endpointslices" => ("endpointslices", "EndpointSliceList"),
        "events" => ("events", "EventList"),
        _ => return None,
    })
}

fn partial(object: &Value) -> Value {
    json!({
        "apiVersion": "meta.k8s.io/v1",
        "kind": "PartialObjectMetadata",
        "metadata": object["metadata"],
    })
}

/// Answers the `fixture-topology` context: discovery, lists, watches and
/// single-object reads of the checkout workload. Anything that is not a `GET`
/// is traced and refused, so a test can prove nothing was written.
async fn handle_topology(
    state: Arc<Mutex<CtxState>>,
    method: String,
    path: String,
    query: String,
    accept: String,
) -> Response<RespBody> {
    let watch = is_watch_query(&query);
    let metadata_only = accept.contains("PartialObjectMetadata");

    let (group, rest) = match path
        .strip_prefix("/api/v1/namespaces/payments/")
        .map(|rest| ("", rest))
        .or_else(|| {
            path.strip_prefix("/apis/apps/v1/namespaces/payments/")
                .map(|rest| ("apps", rest))
        })
        .or_else(|| {
            path.strip_prefix("/apis/discovery.k8s.io/v1/namespaces/payments/")
                .map(|rest| ("discovery.k8s.io", rest))
        }) {
        Some((group, rest)) => (Some(group), rest),
        None => (None, ""),
    };
    let (resource, name) = match rest.split_once('/') {
        Some((resource, name)) => (resource, Some(name)),
        None => (rest, None),
    };
    let verb = match (method.as_str(), name, watch) {
        ("GET", _, true) => "WATCH",
        ("GET", None, false) if group.is_some() => "LIST",
        (other, _, _) => other,
    };
    {
        let mut s = state.lock().unwrap();
        let tag = if metadata_only { " [metadata]" } else { "" };
        push_trace(&mut s.topo.trace, format!("{verb} {path}{tag}"));
        s.notify.notify_waiters();
    }
    if method != "GET" {
        state.lock().unwrap().record_unexpected(&path);
        return status_response(
            StatusCode::METHOD_NOT_ALLOWED,
            "MethodNotAllowed",
            "fixture is read-only",
        );
    }

    // Discovery.
    let discovery = match path.as_str() {
        "/api" => Some(api_versions_body()),
        "/api/v1" => Some(json!({
            "kind": "APIResourceList",
            "groupVersion": "v1",
            "resources": [
                resource_entry("pods", "Pod", &["po"], true),
                resource_entry("configmaps", "ConfigMap", &["cm"], true),
                resource_entry("services", "Service", &["svc"], true),
            ],
        })),
        "/apis" => Some(json!({
            "kind": "APIGroupList",
            "apiVersion": "v1",
            "groups": [
                {
                    "name": "apps",
                    "versions": [{"groupVersion": "apps/v1", "version": "v1"}],
                    "preferredVersion": {"groupVersion": "apps/v1", "version": "v1"},
                },
                {
                    "name": "discovery.k8s.io",
                    "versions": [{"groupVersion": "discovery.k8s.io/v1", "version": "v1"}],
                    "preferredVersion": {
                        "groupVersion": "discovery.k8s.io/v1",
                        "version": "v1",
                    },
                },
            ],
        })),
        "/apis/apps/v1" => Some(json!({
            "kind": "APIResourceList",
            "apiVersion": "v1",
            "groupVersion": "apps/v1",
            "resources": [
                resource_entry("deployments", "Deployment", &["deploy"], true),
                resource_entry("replicasets", "ReplicaSet", &["rs"], true),
            ],
        })),
        "/apis/discovery.k8s.io/v1" => Some(json!({
            "kind": "APIResourceList",
            "apiVersion": "v1",
            "groupVersion": "discovery.k8s.io/v1",
            "resources": [
                resource_entry("endpointslices", "EndpointSlice", &["eps"], true),
            ],
        })),
        _ => None,
    };
    if let Some(body) = discovery {
        state.lock().unwrap().record_route(&path);
        return full_json(StatusCode::OK, &body);
    }

    if resource == "pods" && name.and_then(|name| name.strip_suffix("/log")) == Some(TOPO_POD) {
        state.lock().unwrap().record_route(&path);
        return pod_log(state, &query);
    }

    let (Some(group), Some((static_name, list_kind))) = (group, topo_static(resource)) else {
        state.lock().unwrap().record_unexpected(&path);
        return status_response(
            StatusCode::NOT_FOUND,
            "NotFound",
            "unexpected fixture route",
        );
    };
    let denied = state.lock().unwrap().topo.services_denied;
    if resource == "services" && denied {
        state.lock().unwrap().record_route(&path);
        return status_response(
            StatusCode::FORBIDDEN,
            "Forbidden",
            "SYNTHETIC-FORBIDDEN-DO-NOT-LEAK",
        );
    }

    if watch {
        return serve_collection(state, &path, static_name, true, list_kind, vec![]);
    }

    let items = {
        let mut s = state.lock().unwrap();
        s.record_route(&path);
        topo_items(&s.topo, group, resource)
    };
    let shape = |object: &Value| {
        if metadata_only {
            partial(object)
        } else {
            object.clone()
        }
    };
    let Some(name) = name else {
        let kind = if metadata_only {
            "PartialObjectMetadataList"
        } else {
            list_kind
        };
        let api_version = if metadata_only {
            "meta.k8s.io/v1".to_string()
        } else if group.is_empty() {
            "v1".to_string()
        } else {
            format!("{group}/v1")
        };
        return full_json(
            StatusCode::OK,
            &json!({
                "apiVersion": api_version,
                "kind": kind,
                "metadata": {"resourceVersion": "1"},
                "items": items.iter().map(shape).collect::<Vec<_>>(),
            }),
        );
    };

    if resource == "pods" && name == TOPO_POD {
        hold_if_armed(&state).await;
    }
    match items.iter().find(|o| o["metadata"]["name"] == name) {
        Some(object) => full_json(StatusCode::OK, &shape(object)),
        None => status_response(
            StatusCode::NOT_FOUND,
            "NotFound",
            "SYNTHETIC-NOTFOUND-DO-NOT-LEAK",
        ),
    }
}

/// Counts a followed log stream while its client is there.
struct OpenLog(Arc<Mutex<CtxState>>);

impl Drop for OpenLog {
    fn drop(&mut self) {
        let mut s = self.0.lock().unwrap();
        s.topo.open_logs -= 1;
        s.notify.notify_waiters();
    }
}

/// The checkout Pod's synthetic log. The previous run ends in the crash; a
/// followed one gains a line every second.
fn pod_log(state: Arc<Mutex<CtxState>>, query: &str) -> Response<RespBody> {
    let asks = |flag: &str| query.split('&').any(|pair| pair == flag);
    let lines: &[&str] = if asks("previous=true") {
        &[
            "INFO  checkout starting (synthetic log)",
            "panic: missing DATABASE_URL",
        ]
    } else {
        &[
            "INFO  checkout starting (synthetic log)",
            "\u{1b}[33mWARN\u{1b}[0m  cache is cold",
        ]
    };
    let text = lines
        .iter()
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    let (tx, mut rx) = mpsc::unbounded_channel::<Result<Frame<Bytes>, io::Error>>();
    let _ = tx.send(Ok(Frame::data(Bytes::from(text))));
    let mut open = None;
    if asks("follow=true") {
        state.lock().unwrap().topo.open_logs += 1;
        open = Some(OpenLog(state));
        tokio::spawn(async move {
            for tick in 1.. {
                tokio::select! {
                    () = tx.closed() => break,
                    () = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                let line = Bytes::from(format!("INFO  tick {tick}\n"));
                if tx.send(Ok(Frame::data(line))).is_err() {
                    break;
                }
            }
        });
    }
    // The body owns the guard, so hyper dropping it closes the count.
    let stream = futures::stream::poll_fn(move |cx| {
        let _open = &open;
        rx.poll_recv(cx)
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/plain")
        .body(StreamBody::new(stream).boxed())
        .expect("build log response")
}

/// Counts a held read as cancelled when its client leaves before the release.
struct TopoHoldGuard {
    state: Arc<Mutex<CtxState>>,
    released: bool,
}

impl Drop for TopoHoldGuard {
    fn drop(&mut self) {
        let mut s = self.state.lock().unwrap();
        s.topo.held -= 1;
        if !self.released {
            s.topo.cancelled += 1;
        }
        s.notify.notify_waiters();
    }
}

async fn hold_if_armed(state: &Arc<Mutex<CtxState>>) {
    let rx = {
        let mut s = state.lock().unwrap();
        if !std::mem::take(&mut s.topo.hold_armed) {
            return;
        }
        let (tx, rx) = oneshot::channel();
        s.topo.hold_release = Some(tx);
        s.topo.held += 1;
        s.notify.notify_waiters();
        rx
    };
    let mut guard = TopoHoldGuard {
        state: state.clone(),
        released: false,
    };
    tokio::select! {
        released = rx => guard.released = released.is_ok(),
        _ = tokio::time::sleep(FIXTURE_HOLD_DEADLINE) => guard.released = true,
    }
}
