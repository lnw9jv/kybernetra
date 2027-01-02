//! End-to-end tests of `from_paths` -> `Router` -> `KubeConnector` -> kube-rs
//! against the local loopback HTTP fixture in `support/http_fixture.rs`.
//!
//! Each test spawns itself as an isolated child process with proxy variables
//! scrubbed and `NO_PROXY=127.0.0.1,localhost` set, without mutating the parent
//! environment. A completion marker file written by the child guarantees the
//! `--exact` filter actually ran the scenario assertions.

#[path = "support/http_fixture.rs"]
mod http_fixture;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt;
use http_fixture::{CTX_A, CTX_B, CTX_FORBIDDEN, CTX_TOPO, CTX_UNAUTHORIZED, Fixture, HoldOutcome};
use kybernetra::catalog::Resource;
use kybernetra::cluster::Identity;
use kybernetra::logs::{LogEnd, LogEvent, LogRequest};
use kybernetra::session::{Failure, ListState, Row, Session, WatchUpdate};
use kybernetra::topology::{Branch, IssueKind, ObjectRef, Relation, TopologyError, resolve};
use kybernetra_cluster::kube::{self, Io, NO_TLS_TEXT, REQUEST_TIMEOUT};
use kybernetra_cluster::settings::Store;
use kybernetra_cluster::{Backend, Connector, ContextEntry, Router, mock};

const CHILD_ENV: &str = "KYB_HTTP_CHILD";
const DONE_ENV: &str = "KYB_HTTP_DONE";
const DIR_ENV: &str = "KYB_HTTP_DIR";
const CHILD_TIMEOUT: Duration = Duration::from_secs(30);
const WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const RECOVERY_TIMEOUT: Duration = Duration::from_secs(15);

struct ParentTempDir(PathBuf);

impl ParentTempDir {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("kyb-http-child-{}-{name}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("parent temp dir");
        Self(path)
    }

    fn done_file(&self) -> PathBuf {
        self.0.join("done")
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ParentTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

enum ChildOutcome {
    Exited(std::process::ExitStatus, std::process::Output),
    TimedOut,
}

fn spawn_child(test_name: &str, dir: &Path, done: &Path, timeout: Duration) -> ChildOutcome {
    let exe = std::env::current_exe().expect("current test binary");

    let mut cmd = Command::new(exe);
    cmd.arg("--exact")
        .arg(test_name)
        .arg("--nocapture")
        .env(CHILD_ENV, "1")
        .env(DONE_ENV, done)
        .env(DIR_ENV, dir)
        .env_remove("KUBECONFIG")
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("spawn isolated child test");
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait().expect("poll child") {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return ChildOutcome::TimedOut;
            }
            None => std::thread::sleep(Duration::from_millis(25)),
        }
    };

    let output = child.wait_with_output().expect("collect child output");
    ChildOutcome::Exited(status, output)
}

/// Runs `scenario` in an isolated child process with proxy variables cleared
/// on the child only, failing on timeout, nonzero exit, or missing completion
/// marker file.
fn run_scenario(test_name: &str, scenario: impl FnOnce()) {
    if std::env::var_os(CHILD_ENV).is_some() {
        scenario();
        let done = std::env::var_os(DONE_ENV).expect("child done marker path");
        fs::write(done, "ok").expect("write done marker");
        return;
    }

    let dir = ParentTempDir::new(test_name);
    let done = dir.done_file();

    match spawn_child(test_name, dir.path(), &done, CHILD_TIMEOUT) {
        ChildOutcome::TimedOut => {
            panic!("scenario {test_name} timed out after {CHILD_TIMEOUT:?}");
        }
        ChildOutcome::Exited(status, output) => {
            assert!(
                status.success(),
                "scenario {test_name} failed ({status}):\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            assert!(
                done.is_file(),
                "scenario {test_name} exited 0 without writing completion marker"
            );
        }
    }
}

fn load_router(kubeconfig: &Path, io: &Io) -> (Vec<ContextEntry>, Router) {
    let (_, demo) = mock::demo();
    let (entries, kube) = kube::from_paths(vec![kubeconfig.to_path_buf()], io)
        .expect("kubeconfig loaded")
        .expect("kubeconfig present");
    (entries, Router::new(demo, Some(kube)))
}

fn entry<'a>(entries: &'a [ContextEntry], name: &str) -> &'a ContextEntry {
    entries
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("missing context {name}"))
}

fn find_resource(catalog: &[Resource], plural: &str) -> Resource {
    catalog
        .iter()
        .find(|r| r.plural == plural)
        .cloned()
        .unwrap_or_else(|| panic!("missing resource {plural}"))
}

fn row_names(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|r| r.name.as_str()).collect()
}

async fn next_update(
    stream: &mut (impl StreamExt<Item = WatchUpdate> + Unpin),
    timeout: Duration,
    label: &str,
) -> WatchUpdate {
    tokio::time::timeout(timeout, stream.next())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {label}"))
        .unwrap_or_else(|| panic!("watch stream ended before {label}"))
}

async fn wait_for_snapshot(
    stream: &mut (impl StreamExt<Item = WatchUpdate> + Unpin),
    expected: &[&str],
    timeout: Duration,
) {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last = None;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!("timed out waiting for snapshot {expected:?}, last={last:?}");
        }
        match tokio::time::timeout(remaining, stream.next()).await {
            Ok(Some(WatchUpdate::Snapshot(rows))) if row_names(&rows) == expected => return,
            Ok(Some(other)) => last = Some(other),
            Ok(None) => panic!("watch ended before snapshot {expected:?}, last={last:?}"),
            Err(_) => panic!("timed out waiting for snapshot {expected:?}, last={last:?}"),
        }
    }
}

fn with_fixture(f: impl AsyncFnOnce(Fixture, Io)) {
    let io = Io::new().expect("kube Io runtime");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    rt.block_on(async {
        let fixture = match std::env::var_os(DIR_ENV) {
            Some(dir) => Fixture::start_in(Path::new(&dir))
                .await
                .expect("start fixture in parent dir"),
            None => Fixture::start().await.expect("start fixture"),
        };
        f(fixture, io).await;
    });
}

#[test]
fn no_requests_before_selection() {
    run_scenario("no_requests_before_selection", || {
        with_fixture(async |fixture, io| {
            let (entries, _router) = load_router(fixture.kubeconfig_path(), &io);
            assert!(entry(&entries, CTX_A).current);
            tokio::time::sleep(Duration::from_millis(150)).await;
            assert_eq!(
                fixture.total_requests(),
                0,
                "must not connect before selection:\n{}",
                fixture.status_report()
            );
            fixture.shutdown();
        });
    });
}

#[test]
fn discovery_lists_watches_and_cluster_scope() {
    run_scenario("discovery_lists_watches_and_cluster_scope", || {
        with_fixture(async |fixture, io| {
            let (entries, router) = load_router(fixture.kubeconfig_path(), &io);
            let backend_a = router
                .connect(entry(&entries, CTX_A), Store::temp())
                .await
                .expect("connect A");
            let catalog_a = backend_a.discover().await.expect("discover A").resources;

            let pods = find_resource(&catalog_a, "pods");
            let cms = find_resource(&catalog_a, "configmaps");
            let nodes = find_resource(&catalog_a, "nodes");
            let sw = find_resource(&catalog_a, "slowwidgets");
            assert_eq!(sw.group, "slow.example");
            assert_eq!(sw.short_names, ["sw"]);
            assert!(!nodes.namespaced);

            let mut pod_watch = backend_a.watch(&pods, Some("payments"));
            wait_for_snapshot(&mut pod_watch, &["checkout"], WAIT_TIMEOUT).await;

            let mut node_watch = backend_a.watch(&nodes, None);
            wait_for_snapshot(&mut node_watch, &["node-a-1"], WAIT_TIMEOUT).await;
            assert!(
                fixture.route_count(CTX_A, "/api/v1/nodes") >= 1,
                "cluster-scoped request must use /api/v1/nodes"
            );

            let mut cm_watch = backend_a.watch(&cms, Some("payments"));
            wait_for_snapshot(&mut cm_watch, &["baseline"], WAIT_TIMEOUT).await;
            assert!(
                fixture
                    .wait_for_watch(CTX_A, "configmaps", WAIT_TIMEOUT)
                    .await,
                "configmaps watch must be active before mutation"
            );

            assert!(fixture.add_probe());
            wait_for_snapshot(&mut cm_watch, &["baseline", "m2-probe"], WAIT_TIMEOUT).await;

            assert!(fixture.delete_probe());
            wait_for_snapshot(&mut cm_watch, &["baseline"], WAIT_TIMEOUT).await;

            assert!(
                fixture.unexpected_routes().is_empty(),
                "unexpected routes: {:?}",
                fixture.unexpected_routes()
            );
            drop(pod_watch);
            drop(node_watch);
            drop(cm_watch);
            fixture.shutdown();
        });
    });
}

#[test]
fn offline_503_stale_state_and_recovery() {
    run_scenario("offline_503_stale_state_and_recovery", || {
        with_fixture(async |fixture, io| {
            let (entries, router) = load_router(fixture.kubeconfig_path(), &io);
            let backend_a = router
                .connect(entry(&entries, CTX_A), Store::temp())
                .await
                .expect("connect A");
            let catalog_a = backend_a.discover().await.expect("discover A").resources;
            let cms = find_resource(&catalog_a, "configmaps");

            let mut session = Session::default();
            let t = session.choose_context(CTX_A, "payments");
            let first_list = session
                .apply_discovery(t, Ok(catalog_a.into()), Default::default())
                .expect("catalog accepted");
            let list_ticket = session.select(cms.clone()).unwrap_or(first_list);

            let mut cm_watch = backend_a.watch(&cms, Some("payments"));
            let initial = next_update(&mut cm_watch, WAIT_TIMEOUT, "initial baseline").await;
            assert!(session.apply_list(list_ticket, initial));
            match session.list() {
                ListState::Ready(rows) => assert_eq!(row_names(rows), ["baseline"]),
                other => panic!("expected baseline Ready, got {other:?}"),
            }
            assert!(
                fixture
                    .wait_for_watch(CTX_A, "configmaps", WAIT_TIMEOUT)
                    .await,
                "watch must be active before going offline"
            );

            // Offline arms HTTP 503 BEFORE cutting the active stream.
            fixture.offline();

            let mut saw_disconnected = false;
            let deadline = tokio::time::Instant::now() + WAIT_TIMEOUT;
            while !saw_disconnected {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "expected Disconnected after offline:\n{}",
                    fixture.status_report()
                );
                let update = match tokio::time::timeout(remaining, cm_watch.next()).await {
                    Ok(Some(update)) => update,
                    Ok(None) => panic!("watch stream ended:\n{}", fixture.status_report()),
                    Err(_) => panic!(
                        "timed out waiting for disconnect:\n{}",
                        fixture.status_report()
                    ),
                };
                if matches!(update, WatchUpdate::Failed(Failure::Disconnected(_))) {
                    assert!(session.apply_list(list_ticket, update));
                    saw_disconnected = true;
                }
            }
            assert!(
                fixture.wait_for_503(CTX_A, 1, WAIT_TIMEOUT).await,
                "expected at least one HTTP 503 while offline"
            );
            match session.list() {
                ListState::Disconnected { rows, .. } => assert_eq!(row_names(rows), ["baseline"]),
                other => panic!("expected Disconnected retaining baseline, got {other:?}"),
            }

            // Mutate while offline, then restore and require automatic recovery.
            assert!(fixture.add_probe());
            fixture.online();

            let deadline = tokio::time::Instant::now() + RECOVERY_TIMEOUT;
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "timed out waiting for recovered snapshot with m2-probe"
                );
                let update = next_update(&mut cm_watch, remaining, "recovery").await;
                if let WatchUpdate::Snapshot(ref rows) = update
                    && row_names(rows) == ["baseline", "m2-probe"]
                {
                    assert!(session.apply_list(list_ticket, update));
                    break;
                }
            }
            match session.list() {
                ListState::Ready(rows) => assert_eq!(row_names(rows), ["baseline", "m2-probe"]),
                other => panic!("expected Ready with both rows, got {other:?}"),
            }
            assert!(
                fixture
                    .wait_for_watch(CTX_A, "configmaps", WAIT_TIMEOUT)
                    .await,
                "watch should be active again after recovery"
            );
            assert!(
                fixture.unexpected_routes().is_empty(),
                "unexpected routes: {:?}",
                fixture.unexpected_routes()
            );
            drop(cm_watch);
            fixture.shutdown();
        });
    });
}

#[test]
fn empty_lists_unauthorized_retry_and_forbidden() {
    run_scenario("empty_lists_unauthorized_retry_and_forbidden", || {
        with_fixture(async |fixture, io| {
            let (entries, router) = load_router(fixture.kubeconfig_path(), &io);

            // B: empty ConfigMaps, orders-api pod, no slowwidgets.
            let backend_b = router
                .connect(entry(&entries, CTX_B), Store::temp())
                .await
                .expect("connect B");
            let catalog_b = backend_b.discover().await.expect("discover B").resources;
            assert!(
                !catalog_b.iter().any(|r| r.plural == "slowwidgets"),
                "B must not expose slowwidgets"
            );
            let mut b_cm =
                backend_b.watch(&find_resource(&catalog_b, "configmaps"), Some("orders"));
            wait_for_snapshot(&mut b_cm, &[], WAIT_TIMEOUT).await;
            let mut b_pods = backend_b.watch(&find_resource(&catalog_b, "pods"), Some("orders"));
            wait_for_snapshot(&mut b_pods, &["orders-api"], WAIT_TIMEOUT).await;
            drop(b_cm);
            drop(b_pods);

            // Unauthorized: 401 on discovery, then succeeds after auth-ok.
            let backend_u = router
                .connect(entry(&entries, CTX_UNAUTHORIZED), Store::temp())
                .await
                .expect("connect unauthorized");
            assert!(matches!(
                backend_u.discover().await,
                Err(Failure::Unauthorized(_))
            ));
            fixture.auth_ok();
            let catalog_u = backend_u
                .discover()
                .await
                .expect("discover after auth-ok")
                .resources;
            let mut u_pods = backend_u.watch(&find_resource(&catalog_u, "pods"), Some("default"));
            wait_for_snapshot(&mut u_pods, &["auth-probe"], WAIT_TIMEOUT).await;
            drop(u_pods);

            // Forbidden: discovery succeeds, Pods LIST returns 403.
            let backend_f = router
                .connect(entry(&entries, CTX_FORBIDDEN), Store::temp())
                .await
                .expect("connect forbidden");
            let catalog_f = backend_f
                .discover()
                .await
                .expect("discover forbidden")
                .resources;
            let mut f_pods = backend_f.watch(&find_resource(&catalog_f, "pods"), Some("default"));
            match next_update(&mut f_pods, WAIT_TIMEOUT, "forbidden pods").await {
                WatchUpdate::Failed(Failure::Forbidden(_)) => {}
                other => panic!("expected Forbidden for pods, got {other:?}"),
            }
            drop(f_pods);

            assert!(
                fixture.unexpected_routes().is_empty(),
                "unexpected routes: {:?}",
                fixture.unexpected_routes()
            );
            fixture.shutdown();
        });
    });
}

#[test]
fn hold_cancellation_and_b_isolation() {
    run_scenario("hold_cancellation_and_b_isolation", || {
        with_fixture(async |fixture, io| {
            let (entries, router) = load_router(fixture.kubeconfig_path(), &io);
            let backend_a = router
                .connect(entry(&entries, CTX_A), Store::temp())
                .await
                .expect("connect A");
            let backend_b = router
                .connect(entry(&entries, CTX_B), Store::temp())
                .await
                .expect("connect B");

            let hold_id = fixture.hold();
            let discovery_started = Instant::now();
            let a_fut = backend_a.discover();

            // `KubeBackend::discover` spawns on `io`'s runtime; dropping `a_fut`
            // aborts its task via `AbortOnDrop`.
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
            let waker_fut = tokio::spawn(async move {
                let _ = ready_tx.send(());
                a_fut.await
            });
            let _ = ready_rx.await;

            assert!(
                fixture.wait_for_hold_active(hold_id, WAIT_TIMEOUT).await,
                "A's held GET /api never became active"
            );

            // Switch to B and drop A's discovery future BEFORE releasing the gate.
            let b_task = tokio::spawn(async move {
                let catalog_b = backend_b.discover().await.expect("discover B").resources;
                (backend_b, catalog_b)
            });
            let active_at_drop = fixture
                .last_hold()
                .is_some_and(|h| h.id == hold_id && h.outcome == HoldOutcome::Active);
            let dropped_at = Instant::now();
            waker_fut.abort();
            let join_err = waker_fut
                .await
                .expect_err("A's discovery task must be cancelled");
            assert!(
                join_err.is_cancelled(),
                "expected cancelled join error, got {join_err}"
            );
            assert!(active_at_drop, "A's held GET /api must be active at drop");
            assert!(
                dropped_at < discovery_started + REQUEST_TIMEOUT,
                "A's future must be dropped before client discovery timeout"
            );

            // Wait for disconnect WITHOUT releasing the gate.
            let record = fixture
                .wait_for_hold_done(hold_id, Duration::from_secs(9))
                .await
                .expect("A's held GET /api never disconnected");
            let disconnected_at = record
                .disconnected_at
                .expect("disconnect timestamp must be recorded");
            let disc = disconnected_at.duration_since(record.received_at);
            assert_eq!(
                record.outcome,
                HoldOutcome::Cancelled,
                "expected cancelled within 7s, got {:?} (elapsed={disc:?})",
                record.outcome
            );
            assert!(
                disc <= Duration::from_secs(7),
                "A disconnected too late: {disc:?}"
            );
            assert!(
                disconnected_at >= dropped_at,
                "disconnect ({disconnected_at:?}) must follow drop ({dropped_at:?})"
            );
            assert!(
                disconnected_at < discovery_started + REQUEST_TIMEOUT,
                "disconnect must precede client discovery timeout"
            );

            let (backend_b, catalog_b) = b_task.await.expect("B discovery task");
            let b_after_a = fixture
                .last_hold()
                .and_then(|h| h.b_first_api_after)
                .expect("B's first GET /api relative to A must be recorded");
            assert!(
                b_after_a <= Duration::from_secs(5),
                "B's GET /api arrived too late: {b_after_a:?}"
            );

            // Release gate for cleanup; safe no-op after cancellation.
            assert!(!fixture.release(), "release after cancel must be a no-op");

            assert!(
                !catalog_b.iter().any(|r| r.plural == "slowwidgets"),
                "B must not expose slowwidgets"
            );
            let mut b_pods = backend_b.watch(&find_resource(&catalog_b, "pods"), Some("orders"));
            wait_for_snapshot(&mut b_pods, &["orders-api"], WAIT_TIMEOUT).await;
            drop(b_pods);

            assert!(
                fixture.unexpected_routes().is_empty(),
                "unexpected routes: {:?}",
                fixture.unexpected_routes()
            );
            fixture.shutdown();
        });
    });
}

#[test]
fn timeout_cleans_up_parent_owned_fixture_dir() {
    if std::env::var_os(CHILD_ENV).is_some() {
        with_fixture(async |fixture, _io| {
            let dir = std::env::var_os(DIR_ENV).expect("parent dir env");
            assert_eq!(fixture.temp_dir(), Path::new(&dir));
            assert!(fixture.kubeconfig_path().is_file());
            // Block until the parent kills this child on timeout.
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        return;
    }

    let dir_path = {
        let dir = ParentTempDir::new("timeout_cleanup");
        let path = dir.path().to_path_buf();
        let outcome = spawn_child(
            "timeout_cleans_up_parent_owned_fixture_dir",
            dir.path(),
            &dir.done_file(),
            Duration::from_secs(2),
        );
        assert!(
            matches!(outcome, ChildOutcome::TimedOut),
            "expected child timeout"
        );
        assert!(
            dir.path().join("kubeconfig").is_file(),
            "child should have written kubeconfig into parent-owned dir"
        );
        path
    };
    assert!(
        !dir_path.exists(),
        "parent drop must remove fixture dir even after child kill"
    );
}

// ---- M3.1 topology over loopback HTTP ---------------------------------------

type Topo = (Arc<dyn Backend>, Arc<[Resource]>);

const DEPLOYMENTS: &str = "/apis/apps/v1/namespaces/payments/deployments";
const REPLICASETS: &str = "/apis/apps/v1/namespaces/payments/replicasets";
const PODS: &str = "/api/v1/namespaces/payments/pods";
const CONFIGMAPS: &str = "/api/v1/namespaces/payments/configmaps";
const SERVICES: &str = "/api/v1/namespaces/payments/services";
const ENDPOINTSLICES: &str = "/apis/discovery.k8s.io/v1/namespaces/payments/endpointslices";
const EVENTS: &str = "/api/v1/namespaces/payments/events";
const POD_UID: &str = "uid-t-pod-abcde";

async fn connect_topology(fixture: &Fixture, io: &Io) -> Topo {
    let (entries, router) = load_router(fixture.kubeconfig_path(), io);
    let backend = router
        .connect(entry(&entries, CTX_TOPO), Store::temp())
        .await
        .expect("connect topology");
    let catalog = backend
        .discover()
        .await
        .expect("discover topology")
        .resources;
    (backend, catalog.into())
}

fn object(catalog: &[Resource], plural: &str, name: &str, uid: &str) -> ObjectRef {
    ObjectRef {
        resource: find_resource(catalog, plural),
        namespace: "payments".into(),
        name: name.into(),
        uid: uid.into(),
    }
}

async fn read(topo: &Topo, source: ObjectRef) -> Result<Vec<Branch>, TopologyError> {
    let snapshot = topo.0.topology(source, topo.1.clone()).await?;
    Ok(resolve(&snapshot))
}

fn first_link(branches: &[Branch], relation: Relation) -> ObjectRef {
    branches
        .iter()
        .find(|b| b.relation == relation)
        .and_then(|b| b.links.first())
        .unwrap_or_else(|| panic!("no {relation:?} link in {branches:?}"))
        .target
        .clone()
}

/// Every topology request since `mark`, oldest first.
fn since(fixture: &Fixture, mark: usize) -> Vec<String> {
    fixture.topology_trace().split_off(mark)
}

async fn watches_closed(fixture: &Fixture) {
    assert!(
        fixture
            .wait_topology(WAIT_TIMEOUT, |f| f.active_watches(CTX_TOPO, None) == 0)
            .await,
        "watches still open:\n{}",
        fixture.status_report()
    );
}

#[test]
fn checkout_topology_is_read_only() {
    run_scenario("checkout_topology_is_read_only", || {
        with_fixture(async |fixture, io| {
            let topo = connect_topology(&fixture, &io).await;

            // The table's own path: a watch of Deployments gives the row's UID.
            let deployments = find_resource(&topo.1, "deployments");
            let mut watch = topo.0.watch(&deployments, Some("payments"));
            let WatchUpdate::Snapshot(rows) = next_update(&mut watch, WAIT_TIMEOUT, "rows").await
            else {
                panic!("expected rows")
            };
            // The watch request follows the first snapshot; let it land and
            // close so only the topology reads come after the mark.
            assert!(
                fixture
                    .wait_for_watch(CTX_TOPO, "deployments", WAIT_TIMEOUT)
                    .await
            );
            drop(watch);
            watches_closed(&fixture).await;
            let source = ObjectRef {
                resource: deployments,
                namespace: "payments".into(),
                name: rows[0].name.clone(),
                uid: rows[0].uid.clone(),
            };
            let mark = fixture.topology_trace().len();

            let branches = read(&topo, source).await.expect("deployment");
            let replica_set = first_link(&branches, Relation::Owns);
            assert_eq!(replica_set.name, "checkout-7d9f");
            let branches = read(&topo, replica_set).await.expect("replicaset");
            let pod = first_link(&branches, Relation::Owns);
            assert_eq!(pod.name, "checkout-7d9f-abcde");
            let snapshot = topo.0.topology(pod, topo.1.clone()).await.expect("pod");
            let events: Vec<_> = snapshot.events.newest.iter().map(|e| &*e.name).collect();
            assert_eq!(
                events,
                [format!("checkout-7d9f-abcde.{POD_UID}")],
                "its own, not those of the Pod before it"
            );
            let branches = resolve(&snapshot);
            let config_map = first_link(&branches, Relation::Mounts);
            let service = first_link(&branches, Relation::SelectedBy);
            assert_eq!(
                (&*config_map.name, &*service.name),
                ("checkout-config", "checkout")
            );
            let branches = read(&topo, config_map).await.expect("configmap");
            assert!(branches.is_empty(), "a ConfigMap links to nothing yet");
            let branches = read(&topo, service).await.expect("service");
            let endpoint = first_link(&branches, Relation::Endpoints);
            assert_eq!(
                (&*endpoint.name, &*endpoint.uid),
                ("checkout-7d9f-abcde", POD_UID)
            );

            let trace = since(&fixture, mark);
            let expected = [
                format!("GET {DEPLOYMENTS}/checkout"), // selector, replicas and own status
                format!("LIST {REPLICASETS} [metadata]"),
                format!("LIST {PODS}"), // Deployment health
                format!("GET {REPLICASETS}/checkout-7d9f"), // selector and replicas
                format!("LIST {PODS} [metadata]"),
                format!("LIST {PODS}"),                    // ReplicaSet health
                format!("GET {PODS}/checkout-7d9f-abcde"), // the Pod as its whole object
                format!("GET {CONFIGMAPS}/checkout-config [metadata]"),
                format!("LIST {SERVICES}"), // selectors need the spec
                format!("GET {CONFIGMAPS}/checkout-config [metadata]"),
                format!("GET {SERVICES}/checkout [metadata]"),
                format!("LIST {ENDPOINTSLICES}"),
            ];
            // Events are read at the same time, so where they come among the
            // others is left open.
            let (events, relations): (Vec<_>, Vec<_>) =
                trace.iter().cloned().partition(|l| l.contains("/events"));
            assert_eq!(relations, expected, "every hop, in order");
            assert_eq!(events, vec![format!("LIST {EVENTS}"); 5], "once each");
            assert!(
                trace
                    .iter()
                    .all(|l| l.starts_with("GET ") || l.starts_with("LIST ")),
                "only reads: {trace:?}"
            );
            assert!(
                fixture.unexpected_routes().is_empty(),
                "unexpected routes: {:?}",
                fixture.unexpected_routes()
            );
            watches_closed(&fixture).await;
            fixture.shutdown();
        });
    });
}

#[test]
fn recreated_pod_rejects_old_uid() {
    run_scenario("recreated_pod_rejects_old_uid", || {
        with_fixture(async |fixture, io| {
            let topo = connect_topology(&fixture, &io).await;
            let old = object(&topo.1, "pods", "checkout-7d9f-abcde", POD_UID);
            read(&topo, old.clone()).await.expect("the Pod as listed");

            let new_uid = fixture.recreate_pod();
            let mark = fixture.topology_trace().len();
            let result = read(&topo, old).await;
            assert_eq!(result, Err(TopologyError::Replaced));
            assert_eq!(
                since(&fixture, mark),
                [format!("GET {PODS}/checkout-7d9f-abcde")],
                "no child is read for a Pod that is gone"
            );

            // The ReplicaSet now links the new Pod, and the old link is gone.
            let rs = object(
                &topo.1,
                "replicasets",
                "checkout-7d9f",
                "uid-t-rs-checkout-7d9f",
            );
            let branches = read(&topo, rs).await.expect("replicaset");
            let links: Vec<_> = branches[0]
                .links
                .iter()
                .map(|l| l.target.uid.clone())
                .collect();
            assert_eq!(links, std::slice::from_ref(&new_uid));
            let fresh = first_link(&branches, Relation::Owns);
            read(&topo, fresh)
                .await
                .expect("the replacement reads normally");
            watches_closed(&fixture).await;
            fixture.shutdown();
        });
    });
}

#[test]
fn denied_services_differ_from_none_and_keep_the_mounts() {
    run_scenario(
        "denied_services_differ_from_none_and_keep_the_mounts",
        || {
            with_fixture(async |fixture, io| {
                let topo = connect_topology(&fixture, &io).await;
                let pod = object(&topo.1, "pods", "checkout-7d9f-abcde", POD_UID);
                let before = read(&topo, pod.clone()).await.expect("pod");
                let selected = |b: &[Branch]| {
                    b.iter()
                        .find(|b| b.relation == Relation::SelectedBy)
                        .cloned()
                };
                assert_eq!(selected(&before).expect("branch").links.len(), 1);

                fixture.deny_services();
                let after = read(&topo, pod)
                    .await
                    .expect("a denied list is not a failure");
                let denied = selected(&after).expect("branch");
                assert!(denied.links.is_empty(), "no Service is shown");
                assert_eq!(
                    denied.issues.iter().map(|i| i.kind).collect::<Vec<_>>(),
                    [IssueKind::Forbidden],
                    "denied is not the same as empty"
                );
                assert_eq!(
                    first_link(&after, Relation::Mounts).name,
                    "checkout-config",
                    "the ConfigMap link survives"
                );
                fixture.shutdown();
            });
        },
    );
}

#[test]
fn a_held_pod_read_is_cancelled_when_dropped_and_leaves_nothing_behind() {
    run_scenario(
        "a_held_pod_read_is_cancelled_when_dropped_and_leaves_nothing_behind",
        || {
            with_fixture(async |fixture, io| {
                let topo = connect_topology(&fixture, &io).await;
                let pod = object(&topo.1, "pods", "checkout-7d9f-abcde", POD_UID);

                fixture.hold_pod_get();
                let (backend, catalog, source) = (topo.0.clone(), topo.1.clone(), pod.clone());
                let read_task =
                    tokio::spawn(async move { backend.topology(source, catalog).await });
                assert!(
                    fixture
                        .wait_topology(WAIT_TIMEOUT, |f| f.pod_gets_held() == 1)
                        .await,
                    "the read never reached the server"
                );

                // Switching away drops the future before the server answers.
                read_task.abort();
                assert!(read_task.await.expect_err("cancelled").is_cancelled());
                assert!(
                    fixture
                        .wait_topology(WAIT_TIMEOUT, |f| {
                            f.pod_gets_cancelled() == 1 && f.pod_gets_held() == 0
                        })
                        .await,
                    "the server still holds the request:\n{}",
                    fixture.status_report()
                );
                assert!(!fixture.release_pod_get(), "nothing is left to release");

                read(&topo, pod).await.expect("a later read is unaffected");
                watches_closed(&fixture).await;
                fixture.shutdown();
            });
        },
    );
}

#[test]
fn the_topology_trace_forgets_its_oldest_lines_instead_of_growing() {
    let mut trace = Vec::new();
    for i in 0..http_fixture::TRACE_LIMIT * 3 {
        http_fixture::push_trace(&mut trace, format!("GET /{i}"));
    }
    assert!(trace.len() <= http_fixture::TRACE_LIMIT, "{}", trace.len());
    assert_eq!(
        trace.last().map(String::as_str),
        Some(format!("GET /{}", http_fixture::TRACE_LIMIT * 3 - 1).as_str()),
        "the newest line is always kept"
    );
}

// ---- pod logs over loopback HTTP --------------------------------------------

/// Lines of `log` until one holds `wanted`, or the stream ends.
async fn lines_until(
    log: &mut (impl futures::Stream<Item = LogEvent> + Unpin),
    wanted: &str,
) -> (Vec<String>, Option<LogEnd>) {
    let mut lines = Vec::new();
    loop {
        let event = tokio::time::timeout(WAIT_TIMEOUT, log.next())
            .await
            .expect("a log event");
        match event {
            Some(LogEvent::Lines(more)) => {
                lines.extend(more);
                if lines.iter().any(|line| line.contains(wanted)) {
                    return (lines, None);
                }
            }
            Some(LogEvent::Ended(end)) => return (lines, Some(end)),
            None => return (lines, None),
        }
    }
}

#[test]
fn logs_stream_from_the_topology_pod_and_refuse_a_recreated_one() {
    let name = "logs_stream_from_the_topology_pod_and_refuse_a_recreated_one";
    run_scenario(name, || {
        with_fixture(async |fixture, io| {
            let topo = connect_topology(&fixture, &io).await;
            let pod = object(&topo.1, "pods", "checkout-7d9f-abcde", POD_UID);
            let containers = topo.0.containers(pod.clone()).await.expect("containers");
            assert_eq!(containers.len(), 1);
            assert_eq!(containers[0].restarts, 1);
            let request = |previous| LogRequest {
                pod: pod.clone(),
                container: "app".into(),
                previous,
            };

            // Lines keep coming over a real chunked response.
            let mut live = topo.0.logs(request(false));
            let (lines, end) = lines_until(&mut live, "tick 1").await;
            assert_eq!(end, None, "{lines:?}");
            assert!(lines.len() >= 3, "{lines:?}");
            assert_eq!(fixture.open_logs(), 1);
            drop(live);
            assert!(
                fixture
                    .wait_topology(WAIT_TIMEOUT, |f| f.open_logs() == 0)
                    .await,
                "the stream is still open"
            );

            let mut previous = topo.0.logs(request(true));
            let (lines, end) = lines_until(&mut previous, "no such line").await;
            assert_eq!(lines.last().unwrap(), "panic: missing DATABASE_URL");
            assert_eq!(end, Some(LogEnd::Finished));

            fixture.recreate_pod();
            let mut old = topo.0.logs(request(false));
            let (lines, end) = lines_until(&mut old, "no such line").await;
            assert_eq!((lines, end), (vec![], Some(LogEnd::Replaced)));

            let trace = fixture.topology_trace();
            assert!(
                trace
                    .iter()
                    .all(|line| line.starts_with("GET ") || line.starts_with("LIST ")),
                "{trace:?}"
            );
            watches_closed(&fixture).await;
            drop(topo);
            fixture.shutdown();
        });
    });
}

#[test]
fn an_unverified_server_is_not_asked_who_it_is() {
    let name = "an_unverified_server_is_not_asked_who_it_is";
    run_scenario(name, || {
        with_fixture(async |fixture, io| {
            let (entries, router) = load_router(fixture.kubeconfig_path(), &io);
            let backend = router
                .connect(entry(&entries, CTX_A), Store::temp())
                .await
                .expect("connect A");
            assert_eq!(
                backend.identity().await,
                Identity::Unclear(NO_TLS_TEXT),
                "an http server has no verifiable endpoint"
            );
            assert_eq!(
                fixture.total_requests(),
                0,
                "no identity request may reach an unverified server:\n{}",
                fixture.status_report()
            );
            fixture.shutdown();
        });
    });
}
