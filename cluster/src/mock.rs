//! A scripted cluster for the offline demo and for tests. It never opens a
//! socket, and its failures happen only when a test or the demo asks for them.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::channel::{mpsc, oneshot};
use futures::future::{self, BoxFuture};
use futures::stream::BoxStream;
use futures::{FutureExt, StreamExt};
use k8s_openapi::serde_json::{Value, json};
use kybernetra::catalog::Resource;
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput, ExecRequest};
use kybernetra::logs::{Container, LogEnd, LogEvent, LogRequest};
use kybernetra::manifest::{ApplyError, DraftError, Manifest, Review};
use kybernetra::session::{Failure, Row, Skipped, WatchUpdate};
use std::collections::BTreeMap;

use kybernetra::topology::{
    ContainerKind, Facts, IssueKind, Kind, Mount, ObjectRef, Owner, PodFacts, Relation, Snapshot,
    TopologyError,
};

use crate::manifest::{check, notes, render, whole};
use crate::{Backend, Connector, ContextEntry, ContextId, Discovery, Source};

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
    tx: mpsc::UnboundedSender<WatchUpdate>,
}

#[derive(Default)]
struct State {
    catalog: Vec<Resource>,
    rows: HashMap<Key, Vec<Row>>,
    forbidden: HashSet<Key>,
    /// Kinds whose next watch starts disconnected, with the reason.
    offline: HashMap<Key, String>,
    /// The namespace the next connections report, as an edited kubeconfig would.
    namespace: Option<String>,
    watchers: Vec<Watcher>,
    reject_auth: usize,
    hold: Option<oneshot::Receiver<()>>,
    topology_hold: Option<oneshot::Receiver<()>>,
    facts: HashMap<Kind, Vec<Facts>>,
    reads: Vec<Kind>,
    skipped: Skipped,
    /// A Pod without an entry has one container, `app`.
    containers: HashMap<String, Vec<Container>>,
    containers_failure: Option<LogEnd>,
    containers_hold: Option<oneshot::Receiver<()>>,
    /// Objects as the API would return them. A row without one has a bare one.
    manifests: HashMap<(Key, String), Value>,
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
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("mock state")
    }

    /// Replaces the rows of a kind and pushes them to its open watches.
    pub fn set_rows(&self, group: &str, plural: &str, rows: Vec<Row>) {
        let key = key(group, plural);
        let mut state = self.state();
        state.watchers.retain(|w| {
            w.key != key
                || w.tx
                    .unbounded_send(WatchUpdate::Snapshot(in_namespace(
                        &rows,
                        w.namespace.as_deref(),
                    )))
                    .is_ok()
        });
        state.rows.insert(key, rows);
    }

    /// New watches of this kind report `Forbidden` and end; topology reads of
    /// it are denied too.
    pub fn forbid(&self, group: &str, plural: &str) {
        self.state().forbidden.insert(key(group, plural));
    }

    /// Like [`forbid`](Self::forbid), and open watches of this kind fail now.
    pub fn revoke(&self, group: &str, plural: &str) {
        self.forbid(group, plural);
        let key = key(group, plural);
        let failed = WatchUpdate::Failed(Failure::Forbidden(format!("cannot read {plural}")));
        self.state()
            .watchers
            .retain(|w| w.key != key || w.tx.unbounded_send(failed.clone()).is_ok());
    }

    /// Open watches of this kind report a dropped connection and stay open.
    pub fn disconnect(&self, group: &str, plural: &str, reason: &str) {
        let key = key(group, plural);
        let failed = WatchUpdate::Failed(Failure::Disconnected(reason.into()));
        self.state()
            .watchers
            .retain(|w| w.key != key || w.tx.unbounded_send(failed.clone()).is_ok());
    }

    /// The next watch of this kind reports a dropped connection before its
    /// first rows; [`set_rows`](Self::set_rows) then delivers them.
    pub fn disconnect_next_watch(&self, group: &str, plural: &str, reason: &str) {
        let key = key(group, plural);
        self.state().offline.insert(key, reason.into());
    }

    /// Connections report `namespace` from now on, as a kubeconfig whose
    /// context was moved would.
    pub fn move_namespace(&self, namespace: &str) {
        self.state().namespace = Some(namespace.into());
    }

    /// Open watches of this kind are refused further updates and end.
    pub fn deny_watch(&self, group: &str, plural: &str) {
        let key = key(group, plural);
        let denied = WatchUpdate::WatchDenied(format!("cannot watch {plural}"));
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

    pub fn set_manifest(&self, group: &str, plural: &str, name: &str, object: Value) {
        self.state()
            .manifests
            .insert((key(group, plural), name.into()), object);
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

    fn connect(&self) -> Result<Arc<dyn Backend>, Failure> {
        let mut state = self.state();
        state.connects += 1;
        if state.reject_auth > 0 {
            state.reject_auth -= 1;
            return Err(Failure::Unauthorized("token rejected".into()));
        }
        Ok(Arc::new(self.clone()))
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
    let known = state.manifests.get(&(key, object.name.clone())).cloned();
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

impl MockCluster {
    fn read_topology(
        &self,
        source: &ObjectRef,
        catalog: &[Resource],
    ) -> Result<Snapshot, TopologyError> {
        let kind = Kind::of(&source.resource).ok_or(TopologyError::Unsupported)?;
        let mut state = self.state();
        let found = list(&mut state, catalog, kind).map_err(|issue| match issue {
            IssueKind::Forbidden => TopologyError::Failure(Failure::Forbidden(format!(
                "cannot read {}",
                source.resource.plural
            ))),
            _ => TopologyError::Unsupported,
        })?;
        let facts = found
            .into_iter()
            .find(|f| f.object.namespace == source.namespace && f.object.name == source.name)
            .ok_or(TopologyError::Missing)?;
        crate::validate_source(&facts.object)?;
        if facts.object.uid != source.uid {
            return Err(TopologyError::Replaced);
        }

        let mut candidates = |kind| {
            let mut found = list(&mut state, catalog, kind)?;
            found.retain(|c| c.object.namespace == source.namespace);
            Ok(found)
        };
        let input = |relation, found: Result<Vec<Facts>, IssueKind>| match found {
            Ok(found) => crate::input(relation, found, vec![]),
            Err(kind) => crate::input(relation, vec![], vec![crate::issue(None, kind)]),
        };
        let inputs = match kind {
            Kind::Deployment | Kind::ReplicaSet => {
                let child = kind.owned_child().expect("owner kinds have a child");
                vec![input(Relation::Owns, candidates(child))]
            }
            Kind::Pod => {
                let (wanted, mut issues) = facts
                    .pod
                    .as_ref()
                    .map(crate::mount_targets)
                    .unwrap_or_default();
                let mut found = vec![];
                if !wanted.is_empty() {
                    match candidates(Kind::ConfigMap) {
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
                vec![
                    crate::input(Relation::Mounts, found, issues),
                    input(Relation::SelectedBy, candidates(Kind::Service)),
                ]
            }
            Kind::Service | Kind::ConfigMap => vec![],
        };
        Ok(Snapshot {
            source: facts,
            inputs,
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

    fn watch(
        &self,
        resource: &Resource,
        namespace: Option<&str>,
    ) -> BoxStream<'static, WatchUpdate> {
        let key = key(&resource.group, &resource.plural);
        let (tx, rx) = mpsc::unbounded();
        let mut state = self.state();
        state
            .watches
            .push((resource.plural.clone(), namespace.map(str::to_owned)));
        if state.forbidden.contains(&key) {
            let failure = Failure::Forbidden(format!("cannot watch {}", resource.plural));
            let _ = tx.unbounded_send(WatchUpdate::Failed(failure));
            // `tx` drops here, so the stream ends after that item.
        } else {
            // A cluster-scoped kind has no namespace to filter by.
            let namespace = namespace.filter(|_| resource.namespaced).map(str::to_owned);
            let first = match state.offline.remove(&key) {
                Some(reason) => WatchUpdate::Failed(Failure::Disconnected(reason)),
                None => WatchUpdate::Snapshot(
                    state
                        .rows
                        .get(&key)
                        .map_or_else(Vec::new, |rows| in_namespace(rows, namespace.as_deref())),
                ),
            };
            let _ = tx.unbounded_send(first);
            state.watchers.push(Watcher { key, namespace, tx });
        }
        rx.boxed()
    }

    fn topology(
        &self,
        source: ObjectRef,
        catalog: Arc<[Resource]>,
    ) -> BoxFuture<'static, Result<Snapshot, TopologyError>> {
        if Kind::of(&source.resource).is_none() {
            return future::ready(Err(TopologyError::Unsupported)).boxed();
        }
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
    ) -> BoxFuture<'static, Result<Review, DraftError>> {
        let mut state = self.state();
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
        self.answer(state, result)
    }

    fn apply(
        &self,
        object: ObjectRef,
        base: Manifest,
        draft: String,
    ) -> BoxFuture<'static, Result<Manifest, ApplyError>> {
        let mut state = self.state();
        state.applies += 1;
        let result = match state.apply_answer.take() {
            Some(result) => result,
            None => edited(&state, &object, &base, &draft)
                .map_err(ApplyError::from)
                .and_then(|(after, _)| {
                    let key = key(&object.resource.group, &object.resource.plural);
                    state
                        .manifests
                        .insert((key, object.name.clone()), after.clone());
                    Ok(render(after)?)
                }),
        };
        self.answer(state, result)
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
        input: mpsc::Receiver<ExecInput>,
    ) -> BoxStream<'static, ExecEvent> {
        let mut state = self.state();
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
            _pending: Pending::new(&self.pending),
        }
        .boxed()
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
    ) -> BoxFuture<'static, Result<Arc<dyn Backend>, Failure>> {
        let result = match self.clusters.get(&entry.id()) {
            Some(cluster) => cluster.connect(),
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

/// Synthetic logs: `checkout` has crashed twice and has an init container, so
/// the demo can show the chooser and a previous run.
fn demo_logs(cluster: &MockCluster, workloads: &[(&str, &str, &str)]) {
    for (app, hash, suffix) in workloads {
        let pod = format!("{app}-{hash}-{suffix}");
        cluster.push_log(
            &pod,
            "app",
            &[
                &format!("INFO  {app} starting (synthetic log)"),
                "INFO  listening on :8080",
            ],
        );
        if *app == "checkout" {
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

/// The table row's UID. Topology facts reuse it, so a link and a row agree.
fn uid(resource: &Resource, name: &str) -> String {
    let group = if resource.group.is_empty() {
        "core"
    } else {
        &resource.group
    };
    format!("{name}.{}.{group}", resource.plural)
}

fn rows(resource: &Resource, namespace: &str, names: &[&str]) -> Vec<Row> {
    names
        .iter()
        .map(|name| Row {
            name: (*name).into(),
            namespace: resource.namespaced.then(|| namespace.into()),
            uid: uid(resource, name),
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

/// The offline demo: `staging`, and `mock-slow`, whose discovery takes 3 s and
/// which has one kind `staging` lacks, so a leaked suggestion is visible.
pub fn demo() -> (Vec<ContextEntry>, MockConnector) {
    let staging_catalog = vec![
        kind("", "ConfigMap", "configmaps", "cm", true),
        kind("apps", "Deployment", "deployments", "deploy", true),
        kind("apps", "ReplicaSet", "replicasets", "rs", true),
        kind("", "Pod", "pods", "po", true),
        kind("", "Service", "services", "svc", true),
        kind("", "Node", "nodes", "no", false),
        kind("a.example", "Widget", "widgets", "wd", true),
        kind("b.example", "Widget", "widgets", "wd", true),
    ];
    let slow_widgets = kind("slow.example", "SlowWidget", "slowwidgets", "sw", true);

    // Rows of the five topology kinds come from `demo_facts`, so the table
    // and the topology fixtures cannot name different objects.
    let seed = |cluster: &MockCluster, catalog: &[Resource], workloads: &[(&str, &str, &str)]| {
        for (kind, facts) in demo_facts(catalog, workloads) {
            let resource = kind.find(catalog).expect("demo kind");
            let names: Vec<&str> = facts.iter().map(|f| f.object.name.as_str()).collect();
            cluster.set_rows(
                &resource.group,
                &resource.plural,
                rows(resource, "payments", &names),
            );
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
    let other_rows: [(&str, &str, &[&str]); 3] = [
        ("", "nodes", &["node-a", "node-b"]),
        ("a.example", "widgets", &["widget-alpha"]),
        ("b.example", "widgets", &["widget-beta"]),
    ];

    let staging = MockCluster::new(staging_catalog.clone());
    fill(&staging, &staging_catalog, &other_rows);
    let workloads = [("checkout", "7d9f", "abcde"), ("ledger", "5c4b", "fghij")];
    seed(&staging, &staging_catalog, &workloads);
    demo_logs(&staging, &workloads);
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
    slow.delay(Duration::from_secs(3));
    // Every row in the table opens, and `slow-checkout` leads on to its own
    // ReplicaSet, Pod, ConfigMap and Service.
    let workloads = [("slow-checkout", "6b8d", "xk2lm")];
    seed(&slow, &slow_catalog, &workloads);
    demo_logs(&slow, &workloads);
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

    let contexts = vec![demo_context("staging"), demo_context("mock-slow")];
    let mut connector = MockConnector::new();
    connector.add(&contexts[0], staging);
    connector.add(&contexts[1], slow);
    (contexts, connector)
}

/// Objects behind the `checkout` and `ledger` workloads in `payments`.
/// `workloads` are `(app, ReplicaSet hash, Pod suffix)`: each gets a
/// Deployment, ReplicaSet, Pod, ConfigMap and Service, and the table rows come from them.
fn demo_facts(catalog: &[Resource], workloads: &[(&str, &str, &str)]) -> Vec<(Kind, Vec<Facts>)> {
    let object = |kind: Kind, name: &str| ObjectRef {
        resource: kind.find(catalog).expect("demo kind").clone(),
        namespace: "payments".into(),
        name: name.into(),
        uid: uid(kind.find(catalog).expect("demo kind"), name),
    };
    let plain = |kind: Kind, name: &str, app: &str| Facts {
        object: object(kind, name),
        labels: BTreeMap::from([("app".to_string(), app.to_string())]),
        owners: vec![],
        pod: None,
        service_selector: None,
    };
    let owned = |kind: Kind, name: &str, app: &str, owner: (Kind, &str)| {
        let o = object(owner.0, owner.1);
        Facts {
            owners: vec![Owner {
                uid: o.uid,
                group: o.resource.group,
                kind: o.resource.kind,
            }],
            ..plain(kind, name, app)
        }
    };
    let pod = |name: &str, app: &str, rs: &str| Facts {
        pod: Some(PodFacts {
            config_maps_by_volume: BTreeMap::from([(
                "config".into(),
                vec![format!("{app}-config")],
            )]),
            optional_config_maps: Default::default(),
            mounts: vec![Mount {
                container: "app".into(),
                container_kind: ContainerKind::Regular,
                volume: "config".into(),
                path: format!("/etc/{app}"),
            }],
        }),
        ..owned(Kind::Pod, name, app, (Kind::ReplicaSet, rs))
    };
    let service = |name: &str| Facts {
        service_selector: Some(BTreeMap::from([("app".to_string(), name.to_string())])),
        ..plain(Kind::Service, name, name)
    };
    let each = |make: &dyn Fn(&str, &str, &str) -> Facts| {
        workloads
            .iter()
            .map(|(app, hash, suffix)| make(app, hash, suffix))
            .collect::<Vec<_>>()
    };
    vec![
        (
            Kind::Deployment,
            each(&|app, _, _| plain(Kind::Deployment, app, app)),
        ),
        (
            Kind::ReplicaSet,
            each(&|app, hash, _| {
                let name = format!("{app}-{hash}");
                owned(Kind::ReplicaSet, &name, app, (Kind::Deployment, app))
            }),
        ),
        (
            Kind::Pod,
            each(&|app, hash, suffix| {
                pod(
                    &format!("{app}-{hash}-{suffix}"),
                    app,
                    &format!("{app}-{hash}"),
                )
            }),
        ),
        (
            Kind::ConfigMap,
            each(&|app, _, _| plain(Kind::ConfigMap, &format!("{app}-config"), app)),
        ),
        (Kind::Service, each(&|app, _, _| service(app))),
    ]
}
