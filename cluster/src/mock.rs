//! A scripted cluster for the offline demo and for tests. It never opens a
//! socket, and its failures happen only when a test or the demo asks for them.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::channel::{mpsc, oneshot};
use futures::future::{self, BoxFuture};
use futures::stream::{self, BoxStream};
use futures::{FutureExt, StreamExt};
use k8s_openapi::jiff::Timestamp;
use k8s_openapi::serde_json::{Value, json};
use kybernetra::catalog::Resource;
use kybernetra::cluster::{Access, ClusterId, EndpointId, Identity, Restriction, Revision};
use kybernetra::columns::{Column, Extra};
use kybernetra::events::{Events, ObjectEvent};
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput, ExecRequest};
use kybernetra::health::{Health, Level, PodLife, PodReport, age, summarize};
use kybernetra::logs::{Container, LogEnd, LogEvent, LogRequest};
use kybernetra::manifest::{ApplyError, DraftError, Manifest, Review, Reviewed};
use kybernetra::session::{Failure, Row, Skipped, WatchUpdate};
use std::collections::BTreeMap;

use crate::policy::Policy;
use crate::settings::Store;

use kybernetra::pod::{Condition, ContainerState, Ended, Now, PodState, Quoted, Resources};
use kybernetra::topology::{
    ClaimFacts, ClaimRef, ContainerKind, Endpoint, EndpointTarget, Facts, Input, IssueKind, Kind,
    Mount, ObjectRef, Owner, PodFacts, PodHealth, Relation, Snapshot, TopologyError, Unread,
    is_claim,
};

use crate::manifest::{check, notes, render, whole};
use crate::{Backend, Connector, ContextEntry, ContextId, Discovery, Source, Timed, unread_of};

mod shell;

/// `(group, plural)`.
type Key = (String, String);

/// `(pod name, container name)`.
type LogKey = (String, String);

struct Watcher {
    key: Key,
    /// Only rows of this namespace reach the watch; `None` sees every row.
    namespace: Option<String>,
    // shortcut: unbounded; mock rows are tiny and test-driven.
    tx: mpsc::UnboundedSender<Timed>,
}

#[derive(Default)]
struct State {
    /// See [`MockCluster::set_clock`].
    clock: Option<i64>,
    catalog: Vec<Resource>,
    rows: HashMap<Key, Vec<Row>>,
    forbidden: HashSet<Key>,
    /// Kinds that may be listed in one namespace, but not in all.
    forbidden_in_all: HashSet<Key>,
    /// Kinds that may not be listed in this one namespace.
    forbidden_in: HashSet<(Key, String)>,
    /// Kinds whose next watch, of any namespace or of the one named, starts
    /// disconnected, with the reason, or silent.
    offline: HashMap<(Key, Option<String>), Option<String>>,
    /// The namespace the next connections report, as an edited kubeconfig would.
    namespace: Option<String>,
    /// What connections report for [`Backend::identity`]. Unset is `Unclear`.
    identity: Option<Identity>,
    watchers: Vec<Watcher>,
    reject_auth: usize,
    hold: Option<oneshot::Receiver<()>>,
    topology_hold: Option<oneshot::Receiver<()>>,
    facts: HashMap<Kind, Vec<Facts>>,
    /// Endpoints by `(namespace, Service name)`, when a test replaces what
    /// the Pod facts would derive.
    endpoints: HashMap<(String, String), Vec<Endpoint>>,
    endpoint_slice_reads: usize,
    /// Objects of kinds outside the five topology kinds, for tests of owners
    /// such as a Job, a StatefulSet or a Secret.
    others: Vec<Facts>,
    /// By the UID of the object they are about.
    events: HashMap<String, Vec<ObjectEvent>>,
    reads: Vec<Kind>,
    skipped: Skipped,
    /// A Pod without an entry has one container, `app`.
    containers: HashMap<String, Vec<Container>>,
    containers_failure: Option<LogEnd>,
    containers_hold: Option<oneshot::Receiver<()>>,
    /// Objects as the API would return them, by kind, namespace and name. A row
    /// without one has a bare one.
    manifests: HashMap<(Key, String, String), Value>,
    manifest_failure: Option<TopologyError>,
    manifest_hold: Option<oneshot::Receiver<()>>,
    manifest_reads: usize,
    dry_runs: usize,
    dry_run_answer: Option<Result<Review, DraftError>>,
    applies: usize,
    apply_answer: Option<Result<Manifest, ApplyError>>,
    logs: HashMap<LogKey, Vec<String>>,
    previous_logs: HashMap<LogKey, Vec<String>>,
    log_streams: Vec<(LogKey, mpsc::UnboundedSender<LogEvent>)>,
    log_requests: Vec<LogRequest>,
    execs: Vec<Exec>,
    record_exec_input: bool,
    exec_hold: Option<oneshot::Receiver<()>>,
    access_hold: Option<oneshot::Receiver<()>>,
    save_hold: Option<oneshot::Receiver<()>>,
    watches: Vec<(String, Option<String>)>,
    delay: Option<Duration>,
    connects: usize,
}

/// One shell opened so far.
struct Exec {
    request: ExecRequest,
    script: mpsc::UnboundedSender<ExecEvent>,
    received: Option<Arc<Mutex<Vec<ExecInput>>>>,
}

/// Counts a pending request for as long as it lives.
struct Pending(Arc<AtomicUsize>);

impl Pending {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count.clone())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Holds the next `discover` until released. Dropping it also releases, so
/// keep it in a named binding (`let gate = ..`, not `let _ = ..`).
#[must_use = "dropping a gate releases it at once"]
pub struct Gate {
    tx: oneshot::Sender<()>,
}

impl Gate {
    pub fn release(self) {
        let _ = self.tx.send(());
    }
}

#[derive(Clone)]
pub struct MockCluster {
    state: Arc<Mutex<State>>,
    pending: Arc<AtomicUsize>,
    /// Set on a connection made by `connect`; `None` is a bare cluster.
    policy: Option<Policy>,
}

impl State {
    /// Rows that arrive now.
    fn list(&self, rows: Vec<Row>) -> Timed {
        Timed {
            update: WatchUpdate::Snapshot(rows),
            at: Some(self.clock.unwrap_or_else(|| Timestamp::now().as_second())),
        }
    }
}

fn key(group: &str, plural: &str) -> Key {
    (group.into(), plural.into())
}

impl MockCluster {
    pub fn new(catalog: Vec<Resource>) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                catalog,
                ..State::default()
            })),
            pending: Arc::default(),
            policy: None,
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("mock state")
    }

    /// What is listed or set from now on arrives at `at`, in Unix seconds, and no
    /// longer by this machine's clock.
    pub fn set_clock(&self, at: i64) {
        self.state().clock = Some(at);
    }

    /// Replaces the rows of a kind and pushes them to its open watches.
    pub fn set_rows(&self, group: &str, plural: &str, rows: Vec<Row>) {
        let key = key(group, plural);
        let mut state = self.state();
        let mut watchers = std::mem::take(&mut state.watchers);
        watchers.retain(|w| {
            let list = || state.list(in_namespace(&rows, w.namespace.as_deref()));
            w.key != key || w.tx.unbounded_send(list()).is_ok()
        });
        state.watchers = watchers;
        state.rows.insert(key, rows);
    }

    /// New watches of this kind report `Forbidden` and end; topology reads of
    /// it are denied too.
    pub fn forbid(&self, group: &str, plural: &str) {
        self.state().forbidden.insert(key(group, plural));
    }

    /// New watches of this kind in all namespaces report `Forbidden` and end.
    pub fn forbid_in_all_namespaces(&self, group: &str, plural: &str) {
        self.state().forbidden_in_all.insert(key(group, plural));
    }

    /// New watches of this kind in `namespace` report `Forbidden` and end.
    pub fn forbid_in(&self, group: &str, plural: &str, namespace: &str) {
        let at = (key(group, plural), namespace.into());
        self.state().forbidden_in.insert(at);
    }

    /// Like [`forbid`](Self::forbid), and open watches of this kind fail now.
    pub fn revoke(&self, group: &str, plural: &str) {
        self.forbid(group, plural);
        let key = key(group, plural);
        let failed: Timed =
            WatchUpdate::Failed(Failure::Forbidden(format!("cannot read {plural}"))).into();
        self.state()
            .watchers
            .retain(|w| w.key != key || w.tx.unbounded_send(failed.clone()).is_ok());
    }

    /// Open watches of this kind report a dropped connection and stay open.
    pub fn disconnect(&self, group: &str, plural: &str, reason: &str) {
        let key = key(group, plural);
        let failed: Timed = WatchUpdate::Failed(Failure::Disconnected(reason.into())).into();
        self.state()
            .watchers
            .retain(|w| w.key != key || w.tx.unbounded_send(failed.clone()).is_ok());
    }

    /// Like [`disconnect`](Self::disconnect), for the watches of one namespace.
    pub fn disconnect_in(&self, group: &str, plural: &str, namespace: &str, reason: &str) {
        let key = key(group, plural);
        let failed: Timed = WatchUpdate::Failed(Failure::Disconnected(reason.into())).into();
        self.state().watchers.retain(|w| {
            w.key != key
                || w.namespace.as_deref() != Some(namespace)
                || w.tx.unbounded_send(failed.clone()).is_ok()
        });
    }

    /// The next watch of this kind reports a dropped connection before its
    /// first rows; [`set_rows`](Self::set_rows) then delivers them.
    pub fn disconnect_next_watch(&self, group: &str, plural: &str, reason: &str) {
        let at = (key(group, plural), None);
        self.state().offline.insert(at, Some(reason.into()));
    }

    /// [`disconnect_next_watch`](Self::disconnect_next_watch), for the next
    /// watch of one namespace.
    pub fn disconnect_next_watch_in(
        &self,
        group: &str,
        plural: &str,
        namespace: &str,
        reason: &str,
    ) {
        let at = (key(group, plural), Some(namespace.into()));
        self.state().offline.insert(at, Some(reason.into()));
    }

    /// The next watch of this kind says nothing, as a slow cluster does, until
    /// [`set_rows`](Self::set_rows).
    pub fn silence_next_watch(&self, group: &str, plural: &str) {
        let at = (key(group, plural), None);
        self.state().offline.insert(at, None);
    }

    /// [`silence_next_watch`](Self::silence_next_watch), for the next watch of
    /// one namespace.
    pub fn silence_next_watch_in(&self, group: &str, plural: &str, namespace: &str) {
        let at = (key(group, plural), Some(namespace.into()));
        self.state().offline.insert(at, None);
    }

    /// The list is refused on the open watches of one namespace, which end.
    pub fn refuse_in(&self, group: &str, plural: &str, namespace: &str) {
        let key = key(group, plural);
        let failed: Timed =
            WatchUpdate::Failed(Failure::Forbidden(format!("cannot watch {plural}"))).into();
        self.state().watchers.retain(|w| {
            if w.key != key || w.namespace.as_deref() != Some(namespace) {
                return true;
            }
            let _ = w.tx.unbounded_send(failed.clone());
            false // dropping `tx` ends the stream
        });
    }

    /// Open watches of this kind end without a word.
    pub fn end_watches(&self, group: &str, plural: &str) {
        let key = key(group, plural);
        self.state().watchers.retain(|w| w.key != key);
    }

    /// Connections report `namespace` from now on, as a kubeconfig whose
    /// context was moved would.
    pub fn move_namespace(&self, namespace: &str) {
        self.state().namespace = Some(namespace.into());
    }

    /// What [`Backend::identity`] reports from now on. Unset is
    /// `Unclear(UNKNOWN_TEXT)`.
    pub fn set_identity(&self, identity: Identity) {
        self.state().identity = Some(identity);
    }

    /// Open watches of this kind are refused further updates and end.
    pub fn deny_watch(&self, group: &str, plural: &str) {
        let key = key(group, plural);
        let denied: Timed = WatchUpdate::WatchDenied(format!("cannot watch {plural}")).into();
        self.state().watchers.retain(|w| {
            if w.key != key {
                return true;
            }
            let _ = w.tx.unbounded_send(denied.clone());
            false // dropping `tx` ends the stream
        });
    }

    /// Discovery reports these API groups as skipped.
    pub fn skip_groups(&self, skipped: Skipped) {
        self.state().skipped = skipped;
    }

    /// The next `times` connects fail with `Unauthorized`.
    pub fn reject_auth(&self, times: usize) {
        self.state().reject_auth = times;
    }

    /// The next `discover` waits until the gate is released or dropped.
    pub fn hold(&self) -> Gate {
        let (tx, rx) = oneshot::channel();
        self.state().hold = Some(rx);
        Gate { tx }
    }

    /// Replaces the objects topology reads for one kind.
    pub fn set_facts(&self, kind: Kind, facts: Vec<Facts>) {
        self.state().facts.insert(kind, facts);
    }

    /// Replaces the objects of kinds outside the five topology kinds.
    pub fn set_others(&self, others: Vec<Facts>) {
        self.state().others = others;
    }

    /// Replaces the EndpointSlices of one Service in one namespace.
    pub fn set_endpoints(&self, namespace: &str, service: &str, endpoints: Vec<Endpoint>) {
        self.state()
            .endpoints
            .insert((namespace.into(), service.into()), endpoints);
    }

    /// How many EndpointSlice reads topology has issued.
    pub fn endpoint_slice_reads(&self) -> usize {
        self.state().endpoint_slice_reads
    }

    /// Replaces the Events about the object with this UID. `forbid("", "events")`
    /// refuses those of every object.
    pub fn set_events(&self, uid: &str, events: Vec<ObjectEvent>) {
        self.state().events.insert(uid.into(), events);
    }

    /// The next `topology` request waits until the gate is released or dropped.
    pub fn hold_topology(&self) -> Gate {
        let (tx, rx) = oneshot::channel();
        self.state().topology_hold = Some(rx);
        Gate { tx }
    }

    /// How many reads of this kind topology has issued.
    pub fn topology_reads(&self, kind: Kind) -> usize {
        self.state().reads.iter().filter(|k| **k == kind).count()
    }

    /// The next `access` request waits until the gate is released or dropped.
    pub fn hold_access(&self) -> Gate {
        let (tx, rx) = oneshot::channel();
        self.state().access_hold = Some(rx);
        Gate { tx }
    }

    /// The next `save_read_only` waits until the gate is released or dropped.
    pub fn hold_save_read_only(&self) -> Gate {
        let (tx, rx) = oneshot::channel();
        self.state().save_hold = Some(rx);
        Gate { tx }
    }

    /// The kind and namespace of every watch started so far, in order.
    pub fn watches(&self) -> Vec<(String, Option<String>)> {
        self.state().watches.clone()
    }

    /// The next read of a Pod's containers ends in `end`.
    pub fn fail_next_containers(&self, end: LogEnd) {
        self.state().containers_failure = Some(end);
    }

    /// The next read of a Pod's containers answers once the gate is released
    /// or dropped.
    pub fn hold_containers(&self) -> Gate {
        let (tx, rx) = oneshot::channel();
        self.state().containers_hold = Some(rx);
        Gate { tx }
    }

    /// In the namespace its metadata names.
    pub fn set_manifest(&self, group: &str, plural: &str, name: &str, object: Value) {
        let namespace = object["metadata"]["namespace"].as_str().unwrap_or_default();
        let at = (key(group, plural), namespace.into(), name.into());
        self.state().manifests.insert(at, object);
    }

    /// The next read of an object's YAML fails with `error`.
    pub fn fail_next_manifest(&self, error: TopologyError) {
        self.state().manifest_failure = Some(error);
    }

    /// The next read of an object's YAML, dry run or apply answers once the gate
    /// is released or dropped.
    pub fn hold_manifest(&self) -> Gate {
        let (tx, rx) = oneshot::channel();
        self.state().manifest_hold = Some(rx);
        Gate { tx }
    }

    pub fn dry_runs(&self) -> usize {
        self.state().dry_runs
    }

    /// The next dry run ends in `result`.
    pub fn answer_next_dry_run(&self, result: Result<Review, DraftError>) {
        self.state().dry_run_answer = Some(result);
    }

    pub fn applies(&self) -> usize {
        self.state().applies
    }

    /// The next apply stores nothing and ends in `result`.
    pub fn answer_next_apply(&self, result: Result<Manifest, ApplyError>) {
        self.state().apply_answer = Some(result);
    }

    pub fn manifest_reads(&self) -> usize {
        self.state().manifest_reads
    }

    /// `result`, once the gate of [`Self::hold_manifest`] lets it through.
    fn answer<T: Send + 'static>(
        &self,
        mut state: std::sync::MutexGuard<'_, State>,
        result: T,
    ) -> BoxFuture<'static, T> {
        let hold = state.manifest_hold.take();
        let pending = Pending::new(&self.pending);
        async move {
            let _pending = pending;
            if let Some(hold) = hold {
                let _ = hold.await; // released, or the gate was dropped
            }
            result
        }
        .boxed()
    }

    pub fn set_containers(&self, pod: &str, containers: Vec<Container>) {
        self.state().containers.insert(pod.into(), containers);
    }

    pub fn set_previous_log(&self, pod: &str, container: &str, lines: &[&str]) {
        let lines = lines.iter().map(|line| (*line).into()).collect();
        self.state()
            .previous_logs
            .insert((pod.into(), container.into()), lines);
    }

    /// Adds lines to a log: its history, and every open stream of it.
    pub fn push_log(&self, pod: &str, container: &str, lines: &[&str]) {
        let key: LogKey = (pod.into(), container.into());
        let lines: Vec<String> = lines.iter().map(|line| (*line).into()).collect();
        let mut state = self.state();
        state.log_streams.retain(|(k, tx)| {
            *k != key || tx.unbounded_send(LogEvent::Lines(lines.clone())).is_ok()
        });
        state.logs.entry(key).or_default().extend(lines);
    }

    /// Ends the open streams of a log.
    pub fn end_log(&self, pod: &str, container: &str, end: LogEnd) {
        let key: LogKey = (pod.into(), container.into());
        self.state().log_streams.retain(|(k, tx)| {
            if *k != key {
                return true;
            }
            let _ = tx.unbounded_send(LogEvent::Ended(end.clone()));
            false // dropping `tx` ends the stream
        });
    }

    /// Every log stream opened so far, in order.
    pub fn log_requests(&self) -> Vec<LogRequest> {
        self.state().log_requests.clone()
    }

    /// The next shell opens once the gate is released or dropped.
    pub fn hold_exec(&self) -> Gate {
        let (tx, rx) = oneshot::channel();
        self.state().exec_hold = Some(rx);
        Gate { tx }
    }

    /// Every shell asked for so far, in order.
    pub fn exec_requests(&self) -> Vec<ExecRequest> {
        self.state()
            .execs
            .iter()
            .map(|e| e.request.clone())
            .collect()
    }

    /// Keeps what shells opened from now on are sent. Off in the demo, where
    /// typed text must not outlive its session.
    pub fn record_exec_input(&self) {
        self.state().record_exec_input = true;
    }

    /// What the `index`th shell was sent. `None` if that was not recorded.
    pub fn exec_input(&self, index: usize) -> Option<Vec<ExecInput>> {
        let state = self.state();
        let received = state.execs[index].received.as_ref()?;
        Some(received.lock().expect("received").clone())
    }

    /// Ends the `index`th shell without a word, as a connection may.
    pub fn exec_hang_up(&self, index: usize) {
        self.state().execs[index].script.close_channel();
    }

    /// Makes the `index`th shell say `event`, even before it has opened.
    pub fn exec_say(&self, index: usize, event: ExecEvent) {
        let _ = self.state().execs[index].script.unbounded_send(event);
    }

    /// Every `discover` waits this long. For the demo.
    pub fn delay(&self, delay: Duration) {
        self.state().delay = Some(delay);
    }

    pub fn connects(&self) -> usize {
        self.state().connects
    }

    /// Open watches and logs plus pending `discover` futures. Also on [`Backend`].
    pub fn active_requests(&self) -> usize {
        let mut state = self.state();
        state.watchers.retain(|w| !w.tx.is_closed());
        state.log_streams.retain(|(_, tx)| !tx.is_closed());
        state.watchers.len() + state.log_streams.len() + self.pending.load(Ordering::SeqCst)
    }

    fn connect(&self, store: Store) -> Result<Arc<dyn Backend>, Failure> {
        let mut state = self.state();
        state.connects += 1;
        if state.reject_auth > 0 {
            state.reject_auth -= 1;
            return Err(Failure::Unauthorized("token rejected".into()));
        }
        let identity = state
            .identity
            .clone()
            .unwrap_or(Identity::Unclear(crate::UNKNOWN_TEXT));
        drop(state);
        Ok(Arc::new(MockCluster {
            policy: Some(Policy::new(store, None, identity)),
            ..self.clone()
        }))
    }
}

/// One list of a kind, as a request to the cluster. A kind the catalog lacks
/// is never requested.
fn list(state: &mut State, catalog: &[Resource], kind: Kind) -> Result<Vec<Facts>, IssueKind> {
    let resource = kind.find(catalog).ok_or(IssueKind::UnavailableKind)?;
    state.reads.push(kind);
    if state
        .forbidden
        .contains(&key(&resource.group, &resource.plural))
    {
        return Err(IssueKind::Forbidden);
    }
    let mut facts = state.facts.get(&kind).cloned().unwrap_or_default();
    for f in &mut facts {
        f.object.resource = resource.clone();
    }
    Ok(facts)
}

/// The object `draft` would become, and the one it is now.
fn edited(
    state: &State,
    object: &ObjectRef,
    base: &Manifest,
    draft: &str,
) -> Result<(Value, Value), DraftError> {
    let draft = check(&base.text, draft)?;
    let live = live(state, object)?;
    let now = render(live.clone())?;
    if now.text != base.text {
        return Err(DraftError::Changed(now));
    }
    Ok((whole(draft, &live), live))
}

/// The object as the API would return it, after the same identity check the kube
/// backend makes.
fn live(state: &State, object: &ObjectRef) -> Result<Value, TopologyError> {
    let resource = &object.resource;
    let key = key(&resource.group, &resource.plural);
    let row = state
        .rows
        .get(&key)
        .into_iter()
        .flatten()
        .find(|row| {
            row.name == object.name && row.namespace.as_deref().unwrap_or("") == object.namespace
        })
        .ok_or(TopologyError::Missing)?;
    if row.uid != object.uid {
        return Err(TopologyError::Replaced);
    }
    let at = (key, object.namespace.clone(), object.name.clone());
    let known = state.manifests.get(&at).cloned();
    Ok(known.unwrap_or_else(|| {
        let mut metadata = json!({"name": row.name, "uid": row.uid});
        if let Some(namespace) = &row.namespace {
            metadata["namespace"] = json!(namespace);
        }
        let api_version = match resource.group.as_str() {
            "" => resource.version.clone(),
            group => format!("{group}/{}", resource.version),
        };
        json!({"apiVersion": api_version, "kind": resource.kind, "metadata": metadata})
    }))
}

fn check_pod(state: &State, pod: &ObjectRef) -> Result<(), LogEnd> {
    let found = state
        .facts
        .get(&Kind::Pod)
        .into_iter()
        .flatten()
        .find(|f| f.object.namespace == pod.namespace && f.object.name == pod.name)
        .ok_or(LogEnd::Gone)?;
    if found.object.uid != pod.uid {
        return Err(LogEnd::Replaced);
    }
    Ok(())
}

fn candidate_facts(
    state: &mut State,
    catalog: &[Resource],
    namespace: &str,
    kind: Kind,
) -> Result<Vec<Facts>, IssueKind> {
    let mut found = list(state, catalog, kind)?;
    found.retain(|candidate| candidate.object.namespace == namespace);
    Ok(found)
}

fn ready_condition(state: &PodState) -> Option<bool> {
    state
        .conditions
        .iter()
        .find(|condition| condition.kind == "Ready")
        .and_then(|condition| match condition.status.as_str() {
            "True" => Some(true),
            "False" => Some(false),
            _ => None,
        })
}

fn row_health(state: &State, kind: Kind, namespace: &str, uid: &str) -> Option<Health> {
    let resource = kind.find(&state.catalog)?;
    let rows = state.rows.get(&key(&resource.group, &resource.plural))?;
    rows.iter()
        .find(|row| row.uid == uid && row.namespace.as_deref().unwrap_or("") == namespace)
        .and_then(|row| row.health.clone())
}

// The demo's `Owner` has no controller flag, and both the links and the health
// come from one locked state. Every owner therefore counts as the controller
// here and the lists cannot disagree; the kube backend tests those rules.
fn has_owner(facts: &Facts, owner: &ObjectRef) -> bool {
    facts.owners.iter().any(|candidate| {
        candidate.uid == owner.uid
            && candidate.group == owner.resource.group
            && candidate.kind == owner.resource.kind
    })
}

fn demo_pod_report(state: &State, pod: &Facts) -> Option<PodReport> {
    let pod_facts = pod.pod.as_ref()?;
    let pod_state = pod_facts.state.as_ref()?;
    let health = row_health(state, Kind::Pod, &pod.object.namespace, &pod.object.uid)?;
    let life = if matches!(pod_state.phase.as_str(), "Succeeded" | "Failed") {
        PodLife::Finished
    } else if health.status == "Terminating" {
        PodLife::Terminating
    } else {
        PodLife::Active
    };
    Some(PodReport {
        ready: ready_condition(pod_state),
        life,
        status: health.status,
        level: health.level,
    })
}

fn demo_workload_health(
    state: &mut State,
    catalog: &[Resource],
    kind: Kind,
    source: &Facts,
    children: &[Facts],
) -> PodHealth {
    let Some(workload_health) =
        row_health(state, kind, &source.object.namespace, &source.object.uid)
    else {
        return PodHealth::Unknown(Kind::Pod, Unread::Incomplete);
    };
    let desired = workload_health.desired;
    let deployment_health = (kind == Kind::Deployment).then_some(workload_health);
    let pods: Vec<Facts> = match kind {
        Kind::Deployment => match list(state, catalog, Kind::Pod) {
            Ok(pods) => pods,
            Err(issue) => return PodHealth::Unknown(Kind::Pod, unread_of(issue)),
        },
        Kind::ReplicaSet => children.to_vec(),
        _ => return PodHealth::Unknown(Kind::Pod, Unread::Incomplete),
    };
    let controlled_sets: Vec<&Facts> = if kind == Kind::Deployment {
        children
            .iter()
            .filter(|rs| has_owner(rs, &source.object))
            .collect()
    } else {
        Vec::new()
    };
    let mut reports = Vec::new();
    for pod in &pods {
        let controlled = if kind == Kind::Deployment {
            controlled_sets.iter().any(|rs| has_owner(pod, &rs.object))
        } else {
            has_owner(pod, &source.object)
        };
        if !controlled {
            continue;
        }
        let Some(report) = demo_pod_report(state, pod) else {
            return PodHealth::Unknown(Kind::Pod, Unread::Incomplete);
        };
        reports.push(report);
    }
    PodHealth::Known(summarize(desired, deployment_health.as_ref(), &reports))
}

fn derived_endpoints(state: &State, service: &Facts, namespace: &str) -> Vec<Endpoint> {
    let Some(selector) = service
        .service_selector
        .as_ref()
        .filter(|selector| !selector.is_empty())
    else {
        return vec![];
    };
    let Some(pods) = state.facts.get(&Kind::Pod) else {
        return vec![];
    };
    pods.iter()
        .filter(|pod| pod.object.namespace == namespace)
        .filter(|pod| {
            selector
                .iter()
                .all(|(key, value)| pod.labels.get(key) == Some(value))
        })
        .filter_map(|pod| {
            let pod_facts = pod.pod.as_ref()?;
            let state = pod_facts.state.as_ref()?;
            if state.ip.is_empty() {
                return None;
            }
            Some(Endpoint {
                addresses: vec![state.ip.clone()],
                ready: ready_condition(state),
                target: Some(EndpointTarget {
                    api_version: String::new(),
                    kind: "Pod".into(),
                    namespace: pod.object.namespace.clone(),
                    name: pod.object.name.clone(),
                    uid: pod.object.uid.clone(),
                    malformed: false,
                }),
            })
        })
        .collect()
}

fn service_endpoints(
    state: &mut State,
    catalog: &[Resource],
    source: &Facts,
    namespace: &str,
    name: &str,
) -> Input {
    if crate::endpoint_slice_resource(catalog).is_none() {
        return crate::input(
            Relation::Endpoints,
            vec![],
            vec![crate::issue(None, IssueKind::UnavailableKind)],
        );
    }
    state.endpoint_slice_reads += 1;
    if state
        .forbidden
        .contains(&key("discovery.k8s.io", "endpointslices"))
    {
        return crate::input(
            Relation::Endpoints,
            vec![],
            vec![crate::issue(None, IssueKind::Forbidden)],
        );
    }
    let endpoints = match state
        .endpoints
        .get(&(namespace.to_owned(), name.to_owned()))
    {
        Some(endpoints) => endpoints.clone(),
        None => derived_endpoints(state, source, namespace),
    };
    crate::endpoints(namespace, catalog, endpoints)
}

impl MockCluster {
    fn read_topology(
        &self,
        source: &ObjectRef,
        catalog: &[Resource],
    ) -> Result<Snapshot, TopologyError> {
        let kind = Kind::of(&source.resource);
        let resource = catalog
            .iter()
            .find(|r| r.namespaced && r.same_kind(&source.resource))
            .ok_or(TopologyError::Unsupported)?;
        let mut state = self.state();
        let forbidden = |plural: &str| {
            TopologyError::Failure(Failure::Forbidden(format!("cannot read {plural}")))
        };
        let facts = match kind {
            Some(kind) => {
                let found = list(&mut state, catalog, kind).map_err(|issue| match issue {
                    IssueKind::Forbidden => forbidden(&source.resource.plural),
                    _ => TopologyError::Unsupported,
                })?;
                found
                    .into_iter()
                    .find(|f| {
                        f.object.namespace == source.namespace && f.object.name == source.name
                    })
                    .ok_or(TopologyError::Missing)?
            }
            None => {
                if state
                    .forbidden
                    .contains(&key(&resource.group, &resource.plural))
                {
                    return Err(forbidden(&resource.plural));
                }
                let mut found = state
                    .others
                    .iter()
                    .find(|f| {
                        f.object.resource.same_kind(&source.resource)
                            && f.object.namespace == source.namespace
                            && f.object.name == source.name
                    })
                    .cloned()
                    .ok_or(TopologyError::Missing)?;
                found.object.resource = resource.clone();
                found
            }
        };
        crate::validate_source(&facts.object)?;
        if facts.object.uid != source.uid {
            return Err(TopologyError::Replaced);
        }

        let input = |relation, found: Result<Vec<Facts>, IssueKind>| match found {
            Ok(found) => crate::input(relation, found, vec![]),
            Err(kind) => crate::input(relation, vec![], vec![crate::issue(None, kind)]),
        };
        let mut pod_health = None;
        let mut inputs = match kind {
            Some(kind @ (Kind::Deployment | Kind::ReplicaSet)) => {
                let child = kind.owned_child().expect("owner kinds have a child");
                let owned = candidate_facts(&mut state, catalog, &source.namespace, child);
                pod_health = Some(match &owned {
                    Ok(children) => {
                        demo_workload_health(&mut state, catalog, kind, &facts, children)
                    }
                    Err(issue) => PodHealth::Unknown(child, unread_of(*issue)),
                });
                vec![input(Relation::Owns, owned)]
            }
            Some(Kind::Pod) => {
                let (wanted, mut issues) = facts
                    .pod
                    .as_ref()
                    .map(crate::mount_targets)
                    .unwrap_or_default();
                let mut found = vec![];
                if !wanted.is_empty() {
                    match candidate_facts(&mut state, catalog, &source.namespace, Kind::ConfigMap) {
                        Ok(mut maps) => {
                            maps.retain(|c| wanted.contains(&c.object.name));
                            for name in wanted {
                                if !maps.iter().any(|c| c.object.name == name)
                                    && let Some(pod) = &facts.pod
                                {
                                    issues.push(crate::missing_config_map(pod, name));
                                }
                            }
                            found = maps;
                        }
                        Err(kind) => issues.push(crate::issue(None, kind)),
                    }
                }
                let mounted = crate::input(Relation::Mounts, found, issues);
                let selected = input(
                    Relation::SelectedBy,
                    candidate_facts(&mut state, catalog, &source.namespace, Kind::Service),
                );
                let claims = facts
                    .pod
                    .as_ref()
                    .filter(|pod| !pod.claims_by_volume.is_empty())
                    .map(|pod| {
                        let (names, mut issues) = crate::claim_targets(pod);
                        if names.is_empty() {
                            return crate::claims(&facts, vec![], issues);
                        }
                        let Some(resource) = catalog.iter().find(|r| is_claim(r)) else {
                            issues.push(crate::issue(None, IssueKind::UnavailableKind));
                            return crate::claims(&facts, vec![], issues);
                        };
                        if state.forbidden.contains(&key("", "persistentvolumeclaims")) {
                            issues.extend(
                                names
                                    .into_iter()
                                    .map(|name| crate::issue(Some(name), IssueKind::Forbidden)),
                            );
                            return crate::claims(&facts, vec![], issues);
                        }
                        let mut found = vec![];
                        for name in names {
                            let claim = state
                                .others
                                .iter()
                                .find(|f| {
                                    f.object.namespace == source.namespace
                                        && f.object.name == name
                                        && is_claim(&f.object.resource)
                                })
                                .cloned();
                            match claim {
                                Some(mut claim) => {
                                    claim.object.resource = resource.clone();
                                    found.push(claim);
                                }
                                None => {
                                    issues.push(crate::issue(Some(name), IssueKind::MissingTarget))
                                }
                            }
                        }
                        crate::claims(&facts, found, issues)
                    });
                let mut inputs = vec![mounted];
                if let Some(claims) = claims {
                    inputs.push(claims);
                }
                inputs.push(selected);
                inputs
            }
            Some(Kind::Service) => vec![service_endpoints(
                &mut state,
                catalog,
                &facts,
                &source.namespace,
                &source.name,
            )],
            _ => vec![],
        };
        inputs.extend(crate::owned_by(&facts, catalog));
        let mut events = Events::default();
        if state.forbidden.contains(&key("", "events")) {
            events.issue = Some(IssueKind::Forbidden);
        } else {
            events.add(state.events.get(&source.uid).cloned().unwrap_or_default());
        }
        Ok(Snapshot {
            source: facts,
            inputs,
            events,
            pod_health,
        })
    }
}

/// What a watch scoped to `namespace` sees of `rows`.
fn in_namespace(rows: &[Row], namespace: Option<&str>) -> Vec<Row> {
    rows.iter()
        .filter(|row| namespace.is_none_or(|ns| row.namespace.as_deref() == Some(ns)))
        .cloned()
        .collect()
}

impl Backend for MockCluster {
    fn discover(&self) -> BoxFuture<'static, Result<Discovery, Failure>> {
        let (found, hold, delay) = {
            let mut state = self.state();
            let found = Discovery {
                resources: state.catalog.clone(),
                skipped: state.skipped,
            };
            (found, state.hold.take(), state.delay)
        };
        let pending = Pending::new(&self.pending);
        async move {
            let _pending = pending;
            if let Some(hold) = hold {
                let _ = hold.await; // released, or the gate was dropped
            }
            if let Some(delay) = delay {
                async_io::Timer::after(delay).await;
            }
            Ok(found)
        }
        .boxed()
    }

    fn namespace(&self) -> Option<String> {
        self.state().namespace.clone()
    }

    fn identity(&self) -> BoxFuture<'static, Identity> {
        let identity = self
            .state()
            .identity
            .clone()
            .unwrap_or(Identity::Unclear(crate::UNKNOWN_TEXT));
        future::ready(identity).boxed()
    }

    fn access(&self) -> BoxFuture<'static, Access> {
        let cluster = self.clone();
        let hold = self.state().access_hold.take();
        let pending = Pending::new(&self.pending);
        async move {
            let _pending = pending;
            if let Some(hold) = hold {
                let _ = hold.await;
            }
            match &cluster.policy {
                Some(policy) => policy.access(),
                None => Access::Restricted(Restriction::Unclear(crate::UNKNOWN_TEXT)),
            }
        }
        .boxed()
    }

    fn production(&self) -> BoxFuture<'static, bool> {
        let cluster = self.clone();
        async move {
            match &cluster.policy {
                Some(policy) => policy.production(),
                None => false,
            }
        }
        .boxed()
    }

    fn set_production(&self, on: bool) -> BoxFuture<'static, Result<(), &'static str>> {
        let cluster = self.clone();
        async move {
            match &cluster.policy {
                Some(policy) => policy.set_production(on),
                None => Err(crate::UNKNOWN_TEXT),
            }
        }
        .boxed()
    }

    fn hold_read_only(&self) -> bool {
        match &self.policy {
            Some(policy) => policy.hold_read_only(),
            None => false,
        }
    }

    fn save_read_only(&self) -> BoxFuture<'static, Result<(), &'static str>> {
        let cluster = self.clone();
        async move {
            let hold = cluster.state().save_hold.take();
            if let Some(hold) = hold {
                let _ = hold.await; // released, or the gate was dropped
            }
            match &cluster.policy {
                Some(policy) => policy.save_read_only(),
                None => Err(crate::settings::UNSAVED_TEXT),
            }
        }
        .boxed()
    }

    fn turn_read_only_off(
        &self,
        seen: Option<Revision>,
    ) -> BoxFuture<'static, Result<Access, &'static str>> {
        let cluster = self.clone();
        async move {
            match &cluster.policy {
                Some(policy) => policy.turn_read_only_off(seen),
                None => Ok(Access::Restricted(Restriction::Unclear(
                    crate::UNKNOWN_TEXT,
                ))),
            }
        }
        .boxed()
    }

    fn confirm_cluster(&self, from: ClusterId) -> BoxFuture<'static, Result<Access, &'static str>> {
        let cluster = self.clone();
        async move {
            match &cluster.policy {
                Some(policy) => policy.confirm_cluster(from),
                None => Ok(Access::Restricted(Restriction::Unclear(
                    crate::UNKNOWN_TEXT,
                ))),
            }
        }
        .boxed()
    }

    fn confirm_endpoint(&self) -> BoxFuture<'static, Result<Access, &'static str>> {
        let cluster = self.clone();
        async move {
            match &cluster.policy {
                Some(policy) => policy.confirm_endpoint(),
                None => Ok(Access::Restricted(Restriction::Unclear(
                    crate::UNKNOWN_TEXT,
                ))),
            }
        }
        .boxed()
    }

    fn watch_timed(
        &self,
        resource: &Resource,
        namespace: Option<&str>,
    ) -> BoxStream<'static, Timed> {
        let key = key(&resource.group, &resource.plural);
        let (tx, rx) = mpsc::unbounded();
        let mut state = self.state();
        state
            .watches
            .push((resource.plural.clone(), namespace.map(str::to_owned)));
        let in_all = resource.namespaced && namespace.is_none();
        let in_this = namespace.map(|namespace| (key.clone(), namespace.to_owned()));
        if state.forbidden.contains(&key)
            || in_all && state.forbidden_in_all.contains(&key)
            || in_this.is_some_and(|at| state.forbidden_in.contains(&at))
        {
            let what = format!("cannot watch {}", resource.plural);
            let failure = Failure::Forbidden(if in_all {
                what + " in all namespaces"
            } else {
                what
            });
            let _ = tx.unbounded_send(WatchUpdate::Failed(failure).into());
            // `tx` drops here, so the stream ends after that item.
        } else {
            // A cluster-scoped kind has no namespace to filter by.
            let namespace = namespace.filter(|_| resource.namespaced).map(str::to_owned);
            let this = namespace
                .clone()
                .map(|namespace| (key.clone(), Some(namespace)));
            let offline = this.and_then(|at| state.offline.remove(&at));
            let first =
                match offline.or_else(|| state.offline.remove(&(key.clone(), None))) {
                    Some(reason) => reason
                        .map(|reason| WatchUpdate::Failed(Failure::Disconnected(reason)).into()),
                    None => Some(
                        state.list(state.rows.get(&key).map_or_else(Vec::new, |rows| {
                            in_namespace(rows, namespace.as_deref())
                        })),
                    ),
                };
            if let Some(first) = first {
                let _ = tx.unbounded_send(first);
            }
            state.watchers.push(Watcher { key, namespace, tx });
        }
        rx.boxed()
    }

    fn topology(
        &self,
        source: ObjectRef,
        catalog: Arc<[Resource]>,
    ) -> BoxFuture<'static, Result<Snapshot, TopologyError>> {
        if let Err(error) = crate::validate_source(&source) {
            return future::ready(Err(error)).boxed();
        }
        let hold = self.state().topology_hold.take();
        let pending = Pending::new(&self.pending);
        let cluster = self.clone();
        async move {
            let _pending = pending;
            if let Some(hold) = hold {
                let _ = hold.await; // released, or the gate was dropped
            }
            cluster.read_topology(&source, &catalog)
        }
        .boxed()
    }

    fn containers(&self, pod: ObjectRef) -> BoxFuture<'static, Result<Vec<Container>, LogEnd>> {
        let mut state = self.state();
        if let Some(end) = state.containers_failure.take() {
            return future::ready(Err(end)).boxed();
        }
        let found = check_pod(&state, &pod).map(|()| {
            state
                .containers
                .get(&pod.name)
                .cloned()
                .unwrap_or_else(|| vec![container("app", ContainerKind::Regular, 0)])
        });
        let hold = state.containers_hold.take();
        let pending = Pending::new(&self.pending);
        async move {
            let _pending = pending;
            if let Some(hold) = hold {
                let _ = hold.await; // released, or the gate was dropped
            }
            found
        }
        .boxed()
    }

    fn manifest(&self, object: ObjectRef) -> BoxFuture<'static, Result<Manifest, TopologyError>> {
        let mut state = self.state();
        state.manifest_reads += 1;
        let found = match state.manifest_failure.take() {
            Some(error) => Err(error),
            None => live(&state, &object).and_then(|live| Ok(render(live)?)),
        };
        self.answer(state, found)
    }

    fn dry_run(
        &self,
        object: ObjectRef,
        base: Manifest,
        draft: String,
    ) -> BoxFuture<'static, Result<Reviewed, DraftError>> {
        let cluster = self.clone();
        async move {
            let Some(policy) = &cluster.policy else {
                let access = Access::Restricted(Restriction::Unclear(crate::UNKNOWN_TEXT));
                return Err(DraftError::ReadOnly(access));
            };
            let revision = match policy.writable() {
                Ok(revision) => revision,
                Err(access) => return Err(DraftError::ReadOnly(access)),
            };
            let answer = {
                let mut state = cluster.state();
                let result = match state.dry_run_answer.take() {
                    Some(result) => result,
                    None => edited(&state, &object, &base, &draft).and_then(|(after, live)| {
                        Ok(Review {
                            after: render(after)?,
                            notes: notes(&live),
                        })
                    }),
                };
                state.dry_runs += 1;
                cluster.answer(state, result)
            };
            let review = answer.await?;
            if let Err(access) = policy.still(&revision) {
                return Err(DraftError::ReadOnly(access));
            }
            Ok(Reviewed { review, revision })
        }
        .boxed()
    }

    fn apply(
        &self,
        object: ObjectRef,
        base: Manifest,
        draft: String,
        revision: Revision,
    ) -> BoxFuture<'static, Result<Manifest, ApplyError>> {
        let cluster = self.clone();
        async move {
            let Some(policy) = &cluster.policy else {
                let access = Access::Restricted(Restriction::Unclear(crate::UNKNOWN_TEXT));
                return Err(ApplyError::Draft(DraftError::ReadOnly(access)));
            };
            if let Err(access) = policy.still(&revision) {
                return Err(ApplyError::Draft(DraftError::ReadOnly(access)));
            }
            let answer = {
                let mut state = cluster.state();
                state.applies += 1;
                let result = match state.apply_answer.take() {
                    Some(result) => result,
                    None => edited(&state, &object, &base, &draft)
                        .map_err(ApplyError::from)
                        .and_then(|(after, _)| {
                            let key = key(&object.resource.group, &object.resource.plural);
                            let at = (key, object.namespace.clone(), object.name.clone());
                            state.manifests.insert(at, after.clone());
                            Ok(render(after)?)
                        }),
                };
                cluster.answer(state, result)
            };
            answer.await
        }
        .boxed()
    }

    fn logs(&self, request: LogRequest) -> BoxStream<'static, LogEvent> {
        let (tx, rx) = mpsc::unbounded();
        let mut state = self.state();
        state.log_requests.push(request.clone());
        let key: LogKey = (request.pod.name.clone(), request.container.clone());
        if let Err(end) = check_pod(&state, &request.pod) {
            let _ = tx.unbounded_send(LogEvent::Ended(end));
            return rx.boxed();
        }
        let history = if request.previous {
            &state.previous_logs
        } else {
            &state.logs
        };
        if let Some(lines) = history.get(&key).filter(|lines| !lines.is_empty()) {
            let _ = tx.unbounded_send(LogEvent::Lines(lines.clone()));
        }
        if request.previous {
            let _ = tx.unbounded_send(LogEvent::Ended(LogEnd::Finished));
        } else {
            state.log_streams.push((key, tx));
        }
        rx.boxed()
    }

    fn exec(
        &self,
        request: ExecRequest,
        revision: Revision,
        input: mpsc::Receiver<ExecInput>,
    ) -> BoxStream<'static, ExecEvent> {
        let cluster = self.clone();
        let future = async move {
            let refusal = match &cluster.policy {
                Some(policy) => policy.still(&revision).err(),
                None => Some(Access::Restricted(Restriction::Unclear(
                    crate::UNKNOWN_TEXT,
                ))),
            };
            if let Some(access) = refusal {
                return stream::iter([ExecEvent::Ended(ExecEnd::ReadOnly(access))]).boxed();
            }
            let mut state = cluster.state();
            let out = match check_pod(&state, &request.pod) {
                Ok(()) => shell::Shell::greeting(),
                Err(LogEnd::Replaced) => [ExecEvent::Ended(ExecEnd::Replaced)].into(),
                Err(_) => [ExecEvent::Ended(ExecEnd::Gone)].into(),
            };
            let (script, said) = mpsc::unbounded();
            let received = state.record_exec_input.then(Arc::default);
            state.execs.push(Exec {
                request,
                script,
                received: received.clone(),
            });
            let policy = cluster.policy.clone();
            let revoked = policy.as_ref().map(|policy| {
                let policy = policy.clone();
                let revision = revision.clone();
                Box::pin(async move { policy.revoked(&revision, future::pending::<()>).await })
                    as Pin<Box<dyn Future<Output = Access> + Send>>
            });
            shell::Shell {
                hold: state.exec_hold.take(),
                out,
                script: said,
                input,
                received,
                line: Vec::new(),
                size: (0, 0),
                flood: 0,
                ended: false,
                policy,
                revision,
                revoked,
                _pending: Pending::new(&cluster.pending),
            }
            .boxed()
        };
        stream::once(future).flatten().boxed()
    }

    fn active_requests(&self) -> usize {
        MockCluster::active_requests(self)
    }
}

/// Routes each entry to its own cluster by `ContextId`, never by label.
#[derive(Default)]
pub struct MockConnector {
    clusters: HashMap<ContextId, MockCluster>,
}

impl MockConnector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, entry: &ContextEntry, cluster: MockCluster) {
        self.clusters.insert(entry.id(), cluster);
    }

    /// The cluster behind `entry`, for tests that inspect or script it.
    pub fn cluster(&self, entry: &ContextEntry) -> Option<MockCluster> {
        self.clusters.get(&entry.id()).cloned()
    }
}

impl Connector for MockConnector {
    fn connect(
        &self,
        entry: &ContextEntry,
        store: Store,
    ) -> BoxFuture<'static, Result<Arc<dyn Backend>, Failure>> {
        let result = match self.clusters.get(&entry.id()) {
            Some(cluster) => cluster.connect(store),
            None => Err(Failure::Config("unknown context".into())),
        };
        future::ready(result).boxed()
    }
}

fn container(name: &str, kind: ContainerKind, restarts: u32) -> Container {
    Container {
        name: name.into(),
        kind,
        restarts,
        waiting: None,
    }
}

/// A Deployment of the demo with what belongs to it.
struct Workload {
    namespace: &'static str,
    app: &'static str,
    /// Of its ReplicaSet.
    hash: &'static str,
    age: Duration,
    desired: u32,
    pods: &'static [DemoPod],
}

/// Where every demo Pod runs.
const DEMO_NODE: &str = "node-b";

/// The address of the demo Pod at `ix`.
fn demo_ip(ix: usize) -> String {
    format!("10.1.2.{}", ix + 11)
}

struct DemoPod {
    suffix: &'static str,
    /// Why its container is not running, and how often that was restarted.
    waiting: Option<(&'static str, u32)>,
}

impl Workload {
    fn pod_name(&self, pod: &DemoPod) -> String {
        format!("{}-{}-{}", self.app, self.hash, pod.suffix)
    }

    /// The columns its `kind` adds, in the row at `ix`.
    fn extra(&self, kind: Kind, name: &str, ix: usize) -> Extra {
        let ready = self.pods.iter().filter(|pod| pod.waiting.is_none()).count();
        let pod = self.pods.iter().find(|pod| self.pod_name(pod) == name);
        let restarts = pod.and_then(|pod| pod.waiting).map_or(0, |(_, n)| n);
        // As its containers and its previous log say.
        let restarts = if self.app == "checkout" { 2 } else { restarts };
        match kind {
            Kind::Deployment => extra(&[
                ("Up-to-date", &self.desired.to_string()),
                ("Available", &ready.to_string()),
            ]),
            Kind::Pod => extra(&[
                ("Restarts", &restarts.to_string()),
                ("Node", DEMO_NODE),
                ("IP", &demo_ip(ix)),
            ]),
            Kind::Service => extra(&[
                ("Type", "ClusterIP"),
                ("Cluster-IP", &format!("10.96.0.{}", ix + 20)),
                ("External-IP", ""),
                ("Port(s)", "8080/TCP"),
            ]),
            Kind::ConfigMap => extra(&[("Data", "3")]),
            Kind::ReplicaSet => Extra::default(),
        }
    }

    /// The state of its `kind` called `name`, as the kube backend words it.
    fn health(&self, kind: Kind, name: &str) -> Option<Health> {
        let ready = self.pods.iter().filter(|pod| pod.waiting.is_none()).count() as u32;
        let (ready, desired, status, level) = match kind {
            Kind::Deployment | Kind::ReplicaSet => {
                let (status, level) = match ready {
                    _ if self.desired == 0 => ("Scaled to 0", Level::Neutral),
                    0 => ("Unavailable", Level::Bad),
                    ready if ready < self.desired => ("Degraded", Level::Warning),
                    _ if kind == Kind::Deployment => ("Available", Level::Good),
                    _ => ("Ready", Level::Good),
                };
                (ready, self.desired, status, level)
            }
            Kind::Pod => {
                let pod = self.pods.iter().find(|pod| self.pod_name(pod) == name)?;
                match pod.waiting {
                    Some((reason, _)) => (0, 1, reason, Level::Bad),
                    None => (1, 1, "Running", Level::Good),
                }
            }
            _ => return None,
        };
        Some(Health {
            ready,
            desired,
            status: status.into(),
            level,
        })
    }
}

/// Cells by the titles of their columns; what counts something is a number.
fn extra(cells: &[(&str, &str)]) -> Extra {
    let counts = ["Restarts", "Pods", "Up-to-date", "Available", "Data"];
    Extra {
        columns: cells
            .iter()
            .map(|(title, _)| Column::new(title, counts.contains(title)))
            .collect(),
        cells: cells.iter().map(|(_, cell)| (*cell).into()).collect(),
    }
}

/// Synthetic logs: `checkout` has crashed twice and has an init container, so
/// the demo can show the chooser and a previous run.
fn demo_logs(cluster: &MockCluster, workloads: &[Workload]) {
    let pods = workloads.iter().flat_map(|work| {
        work.pods
            .iter()
            .map(move |pod| (work.app, work.pod_name(pod), pod))
    });
    for (app, pod, DemoPod { waiting, .. }) in pods {
        let starting = format!("INFO  {app} starting (synthetic log)");
        if let Some((reason, restarts)) = waiting {
            let mut waits = container("app", ContainerKind::Regular, *restarts);
            waits.waiting = Some((*reason).into());
            cluster.set_containers(&pod, vec![waits]);
            if *restarts > 0 {
                cluster.push_log(&pod, "app", &[&starting, "panic: cannot reach ledger"]);
            }
            continue;
        }
        cluster.push_log(&pod, "app", &[&starting, "INFO  listening on :8080"]);
        if app == "checkout" {
            cluster.set_containers(
                &pod,
                vec![
                    container("app", ContainerKind::Regular, 2),
                    container("migrate", ContainerKind::Init, 0),
                ],
            );
            cluster.push_log(&pod, "migrate", &["INFO  migrations applied"]);
            cluster.set_previous_log(
                &pod,
                "app",
                &[
                    "INFO  checkout starting (synthetic log)",
                    "panic: missing DATABASE_URL",
                ],
            );
        }
    }
}

/// Why a Pod does not run, and how a young workload came to be. The others have
/// none: a cluster drops Events after an hour.
fn demo_events(cluster: &MockCluster, catalog: &[Resource], workloads: &[Workload]) {
    let now = Timestamp::now().as_second();
    let events_resource = catalog
        .iter()
        .find(|r| r.group.is_empty() && r.plural == "events")
        .expect("demo kind");
    let event = |reason: &str, message: String, source: &str, at: i64| ObjectEvent {
        name: format!("{reason}.{at:x}").to_lowercase(),
        kind: "Normal".into(),
        reason: reason.into(),
        message,
        source: source.into(),
        container: None,
        first: Some(at * 1_000_000),
        last: Some(at * 1_000_000),
        count: 1,
    };
    let mut event_rows: Vec<Row> = Vec::new();
    let mut set = |kind: Kind, namespace: &str, name: &str, events: Vec<ObjectEvent>| {
        let resource = kind.find(catalog).expect("demo kind");
        let prefix = match kind {
            Kind::Deployment => "deployment",
            Kind::Pod => "pod",
            _ => "object",
        };
        let object = format!("{prefix}/{name}");
        for event in &events {
            let first = event.first.expect("demo event has a time");
            let row_name = format!("{name}.{first:x}");
            let last_seen = age(event.last.map(|last| last / 1_000_000), now);
            let cells = [
                ("Last Seen", last_seen.as_str()),
                ("Type", event.kind.as_str()),
                ("Reason", event.reason.as_str()),
                ("Object", object.as_str()),
                ("Message", event.message.as_str()),
            ];
            event_rows.push(Row {
                name: row_name.clone(),
                namespace: Some(namespace.into()),
                uid: uid(events_resource, namespace, &row_name),
                created: Some(first / 1_000_000),
                health: None,
                extra: extra(&cells),
                labels: None,
            });
        }
        cluster.set_events(&uid(resource, namespace, name), events);
    };
    for work in workloads {
        let age = work.age.as_secs();
        let created = now - i64::try_from(age).expect("a short age");
        let is_young = age < HOUR;
        if is_young {
            let text = format!(
                "Scaled up replica set {}-{} from 0 to {}",
                work.app, work.hash, work.desired
            );
            let scaled = event("ScalingReplicaSet", text, "deployment-controller", created);
            set(Kind::Deployment, work.namespace, work.app, vec![scaled]);
        }
        for pod in work.pods {
            let name = work.pod_name(pod);
            let mut events = vec![];
            if is_young {
                let text = format!("Successfully assigned {}/{name} to node-b", work.namespace);
                events.push(event("Scheduled", text, "default-scheduler", created));
            }
            if let Some((why, restarts)) = pod.waiting {
                let (reason, text, count) = if why == "ImagePullBackOff" {
                    let text = format!(
                        "Failed to pull image \"registry.example/{}:v2\": not found",
                        work.app
                    );
                    ("Failed", text, 36)
                } else {
                    let text = format!("Back-off restarting failed container app in pod {name}");
                    ("BackOff", text, restarts)
                };
                events.push(ObjectEvent {
                    kind: "Warning".into(),
                    container: Some("app".into()),
                    last: Some((now - 20) * 1_000_000),
                    count,
                    ..event(reason, text, "kubelet", created + 10)
                });
            }
            set(Kind::Pod, work.namespace, &name, events);
        }
    }
    event_rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    cluster.set_rows("", "events", event_rows);
}

fn kind(group: &str, kind: &str, plural: &str, short: &str, namespaced: bool) -> Resource {
    Resource {
        group: group.into(),
        version: "v1".into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: plural.into(),
        short_names: vec![short.into()],
        namespaced,
    }
}

/// One table row per workload with Pods, with the addresses of its Pods.
fn demo_endpoint_slices(cluster: &MockCluster, catalog: &[Resource], workloads: &[Workload]) {
    let Some(resource) = catalog
        .iter()
        .find(|r| r.group == "discovery.k8s.io" && r.plural == "endpointslices")
    else {
        return;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let mut ix = 0;
    let mut rows = Vec::new();
    for work in workloads {
        if work.pods.is_empty() {
            continue;
        }
        let addresses: Vec<String> = work
            .pods
            .iter()
            .map(|_| {
                let ip = demo_ip(ix);
                ix += 1;
                ip
            })
            .collect();
        let name = format!("{}-{}", work.app, work.hash);
        let endpoints = addresses.join(",");
        rows.push(Row {
            name: name.clone(),
            namespace: Some(work.namespace.into()),
            uid: uid(resource, work.namespace, &name),
            created: i64::try_from(now.saturating_sub(work.age).as_secs()).ok(),
            health: None,
            extra: extra(&[
                ("AddressType", "IPv4"),
                ("Ports", "8080"),
                ("Endpoints", endpoints.as_str()),
            ]),
            labels: Some(Arc::new(BTreeMap::from([(
                "kubernetes.io/service-name".to_string(),
                work.app.to_string(),
            )]))),
        });
    }
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    cluster.set_rows(&resource.group, &resource.plural, rows);
}

/// The one claim the staging demo has, and the ledger Pod's use of it.
fn demo_claim(cluster: &MockCluster, catalog: &[Resource]) {
    let Some(resource) = catalog.iter().find(|r| is_claim(r)) else {
        return;
    };
    let name = "ledger-data";
    let claim_uid = uid(resource, "payments", name);
    let mut row = rows(resource, "payments", &[name]).remove(0);
    row.extra = extra(&[
        ("Status", "Bound"),
        ("Volume", "pv-ledger"),
        ("Capacity", "10Gi"),
    ]);
    cluster.set_rows(&resource.group, &resource.plural, vec![row]);
    cluster.set_others(vec![Facts {
        object: ObjectRef {
            resource: resource.clone(),
            namespace: "payments".into(),
            name: name.into(),
            uid: claim_uid,
        },
        labels: BTreeMap::new(),
        owners: vec![],
        pod: None,
        service_selector: None,
        endpoint: None,
        claim: Some(ClaimFacts {
            state: "Bound".into(),
            controller: None,
        }),
    }]);
    let mut state = cluster.state();
    if let Some(pods) = state.facts.get_mut(&Kind::Pod)
        && let Some(pod) = pods
            .iter_mut()
            .find(|f| f.object.namespace == "payments" && f.object.name == "ledger-5c4b-fghij")
        && let Some(pod_facts) = pod.pod.as_mut()
    {
        pod_facts.claims_by_volume.insert(
            "data".into(),
            ClaimRef {
                name: name.into(),
                ephemeral: false,
            },
        );
        pod_facts.mounts.push(Mount {
            container: "app".into(),
            container_kind: ContainerKind::Regular,
            volume: "data".into(),
            path: "/var/lib/ledger".into(),
        });
    }
}

/// The table row's UID. Topology facts reuse it, so a link and a row agree.
fn uid(resource: &Resource, namespace: &str, name: &str) -> String {
    let group = if resource.group.is_empty() {
        "core"
    } else {
        &resource.group
    };
    let uid = format!("{name}.{}.{group}", resource.plural);
    match namespace {
        "default" => format!("{uid}.default"),
        _ => uid,
    }
}

fn rows(resource: &Resource, namespace: &str, names: &[&str]) -> Vec<Row> {
    names
        .iter()
        .map(|name| Row {
            name: (*name).into(),
            namespace: resource.namespaced.then(|| namespace.into()),
            uid: uid(resource, namespace, name),
            ..Default::default()
        })
        .collect()
}

fn demo_context(name: &str) -> ContextEntry {
    ContextEntry {
        name: name.into(),
        cluster: name.into(),
        namespace: "payments".into(),
        source: Source::Demo,
        current: false,
    }
}

/// A real UID never holds a colon, so a demo cluster cannot collide with one.
pub fn demo_identity(name: &str) -> Identity {
    let id = format!("demo:{name}");
    Identity::Known {
        cluster: ClusterId::new(id.clone()),
        endpoint: EndpointId::new(id),
    }
}

const HOUR: u64 = 3_600;

const fn workload(
    app: &'static str,
    hash: &'static str,
    age: u64,
    desired: u32,
    pods: &'static [DemoPod],
) -> Workload {
    Workload {
        namespace: "payments",
        app,
        hash,
        age: Duration::from_secs(age),
        desired,
        pods,
    }
}

const fn pod(suffix: &'static str, waiting: Option<(&'static str, u32)>) -> DemoPod {
    DemoPod { suffix, waiting }
}

/// At least one of each level, so that the demo shows what each looks like.
const STAGING: [Workload; 6] = [
    workload("checkout", "7d9f", 12 * 24 * HOUR, 1, &[pod("abcde", None)]),
    workload("ledger", "5c4b", 40 * 24 * HOUR, 1, &[pod("fghij", None)]),
    workload(
        "notifier",
        "58cc",
        3 * HOUR,
        1,
        &[pod("m4wlt", Some(("ImagePullBackOff", 0)))],
    ),
    workload("reconciler", "7b5d", 8 * 24 * HOUR, 0, &[]),
    workload(
        "refunds",
        "9c6f",
        5 * 60,
        2,
        &[
            pod("h2kqp", None),
            pod("x8vzt", Some(("CrashLoopBackOff", 14))),
        ],
    ),
    // The same name in another namespace, which only the namespace tells apart.
    Workload {
        namespace: "default",
        ..workload("checkout", "6f5c", 2 * 24 * HOUR, 1, &[pod("qrstu", None)])
    },
];

const SLOW: Workload = workload("slow-checkout", "6b8d", HOUR, 1, &[pod("xk2lm", None)]);

/// The offline demo: `staging`, and `mock-slow`, whose discovery takes 3 s and
/// which has one kind `staging` lacks, so a leaked suggestion is visible.
pub fn demo() -> (Vec<ContextEntry>, MockConnector) {
    let staging_catalog = vec![
        kind("", "ConfigMap", "configmaps", "cm", true),
        kind("", "Event", "events", "ev", true),
        kind(
            "discovery.k8s.io",
            "EndpointSlice",
            "endpointslices",
            "eps",
            true,
        ),
        kind("apps", "Deployment", "deployments", "deploy", true),
        kind("apps", "ReplicaSet", "replicasets", "rs", true),
        kind("", "Pod", "pods", "po", true),
        kind(
            "",
            "PersistentVolumeClaim",
            "persistentvolumeclaims",
            "pvc",
            true,
        ),
        kind("", "Service", "services", "svc", true),
        kind("", "Namespace", "namespaces", "ns", false),
        kind("", "Node", "nodes", "no", false),
        kind("a.example", "Widget", "widgets", "wd", true),
        kind("b.example", "Widget", "widgets", "wd", true),
    ];
    let slow_widgets = kind("slow.example", "SlowWidget", "slowwidgets", "sw", true);

    // Rows of the five topology kinds come from `demo_facts`, so the table
    // and the topology fixtures cannot name different objects.
    let seed = |cluster: &MockCluster, catalog: &[Resource], workloads: &[Workload]| {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        for (kind, facts) in demo_facts(catalog, workloads) {
            let resource = kind.find(catalog).expect("demo kind");
            let names: Vec<&str> = facts.iter().map(|f| f.object.name.as_str()).collect();
            let mut rows = rows(resource, "payments", &names);
            for (ix, (row, fact)) in rows.iter_mut().zip(&facts).enumerate() {
                row.namespace = Some(fact.object.namespace.clone());
                row.uid.clone_from(&fact.object.uid);
                row.labels = Some(Arc::new(fact.labels.clone()));
                let of = |work: &&Workload| {
                    work.namespace == fact.object.namespace
                        && fact.labels.get("app").is_some_and(|a| a == work.app)
                };
                if let Some(work) = workloads.iter().find(of) {
                    row.created = i64::try_from(now.saturating_sub(work.age).as_secs()).ok();
                    row.health = work.health(kind, &row.name);
                    row.extra = work.extra(kind, &row.name, ix);
                }
            }
            // As the kube backend sorts them.
            rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
            cluster.set_rows(&resource.group, &resource.plural, rows);
            cluster.set_facts(kind, facts);
        }
    };
    let fill = |cluster: &MockCluster, catalog: &[Resource], other: &[(&str, &str, &[&str])]| {
        for (group, plural, names) in other {
            let resource = catalog
                .iter()
                .find(|r| r.group == *group && r.plural == *plural)
                .expect("demo kind");
            cluster.set_rows(group, plural, rows(resource, "payments", names));
        }
    };
    let demo_nodes = |cluster: &MockCluster, catalog: &[Resource]| {
        let nodes = catalog
            .iter()
            .find(|r| r.kind == "Node")
            .expect("demo kind");
        let created = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .saturating_sub(Duration::from_secs(90 * 24 * HOUR))
            .as_secs();
        let state = [
            ("control-plane", "Ready", Level::Good, 9),
            ("worker", "Ready", Level::Good, 41),
            ("worker", "Ready, cordoned", Level::Neutral, 0),
            ("worker", "DiskPressure", Level::Warning, 110),
            ("worker", "NotReady", Level::Bad, 17),
        ];
        let names = ["node-a", "node-b", "node-c", "node-d", "node-e"];
        let mut rows = rows(nodes, "", &names);
        for (ix, (row, (role, status, level, pods))) in rows.iter_mut().zip(state).enumerate() {
            row.created = i64::try_from(created).ok();
            row.health = Some(Health {
                ready: u32::from(!level.needs_attention()),
                desired: 1,
                status: status.into(),
                level,
            });
            let (ip, pods) = (format!("10.0.0.{}", ix + 4), format!("{pods}/110"));
            row.extra = extra(&[
                ("IP", &ip),
                ("Pods", &pods),
                ("Version", "v1.34.1"),
                ("Roles", role),
            ]);
        }
        cluster.set_rows("", "nodes", rows);
    };
    let other_rows: [(&str, &str, &[&str]); 3] = [
        ("", "namespaces", &["default", "payments"]),
        ("a.example", "widgets", &["widget-alpha"]),
        ("b.example", "widgets", &["widget-beta"]),
    ];

    let staging = MockCluster::new(staging_catalog.clone());
    staging.set_identity(demo_identity("staging"));
    fill(&staging, &staging_catalog, &other_rows);
    demo_nodes(&staging, &staging_catalog);
    let workloads = STAGING;
    seed(&staging, &staging_catalog, &workloads);
    demo_claim(&staging, &staging_catalog);
    demo_endpoint_slices(&staging, &staging_catalog, &workloads);
    demo_logs(&staging, &workloads);
    demo_events(&staging, &staging_catalog, &workloads);
    // What the log of checkout's previous run complains about.
    staging.set_manifest(
        "",
        "configmaps",
        "checkout-config",
        json!({"apiVersion": "v1", "kind": "ConfigMap",
            "metadata": {"name": "checkout-config", "namespace": "payments",
                "labels": {"app": "checkout"}},
            "data": {"DATABASE_URL": "", "LOG_LEVEL": "info",
                "app.properties": "port=8080\ntimeout=30s\n"}}),
    );

    let mut slow_catalog = staging_catalog;
    slow_catalog.push(slow_widgets);
    let slow = MockCluster::new(slow_catalog.clone());
    slow.set_identity(demo_identity("mock-slow"));
    slow.delay(Duration::from_secs(3));
    // Every row in the table opens, and `slow-checkout` leads on to its own
    // ReplicaSet, Pod, ConfigMap and Service.
    let workloads = [SLOW];
    seed(&slow, &slow_catalog, &workloads);
    demo_endpoint_slices(&slow, &slow_catalog, &workloads);
    demo_logs(&slow, &workloads);
    demo_events(&slow, &slow_catalog, &workloads);
    fill(
        &slow,
        &slow_catalog,
        &[
            other_rows[0],
            other_rows[1],
            other_rows[2],
            ("slow.example", "slowwidgets", &["slow-widget"]),
        ],
    );

    demo_nodes(&slow, &slow_catalog);

    let contexts = vec![demo_context("staging"), demo_context("mock-slow")];
    let mut connector = MockConnector::new();
    connector.add(&contexts[0], staging);
    connector.add(&contexts[1], slow);
    (contexts, connector)
}

/// The state of a Pod, as its row, its Events and its logs say.
fn demo_state(work: &Workload, pod: &DemoPod, ix: usize) -> PodState {
    let now = Timestamp::now().as_second();
    let created = now - i64::try_from(work.age.as_secs()).expect("a short age");
    let is_ready = pod.waiting.is_none();
    let condition = |kind: &str, holds: bool, after: i64| Condition {
        kind: kind.into(),
        status: if holds { "True" } else { "False" }.into(),
        reason: if holds { "" } else { "ContainersNotReady" }.into(),
        message: Quoted(if holds {
            String::new()
        } else {
            "containers with unready status: [app]".into()
        }),
        since: Some(created + after),
    };
    let ended = |reason: &str, code: i32, message: &str, from: i64, to: i64| Ended {
        reason: reason.into(),
        message: Quoted(message.into()),
        exit_code: Some(code),
        signal: None,
        started: Some(from),
        finished: Some(to),
    };
    let image = format!("registry.example/{}", work.app);
    let container = |name: &str, kind, now| ContainerState {
        name: name.into(),
        kind,
        sidecar: false,
        ready: true,
        restarts: 0,
        now,
        last: None,
        image: format!("{image}:v2"),
        image_id: format!("{image}@sha256:{}", "3f".repeat(32)),
        resources: Default::default(),
    };

    let mut containers = vec![];
    let running = Now::Running {
        since: Some(created + 40),
    };
    let mut app = container("app", ContainerKind::Regular, running);
    let amount = |name: &str, amount: &str| (name.to_string(), amount.to_string());
    app.resources = Resources {
        requests: [amount("cpu", "100m"), amount("memory", "128Mi")].into(),
        limits: [amount("memory", "256Mi")].into(),
    };
    if let Some((reason, restarts)) = pod.waiting {
        let message = if reason == "ImagePullBackOff" {
            app.image_id.clear();
            format!("Back-off pulling image \"{image}:v2\"")
        } else {
            "back-off 5m0s restarting failed container app".into()
        };
        app.ready = false;
        app.restarts = restarts;
        app.now = Now::Waiting {
            reason: reason.into(),
            message: Quoted(message),
        };
        let crash = ended("Error", 1, "panic: cannot reach ledger", now - 25, now - 20);
        app.last = (restarts > 0).then_some(crash);
    } else if work.app == "checkout" {
        let done = Now::Ended(ended("Completed", 0, "", created + 5, created + 10));
        containers.push(container("migrate", ContainerKind::Init, done));
        app.restarts = 2;
        let text = "panic: missing DATABASE_URL";
        app.last = Some(ended("Error", 1, text, created + 20, created + 25));
    }
    containers.push(app);
    PodState {
        // One that crashes has started, so only an image that is missing keeps it pending.
        phase: match pod.waiting {
            Some((_, 0)) => "Pending",
            _ => "Running",
        }
        .into(),
        conditions: vec![
            condition("Initialized", true, 10),
            condition("Ready", is_ready, 40),
            condition("ContainersReady", is_ready, 40),
            condition("PodScheduled", true, 0),
        ],
        containers,
        node: DEMO_NODE.into(),
        ip: demo_ip(ix),
        qos: "Burstable".into(),
        ..Default::default()
    }
}

/// Each of `workloads` gets a Deployment, ReplicaSet, ConfigMap and Service and
/// its Pods, and the table rows come from them.
fn demo_facts(catalog: &[Resource], workloads: &[Workload]) -> Vec<(Kind, Vec<Facts>)> {
    let object = |ns: &str, kind: Kind, name: &str| ObjectRef {
        resource: kind.find(catalog).expect("demo kind").clone(),
        namespace: ns.into(),
        name: name.into(),
        uid: uid(kind.find(catalog).expect("demo kind"), ns, name),
    };
    let plain = |ns: &str, kind: Kind, name: &str, app: &str| Facts {
        object: object(ns, kind, name),
        labels: BTreeMap::from([("app".to_string(), app.to_string())]),
        owners: vec![],
        pod: None,
        service_selector: None,
        endpoint: None,
        claim: None,
    };
    let owned = |ns: &str, kind: Kind, name: &str, app: &str, owner: (Kind, &str)| {
        let o = object(ns, owner.0, owner.1);
        Facts {
            owners: vec![Owner {
                uid: o.uid,
                group: o.resource.group,
                kind: o.resource.kind,
                name: o.name,
            }],
            ..plain(ns, kind, name, app)
        }
    };
    let pod = |ns: &str, name: &str, app: &str, rs: &str, state: PodState| Facts {
        pod: Some(PodFacts {
            config_maps_by_volume: BTreeMap::from([(
                "config".into(),
                vec![format!("{app}-config")],
            )]),
            optional_config_maps: Default::default(),
            claims_by_volume: Default::default(),
            mounts: vec![Mount {
                container: "app".into(),
                container_kind: ContainerKind::Regular,
                volume: "config".into(),
                path: format!("/etc/{app}"),
            }],
            state: Some(state),
            annotations: vec![(
                "kubectl.kubernetes.io/restartedAt".into(),
                Quoted("2026-12-31T09:00:00Z".into()),
            )],
        }),
        ..owned(ns, Kind::Pod, name, app, (Kind::ReplicaSet, rs))
    };
    let service = |ns: &str, name: &str| Facts {
        service_selector: Some(BTreeMap::from([("app".to_string(), name.to_string())])),
        ..plain(ns, Kind::Service, name, name)
    };
    let each = |make: &dyn Fn(&str, &str, &str) -> Facts| {
        let facts = workloads
            .iter()
            .map(|work| make(work.namespace, work.app, work.hash));
        facts.collect::<Vec<_>>()
    };
    let pods = workloads.iter().flat_map(|work| {
        let set = format!("{}-{}", work.app, work.hash);
        work.pods.iter().map(move |pod| (work, pod, set.clone()))
    });
    let pods = pods.enumerate().map(|(ix, (work, pod, set))| {
        let state = demo_state(work, pod, ix);
        (work, work.pod_name(pod), set, state)
    });
    vec![
        (
            Kind::Deployment,
            each(&|ns, app, _| plain(ns, Kind::Deployment, app, app)),
        ),
        (
            Kind::ReplicaSet,
            each(&|ns, app, hash| {
                let name = format!("{app}-{hash}");
                owned(ns, Kind::ReplicaSet, &name, app, (Kind::Deployment, app))
            }),
        ),
        (
            Kind::Pod,
            pods.map(|(work, name, set, state)| pod(work.namespace, &name, work.app, &set, state))
                .collect(),
        ),
        (
            Kind::ConfigMap,
            each(&|ns, app, _| plain(ns, Kind::ConfigMap, &format!("{app}-config"), app)),
        ),
        (Kind::Service, each(&|ns, app, _| service(ns, app))),
    ]
}
