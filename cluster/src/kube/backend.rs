//! The kube-backed `Backend` and `Connector`, and the runtime they run on.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use ::kube::api::{Api, ApiResource, DynamicObject, GroupVersionKind, PartialObjectMeta};
use ::kube::client::Body;
use ::kube::config::{ExecInteractiveMode, KubeConfigOptions, Kubeconfig};
use ::kube::runtime::watcher::{self, ListSemantic, watcher};
use ::kube::{Client, Config};
use futures::future::{self, BoxFuture};
use futures::stream::{self, BoxStream};
use futures::{FutureExt, Stream, StreamExt};
use http::Request;
use k8s_openapi::NamespaceResourceScope;
use k8s_openapi::api::apps::v1::{Deployment, ReplicaSet};
use k8s_openapi::api::core::v1::{Node, Pod};
use k8s_openapi::jiff::Timestamp;
use k8s_openapi::serde::de::DeserializeOwned;
use kybernetra::catalog::Resource;
use kybernetra::cluster::{Access, ClusterId, EndpointId, Identity, Origin, Restriction, Revision};
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput, ExecRequest};
use kybernetra::health::has_health;
use kybernetra::logs::{Container, LogEnd, LogEvent, LogRequest};
use kybernetra::manifest::{ApplyError, DraftError, Manifest, Reviewed};
use kybernetra::session::{Failure, WatchUpdate};
use kybernetra::topology::{ObjectRef, Snapshot, TopologyError};
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::nodes::{count_pods, with_pod_counts};
use super::status::RowSource;
use super::table::watch_table;
use super::watch::{RESTART_DELAY, forward_latest, restarting, stamped};
use super::{CONFIG_TEXT, classify, discover, is_auth_failure};
use super::{KUBECONFIG_TEXT, contexts, load};
use crate::policy::Policy;
#[cfg(unix)]
use crate::settings::state_dir;
use crate::settings::{Store, UNREAD_SETTINGS_TEXT, UNSAVED_TEXT};

/// The least time from the opening of a watch to the next.
const WATCH_PAUSE: Duration = Duration::from_secs(1);
const EXPIRED_TEXT: &str =
    "the credential plugin's client certificate has expired; reconnect with Cmd-R";

const INTERACTIVE_TEXT: &str =
    "this context's credential plugin needs an interactive sign-in, which is not supported";
use crate::{Backend, Connector, ContextEntry, Discovery, Source, Timed, UNKNOWN_TEXT};

/// Credential-plugin marker files that are live right now.
type Markers = Arc<Mutex<Vec<PathBuf>>>;

/// The Tokio runtime kube runs on, kept off the UI thread.
pub struct Io {
    runtime: Mutex<Option<Runtime>>,
    handle: Handle,
    markers: Markers,
}

impl Io {
    pub fn new() -> io::Result<Self> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("kybernetra-io")
            .enable_all()
            .build()?;
        let handle = runtime.handle().clone();
        Ok(Self {
            runtime: Mutex::new(Some(runtime)),
            handle,
            markers: Markers::default(),
        })
    }

    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }

    /// Stops the runtime without waiting. Safe to call more than once.
    ///
    /// Running plugins are told to stop here: the process may exit before the
    /// dropped tasks delete their marker files, and a plugin's wrapper only
    /// stops it once the file is gone.
    pub fn shutdown(&self) {
        for marker in self
            .markers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
        {
            let _ = std::fs::remove_file(marker);
        }
        let runtime = self
            .runtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(runtime) = runtime {
            runtime.shutdown_background();
        }
    }

    pub fn is_shut_down(&self) -> bool {
        self.runtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    }
}

impl Drop for Io {
    fn drop(&mut self) {
        self.shutdown(); // never `Runtime::drop`, which waits for blocking tasks
    }
}

/// A spawned task that is aborted when this future is dropped, so cancelling
/// a view releases its request. A blocking task that already started cannot
/// be stopped; dropping then only discards its result.
pub struct AbortOnDrop<T>(JoinHandle<T>);

impl<T: Send + 'static> AbortOnDrop<T> {
    pub fn spawn(runtime: &Handle, future: impl Future<Output = T> + Send + 'static) -> Self {
        Self(runtime.spawn(future))
    }
}

impl<T> AbortOnDrop<T> {
    pub fn from_handle(handle: JoinHandle<T>) -> Self {
        Self(handle)
    }
}

impl<T> Future for AbortOnDrop<T> {
    type Output = Result<T, Failure>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0)
            .poll(cx)
            .map(|joined| joined.map_err(failure_of))
    }
}

/// A task that did not finish: cancelled, or it panicked, which is a bug and
/// must not look like a cancellation.
fn failure_of(err: tokio::task::JoinError) -> Failure {
    if err.is_panic() {
        Failure::Disconnected("internal error".into())
    } else {
        Failure::Disconnected("request cancelled".into())
    }
}

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Counts one request in `active_requests` while it lives.
struct Active(Arc<AtomicUsize>);

impl Active {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count.clone())
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct KubeBackend {
    client: Client,
    runtime: Handle,
    active: Arc<AtomicUsize>,
    /// `Err` when this connection cannot say how it reaches the cluster.
    endpoint: Result<EndpointId, &'static str>,
    store: Option<Store>,
    origin: Option<Origin>,
    /// The first `Known` identity read for this connection.
    identity: Arc<OnceLock<Identity>>,
    #[cfg(unix)]
    _plugin_lifetime: Option<PluginLifetime>,
}

impl KubeBackend {
    /// A bare client cannot say how it reaches the cluster.
    pub fn new(client: Client, runtime: Handle) -> Self {
        Self {
            client,
            runtime,
            active: Arc::default(),
            endpoint: Err(UNKNOWN_TEXT),
            store: None,
            origin: None,
            identity: Arc::default(),
            #[cfg(unix)]
            _plugin_lifetime: None,
        }
    }

    /// A backend that knows its cluster and endpoint, for tests whose server is
    /// plain HTTP. Takes only a `Known` identity: `Unclear` is never cached.
    #[cfg(feature = "test-support")]
    pub fn with_identity(
        client: Client,
        runtime: Handle,
        cluster: ClusterId,
        endpoint: EndpointId,
        store: Store,
        origin: Option<Origin>,
    ) -> Self {
        let mut backend = Self::new(client, runtime);
        backend.endpoint = Ok(endpoint.clone());
        backend.store = Some(store);
        backend.origin = origin;
        let _ = backend.identity.set(Identity::Known { cluster, endpoint });
        backend
    }

    /// The connection's identity: the cached `Known` one, or a fresh read.
    /// Only a `Known` answer is kept.
    fn identity_future(&self) -> BoxFuture<'static, Identity> {
        if let Some(known) = self.identity.get() {
            return future::ready(known.clone()).boxed();
        }
        let endpoint = match &self.endpoint {
            Ok(endpoint) => endpoint.clone(),
            Err(text) => return future::ready(Identity::Unclear(text)).boxed(),
        };
        let client = self.client.clone();
        let active = Active::new(&self.active);
        let task = AbortOnDrop::spawn(&self.runtime, async move {
            let _active = active;
            super::identity::identity(&client, &endpoint).await
        });
        let cache = self.identity.clone();
        async move {
            let identity = task
                .await
                .unwrap_or(Identity::Unclear(super::identity::UNREAD_TEXT));
            if matches!(identity, Identity::Known { .. }) {
                let _ = cache.set(identity.clone());
            }
            identity
        }
        .boxed()
    }

    /// The policy for this connection, once its identity is read.
    fn policy_future(&self) -> Option<BoxFuture<'static, Policy>> {
        let store = self.store.clone()?;
        let origin = self.origin.clone();
        let identity = self.identity_future();
        Some(
            async move {
                let identity = identity.await;
                Policy::new(store, origin, identity)
            }
            .boxed(),
        )
    }
}

/// Runs `work` on the blocking pool, after the connection's identity is read.
async fn on_blocking<T: Send + 'static>(
    runtime: Handle,
    policy: Option<BoxFuture<'static, Policy>>,
    work: impl FnOnce(Policy) -> T + Send + 'static,
    no_store: T,
    failed: T,
) -> T {
    let Some(policy) = policy else {
        return no_store;
    };
    let policy = policy.await;
    let task = AbortOnDrop::spawn(&runtime, async move {
        tokio::task::spawn_blocking(move || work(policy)).await
    });
    match task.await {
        Ok(Ok(value)) => value,
        _ => failed,
    }
}

impl KubeBackend {
    /// The client for one watch, which opens it no more often than once in
    /// [`WATCH_PAUSE`]. kube-runtime opens one that ended again at once, so a
    /// proxy that ends each would be asked without pause.
    fn paced(&self) -> Client {
        let client = self.client.clone();
        let namespace = client.default_namespace().to_string();
        let mut next = Instant::now();
        let paced = tower::service_fn(move |request: Request<Body>| {
            let query = request.uri().query().unwrap_or_default();
            let at = query
                .split('&')
                .any(|param| param == "watch=true")
                .then(|| {
                    let at = next.max(Instant::now());
                    next = at + WATCH_PAUSE;
                    at
                });
            let client = client.clone();
            async move {
                if let Some(at) = at {
                    tokio::time::sleep_until(at).await;
                }
                client.send(request).await
            }
        });
        let _runtime = self.runtime.enter(); // `Client::new` starts a task
        Client::new(paced, namespace)
    }

    fn watch_rows<K>(&self, api: Api<K>, action: String) -> BoxStream<'static, Timed>
    where
        K: RowSource
            + ::kube::Resource<DynamicType = ()>
            + Clone
            + Debug
            + DeserializeOwned
            + Send
            + Sync
            + 'static,
    {
        self.forward(timed(rows_of(api, action)))
    }

    /// Whatever is watched, only its rows leave the runtime.
    fn forward(
        &self,
        updates: impl Stream<Item = Timed> + Send + 'static,
    ) -> BoxStream<'static, Timed> {
        let (tx, mut rx) = mpsc::channel(1);
        let expires = *self.client.valid_until();
        let active = Active::new(&self.active);
        self.runtime.spawn(async move {
            let _active = active;
            let updates = updates.map(move |timed| match timed.update {
                WatchUpdate::Failed(failure) => {
                    WatchUpdate::Failed(unless_expired(failure, expires)).into()
                }
                _ => timed,
            });
            forward_latest(Box::pin(updates), tx).await;
        });
        // Dropping this stream drops `rx`, which ends the task above.
        stream::poll_fn(move |cx| rx.poll_recv(cx)).boxed()
    }
}

/// `updates` as they come from the watch, by this machine's clock.
fn timed(updates: impl Stream<Item = WatchUpdate> + Send) -> impl Stream<Item = Timed> + Send {
    stamped(updates, || Timestamp::now().as_second())
}

impl Backend for KubeBackend {
    fn namespace(&self) -> Option<String> {
        // A context without one, or with an empty one, means `default`.
        let namespace = self.client.default_namespace();
        Some(if namespace.is_empty() {
            "default".into()
        } else {
            namespace.into()
        })
    }

    fn identity(&self) -> BoxFuture<'static, Identity> {
        self.identity_future()
    }

    fn access(&self) -> BoxFuture<'static, Access> {
        let runtime = self.runtime.clone();
        let policy = self.policy_future();
        async move {
            on_blocking(
                runtime,
                policy,
                |policy| policy.access(),
                Access::Restricted(Restriction::Unclear(UNKNOWN_TEXT)),
                Access::Restricted(Restriction::Settings(UNREAD_SETTINGS_TEXT)),
            )
            .await
        }
        .boxed()
    }

    fn production(&self) -> BoxFuture<'static, bool> {
        let runtime = self.runtime.clone();
        // Uses the identity `access` read: a refused one is not kept, and
        // asking again would double the wait and the request.
        let policy = self.identity.get().and_then(|_| self.policy_future());
        async move {
            on_blocking(
                runtime,
                policy,
                |policy| policy.production(),
                false,
                false,
            )
            .await
        }
        .boxed()
    }

    fn set_production(&self, on: bool) -> BoxFuture<'static, Result<(), &'static str>> {
        let runtime = self.runtime.clone();
        let policy = self.policy_future();
        async move {
            on_blocking(
                runtime,
                policy,
                move |policy| policy.set_production(on),
                Err(UNKNOWN_TEXT),
                Err(UNSAVED_TEXT),
            )
            .await
        }
        .boxed()
    }

    fn hold_read_only(&self) -> bool {
        let Some(store) = &self.store else {
            return false;
        };
        let Some(Identity::Known { cluster, .. }) = self.identity.get() else {
            return false;
        };
        store.hold_read_only(cluster);
        true
    }

    fn save_read_only(&self) -> BoxFuture<'static, Result<(), &'static str>> {
        let runtime = self.runtime.clone();
        let policy = self.policy_future();
        async move {
            on_blocking(
                runtime,
                policy,
                |policy| policy.save_read_only(),
                Err(UNSAVED_TEXT),
                Err(UNSAVED_TEXT),
            )
            .await
        }
        .boxed()
    }

    fn turn_read_only_off(
        &self,
        seen: Option<Revision>,
    ) -> BoxFuture<'static, Result<Access, &'static str>> {
        let runtime = self.runtime.clone();
        let policy = self.policy_future();
        async move {
            let restricted = Access::Restricted(Restriction::Unclear(UNKNOWN_TEXT));
            on_blocking(
                runtime,
                policy,
                move |policy| policy.turn_read_only_off(seen),
                Ok(restricted),
                Err(UNSAVED_TEXT),
            )
            .await
        }
        .boxed()
    }

    fn confirm_cluster(&self, from: ClusterId) -> BoxFuture<'static, Result<Access, &'static str>> {
        let runtime = self.runtime.clone();
        let policy = self.policy_future();
        async move {
            let restricted = Access::Restricted(Restriction::Unclear(UNKNOWN_TEXT));
            on_blocking(
                runtime,
                policy,
                move |policy| policy.confirm_cluster(from),
                Ok(restricted),
                Err(UNSAVED_TEXT),
            )
            .await
        }
        .boxed()
    }

    fn confirm_endpoint(&self) -> BoxFuture<'static, Result<Access, &'static str>> {
        let runtime = self.runtime.clone();
        let policy = self.policy_future();
        async move {
            let restricted = Access::Restricted(Restriction::Unclear(UNKNOWN_TEXT));
            on_blocking(
                runtime,
                policy,
                |policy| policy.confirm_endpoint(),
                Ok(restricted),
                Err(UNSAVED_TEXT),
            )
            .await
        }
        .boxed()
    }

    fn discover(&self) -> BoxFuture<'static, Result<Discovery, Failure>> {
        let client = self.client.clone();
        let active = Active::new(&self.active);
        let task = AbortOnDrop::spawn(&self.runtime, async move {
            let _active = active;
            discover(&client).await
        });
        async move { task.await? }.boxed()
    }

    fn watch_timed(
        &self,
        resource: &Resource,
        namespace: Option<&str>,
    ) -> BoxStream<'static, Timed> {
        let action = match namespace {
            Some(ns) if resource.namespaced => format!("list {} in {ns}", resource.plural),
            None if resource.namespaced => format!("list {} in all namespaces", resource.plural),
            _ => format!("list {}", resource.plural),
        };
        // Everything else is watched as the server prints it: a table of Secrets
        // must not download their contents.
        let client = self.paced();
        match resource.kind.as_str() {
            _ if !has_health(resource) => {
                let api = metadata_api(client.clone(), resource, namespace);
                let make = move || watch_table(client.clone(), api.clone());
                self.forward(timed(restarting(make, action, RESTART_DELAY)))
            }
            "Deployment" => self.watch_rows(typed_api::<Deployment>(client, namespace), action),
            "Node" => {
                let rows = timed(rows_of(Api::<Node>::all(client), action));
                let client = self.client.clone();
                self.forward(with_pod_counts(rows.boxed(), move || {
                    count_pods(client.clone())
                }))
            }
            "ReplicaSet" => self.watch_rows(typed_api::<ReplicaSet>(client, namespace), action),
            _ => self.watch_rows(typed_api::<Pod>(client, namespace), action),
        }
    }

    fn topology(
        &self,
        source: ObjectRef,
        catalog: Arc<[Resource]>,
    ) -> BoxFuture<'static, Result<Snapshot, TopologyError>> {
        let client = self.client.clone();
        let expires = *client.valid_until();
        let active = Active::new(&self.active);
        let task = AbortOnDrop::spawn(&self.runtime, async move {
            let _active = active;
            super::topology::read(&client, source, &catalog)
                .await
                .map_err(|error| expired_error(error, expires))
        });
        async move { task.await.map_err(TopologyError::Failure)? }.boxed()
    }

    fn containers(&self, pod: ObjectRef) -> BoxFuture<'static, Result<Vec<Container>, LogEnd>> {
        let client = self.client.clone();
        let expires = *client.valid_until();
        let active = Active::new(&self.active);
        let task = AbortOnDrop::spawn(&self.runtime, async move {
            let _active = active;
            super::logs::containers(&client, &pod)
                .await
                .map_err(|end| expired_end(end, expires))
        });
        async move { task.await.map_err(LogEnd::Failed)? }.boxed()
    }

    fn manifest(&self, object: ObjectRef) -> BoxFuture<'static, Result<Manifest, TopologyError>> {
        let client = self.client.clone();
        let expires = *client.valid_until();
        let active = Active::new(&self.active);
        let task = AbortOnDrop::spawn(&self.runtime, async move {
            let _active = active;
            super::manifest::manifest(&client, &object)
                .await
                .map_err(|error| expired_error(error, expires))
        });
        async move { task.await.map_err(TopologyError::Failure)? }.boxed()
    }

    fn dry_run(
        &self,
        object: ObjectRef,
        base: Manifest,
        draft: String,
    ) -> BoxFuture<'static, Result<Reviewed, DraftError>> {
        let Some(policy) = self.policy_future() else {
            let access = Access::Restricted(Restriction::Unclear(UNKNOWN_TEXT));
            return future::ready(Err(DraftError::ReadOnly(access))).boxed();
        };
        let client = self.client.clone();
        let expires = *client.valid_until();
        let active = Active::new(&self.active);
        let runtime = self.runtime.clone();
        async move {
            let policy = policy.await;
            let task = AbortOnDrop::spawn(&runtime, async move {
                let _active = active;
                let revision = match policy.writable() {
                    Ok(revision) => revision,
                    Err(access) => return Err(DraftError::ReadOnly(access)),
                };
                let review =
                    super::manifest::dry_run(&client, &object, &base, &draft, &policy, &revision)
                        .await
                        .map_err(|error| expired_draft(error, expires))?;
                if let Err(access) = policy.still(&revision) {
                    return Err(DraftError::ReadOnly(access));
                }
                Ok(Reviewed { review, revision })
            });
            match task.await {
                Ok(result) => result,
                Err(failure) => Err(DraftError::from(failure)),
            }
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
        let Some(policy) = self.policy_future() else {
            let access = Access::Restricted(Restriction::Unclear(UNKNOWN_TEXT));
            return future::ready(Err(ApplyError::Draft(DraftError::ReadOnly(access)))).boxed();
        };
        let client = self.client.clone();
        let expires = *client.valid_until();
        let active = Active::new(&self.active);
        let runtime = self.runtime.clone();
        async move {
            let policy = policy.await;
            let task = AbortOnDrop::spawn(&runtime, async move {
                let _active = active;
                if let Err(access) = policy.still(&revision) {
                    return Err(ApplyError::Draft(DraftError::ReadOnly(access)));
                }
                super::manifest::apply(&client, &object, &base, &draft, &policy, &revision)
                    .await
                    .map_err(|error| match error {
                        ApplyError::Draft(error) => expired_draft(error, expires).into(),
                        ApplyError::Lost { why, now } => ApplyError::Lost {
                            why: expired_draft(why, expires),
                            now,
                        },
                    })
            });
            match task.await {
                Ok(result) => result,
                // The task itself broke off, wherever it was.
                Err(failure) => Err(ApplyError::Lost {
                    why: failure.into(),
                    now: None,
                }),
            }
        }
        .boxed()
    }

    fn logs(&self, request: LogRequest) -> BoxStream<'static, LogEvent> {
        let client = self.client.clone();
        let expires = *client.valid_until();
        let (tx, mut rx) = mpsc::channel(1);
        let active = Active::new(&self.active);
        self.runtime.spawn(async move {
            let _active = active;
            super::logs::follow(client, request, tx).await;
        });
        // Dropping this stream drops `rx`, which ends the task above.
        stream::poll_fn(move |cx| rx.poll_recv(cx))
            .map(move |event| match event {
                LogEvent::Ended(end) => LogEvent::Ended(expired_end(end, expires)),
                lines => lines,
            })
            .boxed()
    }

    fn exec(
        &self,
        request: ExecRequest,
        revision: Revision,
        input: futures::channel::mpsc::Receiver<ExecInput>,
    ) -> BoxStream<'static, ExecEvent> {
        let client = self.client.clone();
        let expires = *client.valid_until();
        let (tx, mut rx) = mpsc::channel(1);
        let active = Active::new(&self.active);
        let policy = self.policy_future();
        self.runtime.spawn(async move {
            let _active = active;
            match policy {
                Some(policy) => {
                    let policy = policy.await;
                    super::exec::run(client, request, revision, input, tx, policy).await;
                }
                None => {
                    let access = Access::Restricted(Restriction::Unclear(UNKNOWN_TEXT));
                    let _ = tx.send(ExecEvent::Ended(ExecEnd::ReadOnly(access))).await;
                }
            }
        });
        // Dropping this stream drops `rx`, which ends the task above.
        stream::poll_fn(move |cx| rx.poll_recv(cx))
            .map(move |event| match event {
                ExecEvent::Ended(ExecEnd::Failed(failure)) => {
                    ExecEvent::Ended(ExecEnd::Failed(unless_expired(failure, expires)))
                }
                event => event,
            })
            .boxed()
    }

    fn active_requests(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }
}

fn metadata_api(
    client: Client,
    resource: &Resource,
    namespace: Option<&str>,
) -> Api<PartialObjectMeta<DynamicObject>> {
    let gvk = GroupVersionKind::gvk(&resource.group, &resource.version, &resource.kind);
    let kind = ApiResource::from_gvk_with_plural(&gvk, &resource.plural);
    match namespace {
        Some(ns) if resource.namespaced => Api::namespaced_with(client, ns, &kind),
        _ => Api::all_with(client, &kind),
    }
}

fn typed_api<K>(client: Client, namespace: Option<&str>) -> Api<K>
where
    K: ::kube::Resource<DynamicType = (), Scope = NamespaceResourceScope>,
{
    match namespace {
        Some(ns) => Api::namespaced(client, ns),
        None => Api::all(client),
    }
}

fn rows_of<K>(api: Api<K>, action: String) -> impl Stream<Item = WatchUpdate> + Send + 'static
where
    K: RowSource
        + ::kube::Resource<DynamicType = ()>
        + Clone
        + Debug
        + DeserializeOwned
        + Send
        + Sync
        + 'static,
{
    #[cfg(feature = "baseline")]
    let marks = super::baseline::list_marks::<K>(&super::baseline::RECORDER);
    restarting(
        move || {
            let events = watcher(api.clone(), watch_config(true));
            #[cfg(feature = "baseline")]
            let events = {
                let mut marks = marks();
                events.inspect(move |event| marks.see(event))
            };
            events.boxed()
        },
        action,
        RESTART_DELAY,
    )
}

/// kube refreshes a plugin's token but never its client certificate, and
/// leaves `valid_until` for the caller to check. Past it, a lost connection
/// cannot be opened again with this client, which only a new connect replaces.
fn unless_expired(failure: Failure, expires: Option<Timestamp>) -> Failure {
    match failure {
        Failure::Disconnected(_) if expires.is_some_and(|at| at <= Timestamp::now()) => {
            Failure::Unauthorized(EXPIRED_TEXT.into())
        }
        other => other,
    }
}

/// [`expired_error`] for a draft.
fn expired_draft(error: DraftError, expires: Option<Timestamp>) -> DraftError {
    match error {
        DraftError::Read(error) => expired_error(error, expires).into(),
        other => other,
    }
}

fn expired_error(error: TopologyError, expires: Option<Timestamp>) -> TopologyError {
    match error {
        TopologyError::Failure(failure) => unless_expired(failure, expires).into(),
        other => other,
    }
}

fn expired_end(end: LogEnd, expires: Option<Timestamp>) -> LogEnd {
    match end {
        LogEnd::Failed(failure) => LogEnd::Failed(unless_expired(failure, expires)),
        other => other,
    }
}

/// Every (re)start lists with a quorum read: the first snapshot decides
/// whether an open object still exists, so it must not come from a lagging
/// watch cache. This is kube-runtime's default; it is pinned here because a
/// changed default would silently show "Missing" for live objects.
/// Whole objects are large, so a slow connection gets fewer of them at a time:
/// one page must arrive before the list is given up.
pub(super) fn watch_config(whole: bool) -> watcher::Config {
    watcher::Config::default()
        .list_semantic(ListSemantic::MostRecent)
        .page_size(if whole { 100 } else { 500 })
}

/// Builds clients for the contexts of one kubeconfig.
pub struct KubeConnector {
    kubeconfig: Kubeconfig,
    runtime: Handle,
    /// Where credential-plugin marker files live; `None` is the per-user default.
    #[cfg_attr(not(unix), allow(dead_code))]
    plugin_dir: Option<PathBuf>,
    connect_timeout: Duration,
    /// The files `kubeconfig` came from, read again on every connect. `None`
    /// keeps using `kubeconfig` as given.
    paths: Option<Vec<PathBuf>>,
    /// Each listed context's defining kubeconfig file.
    origins: BTreeMap<String, PathBuf>,
    #[cfg_attr(not(unix), allow(dead_code))]
    markers: Markers,
}

/// The longest one plugin run may take, both while connecting and on a later
/// token refresh, which would otherwise leave a process behind for every
/// retried request.
const PLUGIN_SECONDS: u64 = 30;
/// The longest a connect may take, mostly a credential plugin: kube runs it
/// three times to build one client, four behind an `https` proxy. One that never
/// answers (it waits on a terminal or a browser) would leave "Loading…" up for
/// good; dropping the connect also stops the plugin.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(4 * PLUGIN_SECONDS);
const CONNECT_TIMEOUT_TEXT: &str =
    "connecting timed out; a credential plugin may be waiting for input";
const PROXY_TEXT: &str = "the proxy from the kubeconfig or HTTPS_PROXY is not supported; \
     use an http or https proxy";
const CHANGED_TEXT: &str = "the kubeconfig now points this context at another cluster or server, \
     or changes its proxy or TLS settings, as recreating a local cluster does; restart to connect \
     to it";
const MOVED_FILE_TEXT: &str =
    "another kubeconfig file now defines this context; restart to connect to it";

impl KubeConnector {
    pub fn new(kubeconfig: Kubeconfig, runtime: Handle) -> Self {
        Self {
            kubeconfig,
            runtime,
            plugin_dir: None,
            connect_timeout: CONNECT_TIMEOUT,
            paths: None,
            origins: BTreeMap::new(),
            markers: Markers::default(),
        }
    }

    /// Reads `paths` again on every connect, so renewed credentials are seen,
    /// and lets `io` stop running plugins when it shuts down.
    pub(super) fn reloading(
        mut self,
        paths: Vec<PathBuf>,
        origins: BTreeMap<String, PathBuf>,
        io: &Io,
    ) -> Self {
        self.paths = Some(paths);
        self.origins = origins;
        self.markers = io.markers.clone();
        self
    }

    /// The kubeconfig file that defined `context` when the contexts were listed.
    pub fn origin(&self, context: &str) -> Option<Origin> {
        self.origins.get(context).map(|file| Origin {
            file: file.clone(),
            context: context.into(),
        })
    }

    /// Replaces [`CONNECT_TIMEOUT`].
    #[must_use]
    pub fn with_connect_timeout(mut self, limit: Duration) -> Self {
        self.connect_timeout = limit;
        self
    }

    /// Keeps credential-plugin marker files in `dir`, so tests leave the
    /// user's own folder alone.
    #[must_use]
    pub fn with_plugin_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.plugin_dir = Some(dir.into());
        self
    }

    fn open(
        &self,
        entry: &ContextEntry,
        store: Store,
    ) -> BoxFuture<'static, Result<KubeBackend, Failure>> {
        if entry.source != Source::Kubeconfig {
            return future::ready(Err(Failure::Config(CONFIG_TEXT.into()))).boxed();
        }
        let listed = self.kubeconfig.clone();
        let paths = self.paths.clone();
        let origin_file = self.origins.get(&entry.name).cloned();
        let origin = self.origin(&entry.name);
        let entry = entry.clone();
        let runtime = self.runtime.clone();
        let plugin_dir = self.plugin_dir.clone();
        let markers = self.markers.clone();
        let limit = self.connect_timeout;
        let task = AbortOnDrop::spawn(&self.runtime, async move {
            let kubeconfig = match paths {
                Some(paths) => reload(&paths, &entry, &listed, origin_file.as_ref())?,
                None => listed,
            };
            let mut backend =
                build(kubeconfig, entry.name, runtime, plugin_dir, markers, limit).await?;
            backend.store = Some(store);
            backend.origin = origin;
            Ok(backend)
        });
        async move { task.await? }.boxed()
    }
}

impl Connector for KubeConnector {
    fn connect(
        &self,
        entry: &ContextEntry,
        store: Store,
    ) -> BoxFuture<'static, Result<Arc<dyn Backend>, Failure>> {
        let opened = self.open(entry, store);
        async move { Ok(Arc::new(opened.await?) as Arc<dyn Backend>) }.boxed()
    }
}

/// The files as they are now. A context that now reaches another cluster than
/// the one `listed` at startup is refused: what the user chose it by would be
/// wrong. kubeadm and k3s give every cluster the same names, so [`endpoint`] is
/// compared too.
fn reload(
    paths: &[PathBuf],
    entry: &ContextEntry,
    listed: &Kubeconfig,
    origin: Option<&PathBuf>,
) -> Result<Kubeconfig, Failure> {
    let (fresh, origins) = load(paths)?.ok_or_else(|| Failure::Config(KUBECONFIG_TEXT.into()))?;
    let same = contexts(&fresh)
        .iter()
        .any(|now| now.name == entry.name && now.cluster == entry.cluster);
    if !same || endpoint(&fresh, &entry.cluster) != endpoint(listed, &entry.cluster) {
        return Err(Failure::Config(CHANGED_TEXT.into()));
    }
    if origins.get(&entry.name) != origin {
        return Err(Failure::Config(MOVED_FILE_TEXT.into()));
    }
    Ok(fresh)
}

/// Which API server a cluster entry reaches, by which route, and how it is
/// verified. A proxy URL can carry a password: compare it, never show it.
// shortcut: a CA file rewritten at the same path is not noticed.
fn endpoint<'a>(config: &'a Kubeconfig, name: &str) -> Option<([Option<&'a str>; 5], bool)> {
    let cluster = config.clusters.iter().find(|named| named.name == name)?;
    let cluster = cluster.cluster.as_ref()?;
    let text = [
        cluster.server.as_deref(),
        cluster.certificate_authority.as_deref(),
        cluster.certificate_authority_data.as_deref(),
        cluster.tls_server_name.as_deref(),
        cluster.proxy_url.as_deref(),
    ];
    Some((text, cluster.insecure_skip_tls_verify.unwrap_or(false)))
}

// kube owns the child and reuses this command for refresh. Only positional
// arguments carry kubeconfig values. Bash -p ignores startup files and functions.
// Check before launch and while running so a delayed wrapper cannot miss cancellation.
#[cfg(unix)]
const RUN_PLUGIN: &str = r#"
[[ -f "$0" && ! -L "$0" ]] || exit 1
limit=$1
shift
SECONDS=0
set -m
(exec -- "$@") &
child=$!
while kill -0 %1 2>/dev/null; do
    if [[ ! -f "$0" || -L "$0" ]] || ((SECONDS > limit)); then
        kill -KILL %1 2>/dev/null
        wait "$child"
        exit 1
    fi
    /bin/sleep 0.05
done
wait "$child"
"#;

#[cfg(unix)]
const PLUGIN_DIR_TEXT: &str = "the Kybernetra plugin folder could not be created or written";

const AUTH_PROVIDER_TEXT: &str = "an auth-provider that runs a command (cmd-path) is not supported; use an exec credential plugin";

#[cfg(unix)]
const SHELL: &str = "/bin/bash";
#[cfg(unix)]
const SHELL_TEXT: &str = "credential plugins need /bin/bash, which this system does not have";

/// Reroutes the plugin through [`RUN_PLUGIN`] run by `shell`, so a cancelled
/// connect can stop it. The returned guard must outlive the plugin.
#[cfg(unix)]
fn wrap_plugin(
    exec: &mut ::kube::config::ExecConfig,
    shell: &str,
    dir: &std::path::Path,
) -> Result<PluginLifetime, Failure> {
    // Without the shell the plugin would fail with the generic sign-in text.
    if !std::path::Path::new(shell).is_file() {
        return Err(Failure::Config(SHELL_TEXT.into()));
    }
    let Some(command) = exec.command.replace(shell.into()) else {
        return Err(Failure::Unauthorized(super::UNAUTHORIZED_TEXT.into()));
    };
    let folder = || Failure::Config(PLUGIN_DIR_TEXT.into());
    let lifetime = PluginLifetime::new(dir).map_err(|_| folder())?;
    let path = lifetime.path().to_str().ok_or_else(folder)?;
    let mut args = vec![
        "-p".into(),
        "-c".into(),
        RUN_PLUGIN.into(),
        path.into(),
        PLUGIN_SECONDS.to_string(),
        command,
    ];
    args.extend(exec.args.take().unwrap_or_default());
    exec.args = Some(args);
    Ok(lifetime)
}

// Keep the empty file outside $TMPDIR so periodic cleanup cannot cancel a live session.
// It stays locked while held, so a later start can tell the files an exited app
// left behind from those of another running one.
#[cfg(unix)]
struct PluginLifetime {
    file: tempfile::NamedTempFile,
    markers: Markers,
}

#[cfg(unix)]
fn default_plugin_dir() -> std::io::Result<std::path::PathBuf> {
    Ok(state_dir()?.join("plugins"))
}

#[cfg(unix)]
impl PluginLifetime {
    fn new(dir: &std::path::Path) -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        sweep(dir);
        let file = tempfile::NamedTempFile::new_in(dir)?;
        // shortcut: a sweep by another app between create and lock could remove
        // this file; the connect then fails once and a retry works.
        file.as_file().lock()?;
        Ok(Self {
            file,
            markers: Markers::default(),
        })
    }

    /// Lists the file in `markers` while it lives.
    fn tracked(mut self, markers: Markers) -> Self {
        markers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(self.path().to_owned());
        self.markers = markers;
        self
    }

    fn path(&self) -> &std::path::Path {
        self.file.path()
    }
}

#[cfg(unix)]
impl Drop for PluginLifetime {
    fn drop(&mut self) {
        let path = self.file.path();
        self.markers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|marker| marker != path);
    }
}

/// Removes marker files nobody holds: an app that quit or crashed leaves its
/// file behind, and removing it also stops a plugin its wrapper still runs.
#[cfg(unix)]
fn sweep(dir: &std::path::Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        // A link or directory is not ours; `is_file` here does not follow links.
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        if std::fs::File::open(&path).is_ok_and(|file| file.try_lock().is_ok()) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Why no client could be built. Nothing has been sent to the API server, so
/// apart from the credentials the cause is in the configuration.
fn client_failure(err: &::kube::Error, took: Duration) -> Failure {
    match err {
        // Only one plugin run can fail the build: the first, or the second
        // behind an `https` proxy. So a failure this late is taken to mean a run
        // was stopped at its limit.
        e if is_auth_failure(e) && took >= Duration::from_secs(PLUGIN_SECONDS) => {
            Failure::Disconnected(CONNECT_TIMEOUT_TEXT.into())
        }
        e if is_auth_failure(e) => classify(e, "connect to the cluster"),
        ::kube::Error::ProxyProtocolDisabled { .. }
        | ::kube::Error::ProxyProtocolUnsupported { .. } => Failure::Config(PROXY_TEXT.into()),
        _ => Failure::Config(CONFIG_TEXT.into()),
    }
}

async fn build(
    kubeconfig: Kubeconfig,
    name: String,
    runtime: Handle,
    plugin_dir: Option<PathBuf>,
    markers: Markers,
    limit: Duration,
) -> Result<KubeBackend, Failure> {
    let options = KubeConfigOptions {
        context: Some(name),
        ..KubeConfigOptions::default()
    };
    // The kubeconfig error can quote the file, so only a fixed text is kept.
    let mut config = Config::from_custom_kubeconfig(kubeconfig, &options)
        .await
        .map_err(|_| Failure::Config(CONFIG_TEXT.into()))?;
    // Let discovery and watcher observe 429/503/504 immediately instead of
    // retrying silently inside the client layer. `restarting` waits between
    // starts itself, so the UI can show the stale banner right away.
    config.default_retry = false;
    // A desktop app has no terminal to prompt in. Any other mode hands the
    // plugin our stderr, where it could print tokens or device codes.
    #[cfg(unix)]
    let mut lifetime = None;
    if let Some(exec) = config.auth_info.exec.as_mut() {
        // `Always` means the plugin cannot work without a user: Kubernetes
        // says to fail without running it.
        if exec.interactive_mode == Some(ExecInteractiveMode::Always) {
            return Err(Failure::Unauthorized(INTERACTIVE_TEXT.into()));
        }
        exec.interactive_mode = Some(ExecInteractiveMode::Never);
        #[cfg(unix)]
        {
            let dir = match plugin_dir {
                Some(dir) => dir,
                None => {
                    default_plugin_dir().map_err(|_| Failure::Config(PLUGIN_DIR_TEXT.into()))?
                }
            };
            lifetime = Some(wrap_plugin(exec, SHELL, &dir)?.tracked(markers));
        }
    }
    // The legacy gcp provider runs `cmd-path` through kube with no way to wrap
    // or stop it; kubectl dropped it in 1.26. An exec plugin does the same job.
    if config
        .auth_info
        .auth_provider
        .as_ref()
        .is_some_and(|provider| provider.config.contains_key("cmd-path"))
    {
        return Err(Failure::Config(AUTH_PROVIDER_TEXT.into()));
    }
    // CA data with no certificate in it would trust nothing, and every request
    // would then fail as if the network had. Unused when nothing is verified.
    if !config.accept_invalid_certs && config.root_cert.as_ref().is_some_and(Vec::is_empty) {
        return Err(Failure::Config(CONFIG_TEXT.into()));
    }
    let endpoint = super::identity::endpoint(&config);
    // The cancellable task owns the file while kube blocks on the plugin.
    // On a timeout `lifetime` is dropped below, which stops a stuck plugin.
    let started = tokio::time::Instant::now();
    let connecting =
        AbortOnDrop::from_handle(runtime.spawn_blocking(move || Client::try_from(config)));
    let client = tokio::time::timeout(limit, connecting)
        .await
        .map_err(|_| Failure::Disconnected(CONNECT_TIMEOUT_TEXT.into()))??
        .map_err(|e| client_failure(&e, started.elapsed()))?;
    let mut backend = KubeBackend::new(client, runtime);
    backend.endpoint = endpoint;
    #[cfg(unix)]
    let backend = KubeBackend {
        _plugin_lifetime: lifetime,
        ..backend
    };
    Ok(backend)
}

#[cfg(test)]
mod watch_config_tests {
    #[test]
    fn a_plugin_stopped_at_its_limit_is_reported_as_a_timeout() {
        let failed = ::kube::Error::Auth(::kube::client::AuthError::AuthExecStart(
            std::io::ErrorKind::Other.into(),
        ));
        let limit = std::time::Duration::from_secs(super::PLUGIN_SECONDS);
        assert_eq!(
            super::client_failure(&failed, limit),
            super::Failure::Disconnected(super::CONNECT_TIMEOUT_TEXT.into())
        );
        // A plugin that says no in time is a failed sign-in.
        assert!(matches!(
            super::client_failure(&failed, limit / 2),
            super::Failure::Unauthorized(_)
        ));
    }

    /// kube runs the plugin up to four times to build one client, so anything
    /// less cuts off a plugin that is still within its own limit.
    #[cfg(unix)]
    #[test]
    fn a_connect_has_time_for_four_full_plugin_runs() {
        assert_eq!(super::PLUGIN_SECONDS, 30);
        assert!(super::CONNECT_TIMEOUT.as_secs() >= 4 * super::PLUGIN_SECONDS);
    }

    #[test]
    fn the_first_list_of_a_watch_is_a_quorum_read() {
        assert_eq!(
            super::watch_config(true).list_semantic,
            super::ListSemantic::MostRecent
        );
    }
}

#[cfg(test)]
mod abort_tests {
    use super::*;

    #[tokio::test]
    async fn a_panicking_task_is_an_internal_error_not_a_cancellation() {
        let handle = Handle::current();
        let panicked = AbortOnDrop::spawn(&handle, async { panic!("boom") }).await;
        let result: Result<(), Failure> = panicked;
        assert_eq!(result, Err(Failure::Disconnected("internal error".into())));

        let pending = tokio::spawn(std::future::pending::<()>());
        pending.abort();
        let cancelled = AbortOnDrop::from_handle(pending).await;
        assert_eq!(
            cancelled,
            Err(Failure::Disconnected("request cancelled".into()))
        );
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use http::Response;
    use kybernetra::cluster::ClusterId;
    use serde_json::json;

    /// Synthetic self-signed CA certificates; their keys are not kept.
    const CA_ONE: &str = "-----BEGIN CERTIFICATE-----
MIIDCDCCAfCgAwIBAgIUd36/j347YATtJRgli0JLKdAjuXUwDQYJKoZIhvcNAQEL
BQAwIzEhMB8GA1UEAwwYa3liZXJuZXRyYS1zeW50aGV0aWMtb25lMCAXDTI3MDEw
MTE0MDU0NFoYDzIxMjYxMjA4MTQwNTQ0WjAjMSEwHwYDVQQDDBhreWJlcm5ldHJh
LXN5bnRoZXRpYy1vbmUwggEiMA0GCSqGSIb3DQEBAQUAA4IBDwAwggEKAoIBAQC4
N6g+seUi3sPbZlWs4b7RzHNWTK4sTtm4xMGn+nYzplQIx8AN3G9+6mMryXzH6iwN
PU8SL1R62npCXpFjfuu2sFqs5fOqILkPurpYrgtZtbgytDHgFolcEdg+fasR5nol
JErvdlm3mp7g3DsqdF9GEGUhWgHtBzqDiohF2oqSQmaOVxLU+a8V+1N0UD45RO+J
OdcADnLHuDBWP+04DLIr/aGq+YCPrM01EgOHLqnqsWBMvoX416uxrFHVHYuUzgcG
Ri95HFfJKzCzZ1S1J8VBAGpPO3nuF8t7rd98dsXusoXoI5mLHUPxzp4tNGhXqdjZ
Uaz6FinOoONMTlnWYkrbAgMBAAGjMjAwMB0GA1UdDgQWBBS6P0R7k/cjsm73LDjj
4rIcqPALvTAPBgNVHRMBAf8EBTADAQH/MA0GCSqGSIb3DQEBCwUAA4IBAQB6lOhk
Mhaa4HSec4l4XKHrguMORY9I/h4fkWChnS2OWA5dtmy3ecI+0l4rd3RmL7oIbm3w
lHfjacZARgQd3iZh78vVLSwrHCcGqpptBdEe/nvTgRSL1pAIcI7Px/AEcL+U7QOi
5E+Sasym0pm4EAd/itEP+0lI4Craea2D4sK29icpgGkdHJHzaFkUkqgNKoP4GkZC
0DMol4SJwx1tD/CiFyhz+HJNnHcGpdKGbC2xtlRd7cCOtokcBQWiWeHhjwsYGG9z
EW1CXB6C1mW3Sg3JlIGU5WZi4mE4jGCYb22h5JROXKqPZfIqWb64eEW46ndrsLtc
b9/ysWY+xNBSZokL
-----END CERTIFICATE-----
";
    const CA_TWO: &str = "-----BEGIN CERTIFICATE-----
MIIDCDCCAfCgAwIBAgIUTs/irZ6PxpvIj7+SAo9Wto41bOEwDQYJKoZIhvcNAQEL
BQAwIzEhMB8GA1UEAwwYa3liZXJuZXRyYS1zeW50aGV0aWMtdHdvMCAXDTI3MDEw
MTE0MDU0NFoYDzIxMjYxMjA4MTQwNTQ0WjAjMSEwHwYDVQQDDBhreWJlcm5ldHJh
LXN5bnRoZXRpYy10d28wggEiMA0GCSqGSIb3DQEBAQUAA4IBDwAwggEKAoIBAQCr
4Jv4eDV8Q5NJYSNVF4FRYSHis5+vfrb0ITrg1M6dgXk3js4uux+0dZ+vhJZQkwx9
NWXTzO7GUawaDtqQNweNVGGg4t9Ov83iREbGkyO6NNt/D3KAQ6TvTj9RItT76phn
Qd9G4ASf/ExCoIa8SAFtZhxSW4pVN72iWlhA1skBZ84Gea2BFzgFbd+YZmy/2xJl
ueXS4vYnGlmK6kJxVyVBWY11iCHRAqq/OscTV40Sucg/5zjjvwR+O5/zc63Exjc2
MgrGxzc+21tJnsW4EYDoNyKCGw8iEKunLJ3MNNnlZPy33eBM8qG5RILZB7hC1aFQ
HkRxUHpTEYilF4vHMEBrAgMBAAGjMjAwMB0GA1UdDgQWBBTHsjR1UREntLBlYShV
p4mPDkfNjjAPBgNVHRMBAf8EBTADAQH/MA0GCSqGSIb3DQEBCwUAA4IBAQBUYxKQ
vWHYfoexuVlEjn7HIJGrSXXXrAjjojriP4s0Q8NNiOvLQ+2kIp4hBuctlriu6B4Z
P+vot+mdgKV3ITNb/oc3xhOvk+nExmmXSYACnLKffON5DAlubl7z6LEY3bw2nScg
s52CdCmSW94Xkf4uyIDtwGv5SGteM5TKhuvliIG5wwv4p4l3L/BiQgfdeASVouye
0SLQzmD1f2ItQmmyTkp1KItvaE91mpkBmj9/w6BzbkfeMvuIiUO7T29/Ul6rvdEL
SkAIcTNEUSJ5KQ59qfmm7cFQ83Z4btz4DyV8yejumvVhCdHbKnwGGrNspka69hUd
/IzA5dgwsMP+4jBz
-----END CERTIFICATE-----
";

    async fn backend_of(kubeconfig: Kubeconfig, context: &str, runtime: &Handle) -> KubeBackend {
        build(
            kubeconfig,
            context.into(),
            runtime.clone(),
            None,
            Markers::default(),
            CONNECT_TIMEOUT,
        )
        .await
        .expect("backend builds")
    }

    #[test]
    fn a_connection_keeps_the_origin_of_its_context() {
        let dir = tempfile::tempdir().expect("scratch dir");
        let path = dir.path().join("kubeconfig");
        std::fs::write(
            &path,
            "apiVersion: v1\nkind: Config\ncurrent-context: ctx\n\
             clusters:\n- name: c\n  cluster:\n    server: https://127.0.0.1:1\n\
             users:\n- name: u\n  user: {token: synthetic}\n\
             contexts:\n- name: ctx\n  context: {cluster: c, user: u}\n",
        )
        .expect("write kubeconfig");
        let io = Io::new().expect("runtime");
        let (entries, connector) = crate::kube::from_paths(vec![path], &io)
            .expect("kubeconfig loads")
            .expect("a context");
        let backend = io
            .handle()
            .block_on(connector.open(&entries[0], Store::temp()))
            .expect("backend opens");
        assert_eq!(backend.origin, connector.origin("ctx"));
    }

    #[tokio::test]
    async fn a_reconnect_sees_a_ca_file_rewritten_in_place() {
        let dir = tempfile::tempdir().expect("scratch dir");
        let ca = dir.path().join("ca.crt");
        std::fs::write(&ca, CA_ONE).expect("write first CA");
        let path = dir.path().join("kubeconfig");
        let yaml = format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: ctx\n\
             clusters:\n- name: c\n  cluster:\n    server: https://127.0.0.1:1\n    \
             certificate-authority: {}\n\
             users:\n- name: u\n  user: {{}}\n\
             contexts:\n- name: ctx\n  context: {{cluster: c, user: u}}\n",
            ca.display()
        );
        std::fs::write(&path, yaml).expect("write kubeconfig");
        let (listed, origins) = load(std::slice::from_ref(&path)).unwrap().unwrap();
        let entry = contexts(&listed)
            .into_iter()
            .find(|entry| entry.name == "ctx")
            .expect("context listed");
        let runtime = Handle::current();

        let first = reload(
            std::slice::from_ref(&path),
            &entry,
            &listed,
            origins.get("ctx"),
        )
        .expect("first reload");
        let before = backend_of(first, &entry.name, &runtime).await;
        std::fs::write(&ca, CA_TWO).expect("rewrite CA in place");
        let second = reload(
            std::slice::from_ref(&path),
            &entry,
            &listed,
            origins.get("ctx"),
        )
        .expect("second reload");
        let after = backend_of(second, &entry.name, &runtime).await;

        let before = before.endpoint.expect("first endpoint");
        let after = after.endpoint.expect("second endpoint");
        assert_ne!(before, after);
    }

    #[tokio::test]
    async fn contexts_of_one_server_share_its_endpoint() {
        let one = Kubeconfig::from_yaml(
            "apiVersion: v1\nkind: Config\n\
             clusters:\n- name: alpha\n  cluster:\n    server: https://api.example:6443\n\
             - name: beta\n  cluster:\n    server: https://api.example:6443\n\
             users:\n- name: one\n  user: {token: a}\n- name: two\n  user: {token: b}\n\
             contexts:\n- name: ctx-a\n  context: {cluster: alpha, user: one, namespace: payments}\n\
             - name: ctx-b\n  context: {cluster: beta, user: two, namespace: default}\n",
        )
        .expect("fixture parses");
        let other = Kubeconfig::from_yaml(
            "apiVersion: v1\nkind: Config\n\
             clusters:\n- name: alpha\n  cluster:\n    server: https://other.example:6443\n\
             users:\n- name: one\n  user: {token: a}\n\
             contexts:\n- name: ctx-a\n  context: {cluster: alpha, user: one}\n",
        )
        .expect("fixture parses");
        let runtime = Handle::current();

        let a = backend_of(one.clone(), "ctx-a", &runtime).await.endpoint;
        let b = backend_of(one, "ctx-b", &runtime).await.endpoint;
        let moved = backend_of(other, "ctx-a", &runtime).await.endpoint;

        assert!(a.is_ok(), "endpoint must be known: {a:?}");
        assert_eq!(a, b);
        assert!(moved.is_ok(), "endpoint must be known: {moved:?}");
        assert_ne!(a, moved);
    }

    fn metadata_response(name: &str, uid: &str) -> Response<Body> {
        let body = json!({
            "kind": "PartialObjectMetadata",
            "apiVersion": "meta.k8s.io/v1",
            "metadata": {"name": name, "uid": uid},
        });
        Response::builder()
            .status(200)
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap()
    }

    #[tokio::test]
    async fn dropping_identity_cancels_the_request() {
        let (service, mut handle) = tower_test::mock::pair::<Request<Body>, Response<Body>>();
        let client = Client::new(service, "default");
        let mut backend = KubeBackend::new(client, Handle::current());
        let endpoint = EndpointId::new("sha256:synthetic");
        backend.endpoint = Ok(endpoint.clone());
        assert_eq!(backend.active_requests(), 0);

        let pending = backend.identity();
        let (request, send) = handle.next_request().await.expect("request arrives");
        assert_eq!(request.method(), "GET");
        assert_eq!(request.uri().path(), "/api/v1/namespaces/kube-system");
        assert_eq!(backend.active_requests(), 1);
        drop(pending);
        drop(send);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while backend.active_requests() != 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "cancelled identity request stayed active"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), handle.next_request())
                .await
                .is_err(),
            "a second request must not arrive after cancellation"
        );

        let answered = backend.identity();
        let (_request, send) = handle.next_request().await.expect("second request");
        send.send_response(metadata_response("kube-system", "uid-1"));
        assert_eq!(
            answered.await,
            Identity::Known {
                cluster: ClusterId::new("uid-1"),
                endpoint,
            }
        );
        assert_eq!(backend.active_requests(), 0);
    }
}

#[cfg(all(test, unix))]
mod wrapper_tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_plugin_folder_stays_where_it_was() {
        let home = std::env::home_dir().unwrap();
        assert_eq!(
            default_plugin_dir().unwrap(),
            home.join("Library/Application Support/kybernetra/plugins")
        );
    }

    fn wrapped(path: &std::path::Path, script: &str) -> std::process::Child {
        wrapped_for(path, PLUGIN_SECONDS, script)
    }

    fn wrapped_for(path: &std::path::Path, seconds: u64, script: &str) -> std::process::Child {
        Command::new("/bin/bash")
            .args(["-p", "-c", RUN_PLUGIN])
            .arg(path)
            .arg(seconds.to_string())
            .args(["/bin/sh", "-c", script])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("bash starts")
    }

    #[test]
    fn a_wrapper_starting_after_cancellation_never_runs_the_plugin() {
        let dir = dir();
        let lifetime = PluginLifetime::new(dir.path()).unwrap();
        let path = lifetime.path().to_path_buf();
        drop(lifetime);
        assert!(!path.exists(), "cancellation must survive cleanup");
        let out = wrapped(&path, "printf started").wait_with_output().unwrap();
        assert!(out.stdout.is_empty());
        assert!(!out.status.success());
    }

    #[test]
    fn a_system_without_the_shell_gets_a_clear_failure() {
        let dir = dir();
        let mut exec = ::kube::config::ExecConfig {
            command: Some("aws".into()),
            ..Default::default()
        };
        let result = wrap_plugin(&mut exec, "/nonexistent/bash", dir.path());
        assert!(matches!(&result, Err(Failure::Config(text)) if text == SHELL_TEXT));
        assert_eq!(
            exec.command.as_deref(),
            Some("aws"),
            "the plugin is left alone"
        );

        assert!(wrap_plugin(&mut exec, SHELL, dir.path()).is_ok());
        assert_eq!(exec.command.as_deref(), Some(SHELL));
    }

    #[test]
    fn dropping_the_lifetime_does_not_follow_a_replacement_link() {
        let dir = dir();
        let lifetime = PluginLifetime::new(dir.path()).unwrap();
        let path = lifetime.path().to_owned();
        std::fs::remove_file(&path).unwrap();
        let target = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(target.path(), b"unchanged").unwrap();
        std::os::unix::fs::symlink(target.path(), &path).unwrap();
        drop(lifetime);
        assert_eq!(std::fs::read(target.path()).unwrap(), b"unchanged");
    }

    #[test]
    fn a_live_session_survives_temporary_directory_cleanup() {
        let dir = dir();
        let lifetime = PluginLifetime::new(dir.path()).unwrap();
        assert!(
            !default_plugin_dir()
                .unwrap()
                .starts_with(std::env::temp_dir())
        );
        let out = wrapped(lifetime.path(), "printf done")
            .wait_with_output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"done");
    }

    #[test]
    fn dropping_the_lifetime_kills_a_running_plugin() {
        let dir = dir();
        use std::io::Read as _;
        let lifetime = PluginLifetime::new(dir.path()).unwrap();
        let mut child = wrapped(lifetime.path(), "printf x; sleep 5");
        child.stdout.take().unwrap().read_exact(&mut [0]).unwrap();
        let start = Instant::now();
        drop(lifetime);
        assert!(!child.wait().unwrap().success());
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_plugin_that_runs_too_long_is_killed() {
        let dir = dir();
        let lifetime = PluginLifetime::new(dir.path()).unwrap();
        let start = Instant::now();
        let out = wrapped_for(lifetime.path(), 1, "sleep 30; printf late")
            .wait_with_output()
            .unwrap();
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_start_removes_files_no_app_holds_and_keeps_live_ones() {
        let dir = dir();
        let live = PluginLifetime::new(dir.path()).unwrap();
        let left_behind = dir.path().join("left-behind");
        std::fs::write(&left_behind, b"").unwrap();
        let target = tempfile::NamedTempFile::new().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(target.path(), &link).unwrap();

        let _next = PluginLifetime::new(dir.path()).unwrap();

        assert!(!left_behind.exists(), "an unheld file is removed");
        assert!(live.path().exists(), "a held file is kept");
        assert!(
            link.is_symlink() && target.path().exists(),
            "links are left alone"
        );
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    use http::Response;
    use k8s_openapi::serde_json::json;
    use kybernetra::catalog::Resource;
    use kybernetra::cluster::{
        Access, ClusterId, EndpointId, Identity, Origin, Restriction, Revision,
    };
    use kybernetra::exec::{ExecEnd, ExecEvent, ExecRequest};
    use kybernetra::manifest::{ApplyError, DraftError, Manifest};
    use kybernetra::topology::ObjectRef;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::kube::REFUSED_TEXT;
    use crate::settings::Store;

    fn object() -> ObjectRef {
        ObjectRef {
            resource: Resource {
                group: String::new(),
                version: "v1".into(),
                kind: "ConfigMap".into(),
                singular: "configmap".into(),
                plural: "configmaps".into(),
                short_names: vec![],
                namespaced: true,
            },
            namespace: "ns".into(),
            name: "one".into(),
            uid: "u1".into(),
        }
    }

    fn live() -> k8s_openapi::serde_json::Value {
        json!({"apiVersion": "v1", "kind": "ConfigMap",
            "metadata": {"name": "one", "namespace": "ns", "uid": "u1", "resourceVersion": "1"},
            "data": {"a": "one"}})
    }

    fn json_response(status: u16, body: &k8s_openapi::serde_json::Value) -> Response<Body> {
        Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Body::from(k8s_openapi::serde_json::to_vec(body).unwrap()))
            .unwrap()
    }

    fn forbidden() -> Response<Body> {
        json_response(
            403,
            &json!({"kind": "Status", "apiVersion": "v1", "metadata": {},
                "status": "Failure", "message": "SENTINEL", "reason": "Forbidden", "code": 403}),
        )
    }

    fn metadata(uid: &str) -> Response<Body> {
        json_response(
            200,
            &json!({"kind": "PartialObjectMetadata", "apiVersion": "meta.k8s.io/v1",
                "metadata": {"name": "kube-system", "uid": uid}}),
        )
    }

    fn backend_over(client: Client, store: Store, origin: Option<Origin>) -> KubeBackend {
        let mut backend = KubeBackend::new(client, Handle::current());
        backend.endpoint = Ok(EndpointId::new("sha256:synthetic"));
        backend.store = Some(store);
        backend.origin = origin;
        backend
    }

    fn known() -> Identity {
        Identity::Known {
            cluster: ClusterId::new("uid-a"),
            endpoint: EndpointId::new("sha256:synthetic"),
        }
    }

    fn draft_base() -> Manifest {
        Manifest {
            text: String::new(),
            masked: None,
        }
    }

    #[tokio::test]
    async fn an_identity_that_is_refused_sends_only_the_identity_get() {
        let (service, mut handle) = tower_test::mock::pair::<Request<Body>, Response<Body>>();
        let client = Client::new(service, "default");
        let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let record = seen.clone();
        tokio::spawn(async move {
            while let Some((request, send)) = handle.next_request().await {
                record.lock().unwrap().push((
                    request.method().to_string(),
                    request.uri().path().to_string(),
                ));
                send.send_response(forbidden());
            }
        });
        let backend = backend_over(client, Store::temp(), None);
        let refused = Access::Restricted(Restriction::Unclear(REFUSED_TEXT));
        assert_eq!(backend.access().await, refused);
        assert!(!backend.production().await);
        assert_eq!(
            backend.dry_run(object(), draft_base(), String::new()).await,
            Err(DraftError::ReadOnly(refused.clone()))
        );
        assert_eq!(
            backend
                .apply(object(), draft_base(), String::new(), Revision::new("rev"))
                .await,
            Err(ApplyError::Draft(DraftError::ReadOnly(refused.clone())))
        );
        let (_keys, receiver) = futures::channel::mpsc::channel(4);
        let mut events = backend.exec(
            ExecRequest {
                pod: object(),
                container: "app".into(),
            },
            Revision::new("rev"),
            receiver,
        );
        assert_eq!(
            events.next().await,
            Some(ExecEvent::Ended(ExecEnd::ReadOnly(refused)))
        );

        let seen = seen.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                (
                    "GET".to_string(),
                    "/api/v1/namespaces/kube-system".to_string()
                );
                4
            ]
        );
    }

    #[tokio::test]
    async fn two_contexts_on_one_cluster_only_the_one_allowed_writes() {
        let store = Store::temp();
        let identity = known();
        assert!(matches!(
            store.turn_read_only_off(None, None, &identity),
            Ok(Access::Writable(_))
        ));
        let a = Origin {
            file: std::env::temp_dir().join("kybernetra-policy-a.yaml"),
            context: "a".into(),
        };
        let b = Origin {
            file: std::env::temp_dir().join("kybernetra-policy-b.yaml"),
            context: "b".into(),
        };
        assert!(matches!(
            store.access(Some(&a), &identity),
            Access::Writable(_)
        ));
        assert!(matches!(
            store.access(Some(&b), &identity),
            Access::Writable(_)
        ));

        let (service_a, mut handle_a) = tower_test::mock::pair::<Request<Body>, Response<Body>>();
        let client_a = Client::new(service_a, "default");
        let calls_a = Arc::new(AtomicUsize::new(0));
        let count_a = calls_a.clone();
        tokio::spawn(async move {
            while let Some((_request, send)) = handle_a.next_request().await {
                count_a.fetch_add(1, Ordering::SeqCst);
                send.send_response(forbidden());
            }
        });

        let (service_b, mut handle_b) = tower_test::mock::pair::<Request<Body>, Response<Body>>();
        let client_b = Client::new(service_b, "default");
        let calls_b = Arc::new(AtomicUsize::new(0));
        let count_b = calls_b.clone();
        tokio::spawn(async move {
            while let Some((request, send)) = handle_b.next_request().await {
                count_b.fetch_add(1, Ordering::SeqCst);
                let path = request.uri().path().to_string();
                if path == "/api/v1/namespaces/kube-system" {
                    send.send_response(metadata("uid-a"));
                } else if request.method() == "GET" {
                    send.send_response(json_response(200, &live()));
                } else {
                    let bytes = http_body_util::BodyExt::collect(request.into_body())
                        .await
                        .unwrap()
                        .to_bytes();
                    let body: k8s_openapi::serde_json::Value =
                        k8s_openapi::serde_json::from_slice(&bytes).unwrap();
                    send.send_response(json_response(200, &body));
                }
            }
        });

        let a_backend = backend_over(client_a, store.clone(), Some(a));
        let b_backend = backend_over(client_b, store, Some(b));
        let refused = Access::Restricted(Restriction::Unclear(REFUSED_TEXT));
        assert_eq!(a_backend.access().await, refused);
        assert!(matches!(b_backend.access().await, Access::Writable(_)));

        assert_eq!(
            a_backend
                .dry_run(object(), draft_base(), String::new())
                .await,
            Err(DraftError::ReadOnly(refused))
        );
        assert_eq!(
            calls_a.load(Ordering::SeqCst),
            2,
            "only the two identity GETs of context a"
        );
        assert_eq!(calls_b.load(Ordering::SeqCst), 1, "the identity GET of b");

        let base = b_backend.manifest(object()).await.unwrap();
        let draft = base.text.replace("a: one", "a: two");
        let reviewed = b_backend
            .dry_run(object(), base, draft)
            .await
            .expect("the allowed context dry runs");
        assert!(reviewed.review.after.text.contains("a: two"));
        assert!(calls_b.load(Ordering::SeqCst) >= 4);
    }

    #[tokio::test]
    async fn retry_after_the_permission_was_granted_evaluates_the_policy_anew() {
        let store = Store::temp();
        let identity = known();
        let revision = match store.turn_read_only_off(None, None, &identity) {
            Ok(Access::Writable(revision)) => revision,
            other => panic!("expected writable, got {other:?}"),
        };
        let (service, mut handle) = tower_test::mock::pair::<Request<Body>, Response<Body>>();
        let client = Client::new(service, "default");
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        tokio::spawn(async move {
            while let Some((_request, send)) = handle.next_request().await {
                let n = count.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    send.send_response(forbidden());
                } else {
                    send.send_response(metadata("uid-a"));
                }
            }
        });
        let backend = backend_over(client, store, None);
        assert_eq!(
            backend.access().await,
            Access::Restricted(Restriction::Unclear(REFUSED_TEXT))
        );
        assert_eq!(backend.access().await, Access::Writable(revision));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
