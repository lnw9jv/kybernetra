//! The policy, asked by the backend before every privileged step.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures::StreamExt as _;
use http::{Request, Response};
use http_body_util::BodyExt as _;
use kube::Client;
use kube::client::Body;
use kybernetra::catalog::Resource;
use kybernetra::cluster::{Access, ClusterId, EndpointId, Identity, Origin, Restriction, Revision};
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput, ExecRequest};
use kybernetra::manifest::{ApplyError, DraftError, Manifest};
use kybernetra::topology::ObjectRef;
use kybernetra_cluster::kube::{
    Io, KubeBackend, NO_TLS_TEXT, REFUSED_TEXT, UNVERIFIED_TEXT, from_paths,
};
use kybernetra_cluster::mock;
use kybernetra_cluster::settings::{Store, UNLOCKABLE_TEXT, UNRECORDED_TEXT};
use kybernetra_cluster::{Backend, Connector as _, ContextEntry};
use serde_json::{Value, json};
use support::{client_and_handle, json_response};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

type MockHandle = tower_test::mock::Handle<Request<Body>, Response<Body>>;

fn object(kind: &str, plural: &str) -> ObjectRef {
    ObjectRef {
        resource: Resource {
            group: String::new(),
            version: "v1".into(),
            kind: kind.into(),
            singular: kind.to_lowercase(),
            plural: plural.into(),
            short_names: vec![],
            namespaced: true,
        },
        namespace: "ns".into(),
        name: "one".into(),
        uid: "u1".into(),
    }
}

fn config_map() -> ObjectRef {
    object("ConfigMap", "configmaps")
}

fn pod_object() -> ObjectRef {
    object("Pod", "pods")
}

fn live(version: &str, data: Value) -> Value {
    json!({"apiVersion": "v1", "kind": "ConfigMap",
        "metadata": {"name": "one", "namespace": "ns", "uid": "u1", "resourceVersion": version,
            "managedFields": [{"manager": "kubectl", "operation": "Update"}]},
        "data": data, "status": {"seen": version}})
}

fn pod(uid: &str) -> Value {
    json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": "one", "namespace": "ns", "uid": uid},
        "spec": {"nodeName": "node", "containers": [{"name": "app"}]},
        "status": {"containerStatuses": [
            {"name": "app", "ready": true, "restartCount": 0, "image": "", "imageID": "",
                "state": {"running": {}}}]}})
}

fn conflict() -> (u16, Value) {
    (
        409,
        json!({"kind": "Status", "apiVersion": "v1", "metadata": {},
            "status": "Failure", "message": "SENTINEL", "reason": "Conflict", "code": 409}),
    )
}

fn transient() -> (u16, Value) {
    (
        503,
        json!({"kind": "Status", "apiVersion": "v1", "metadata": {},
            "status": "Failure", "message": "SENTINEL", "reason": "ServiceUnavailable", "code": 503}),
    )
}

fn origin(name: &str) -> Origin {
    Origin {
        file: std::env::temp_dir().join(format!("kybernetra-policy-{name}.yaml")),
        context: name.into(),
    }
}

/// A backend over a tower mock, with a known identity and the given store.
fn backend_over(client: Client, store: Store, origin: Option<Origin>) -> KubeBackend {
    let cluster = ClusterId::new("uid-synthetic");
    let endpoint = EndpointId::new("sha256:synthetic");
    KubeBackend::with_identity(client, Handle::current(), cluster, endpoint, store, origin)
}

async fn next(
    handle: &mut MockHandle,
    method: &str,
    path: &str,
) -> tower_test::mock::SendResponse<Response<Body>> {
    let (request, send) = handle.next_request().await.expect("a request arrives");
    assert_eq!(request.method(), method);
    assert_eq!(request.uri().path(), path);
    send
}

async fn no_request(handle: &mut MockHandle) {
    assert!(
        tokio::time::timeout(Duration::from_millis(100), handle.next_request())
            .await
            .is_err(),
        "no request may be sent"
    );
}

fn input() -> (
    futures::channel::mpsc::Sender<ExecInput>,
    futures::channel::mpsc::Receiver<ExecInput>,
) {
    futures::channel::mpsc::channel(4)
}

/// Reads the object's manifest, driving the mock handle meanwhile.
async fn manifest_of(
    backend: &KubeBackend,
    handle: &mut MockHandle,
    object: ObjectRef,
    live_object: &Value,
) -> Manifest {
    let request = tokio::spawn(backend.manifest(object));
    let send = next(handle, "GET", "/api/v1/namespaces/ns/configmaps/one").await;
    send.send_response(json_response(200, live_object));
    request.await.unwrap().unwrap()
}

/// Answers a PUT with the body it was sent.
async fn answer_put(handle: &mut MockHandle) {
    let (request, send) = handle.next_request().await.expect("a PUT arrives");
    assert_eq!(request.method(), "PUT");
    let bytes = request.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    send.send_response(json_response(200, &body));
}

fn draft_base() -> Manifest {
    Manifest {
        text: String::new(),
        masked: None,
    }
}

#[tokio::test]
async fn a_mock_identity_refused_sends_no_dry_run_apply_or_exec() {
    let (contexts, connector) = mock::demo();
    let cluster = connector.cluster(&contexts[0]).expect("staging cluster");
    cluster.set_identity(Identity::Unclear(REFUSED_TEXT));
    let backend = connector
        .connect(&contexts[0], Store::temp())
        .await
        .unwrap();
    let refused = Access::Restricted(Restriction::Unclear(REFUSED_TEXT));

    assert!(!backend.production().await);
    assert_eq!(backend.set_production(true).await, Err(REFUSED_TEXT));
    assert_eq!(
        backend
            .dry_run(config_map(), draft_base(), String::new())
            .await,
        Err(DraftError::ReadOnly(refused.clone()))
    );
    assert_eq!(
        backend
            .apply(
                config_map(),
                draft_base(),
                String::new(),
                Revision::new("rev")
            )
            .await,
        Err(ApplyError::Draft(DraftError::ReadOnly(refused.clone())))
    );
    let (_keys, receiver) = input();
    let mut events = backend.exec(
        ExecRequest {
            pod: pod_object(),
            container: "app".into(),
        },
        Revision::new("rev"),
        receiver,
    );
    assert_eq!(
        events.next().await,
        Some(ExecEvent::Ended(ExecEnd::ReadOnly(refused)))
    );
    assert_eq!(cluster.dry_runs(), 0);
    assert_eq!(cluster.applies(), 0);
    assert!(cluster.exec_requests().is_empty());
}

fn kubeconfig(
    server: &str,
    extra: &str,
) -> (
    tempfile::TempDir,
    Io,
    ContextEntry,
    kybernetra_cluster::kube::KubeConnector,
) {
    let dir = tempfile::tempdir().expect("scratch dir");
    let path = dir.path().join("kubeconfig");
    let yaml = format!(
        "apiVersion: v1\nkind: Config\ncurrent-context: ctx\n\
         clusters:\n- name: c\n  cluster:\n    server: {server}\n{extra}\
         users:\n- name: u\n  user: {{token: synthetic}}\n\
         contexts:\n- name: ctx\n  context: {{cluster: c, user: u}}\n"
    );
    std::fs::write(&path, yaml).expect("write kubeconfig");
    let io = Io::new().expect("runtime");
    let (entries, connector) = from_paths(vec![path], &io).unwrap().unwrap();
    let entry = entries.into_iter().next().expect("one context");
    (dir, io, entry, connector)
}

async fn counting_listener() -> (u16, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = accepted.clone();
    tokio::spawn(async move {
        while listener.accept().await.is_ok() {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });
    (port, accepted)
}

async fn assert_never_asked(scheme: &str, port: u16, extra: &str, reason: &'static str) {
    let (_dir, _io, entry, connector) = kubeconfig(&format!("{scheme}://127.0.0.1:{port}"), extra);
    let backend = connector.connect(&entry, Store::temp()).await.unwrap();
    let refused = Access::Restricted(Restriction::Unclear(reason));
    assert_eq!(backend.access().await, refused);
    assert_eq!(
        backend
            .dry_run(config_map(), draft_base(), String::new())
            .await,
        Err(DraftError::ReadOnly(refused.clone()))
    );
    assert_eq!(
        backend
            .apply(
                config_map(),
                draft_base(),
                String::new(),
                Revision::new("rev")
            )
            .await,
        Err(ApplyError::Draft(DraftError::ReadOnly(refused.clone())))
    );
    let (_keys, receiver) = input();
    let mut events = backend.exec(
        ExecRequest {
            pod: pod_object(),
            container: "app".into(),
        },
        Revision::new("rev"),
        receiver,
    );
    assert_eq!(
        events.next().await,
        Some(ExecEvent::Ended(ExecEnd::ReadOnly(refused)))
    );
}

#[tokio::test]
async fn an_http_server_is_never_asked_who_it_is_and_never_written() {
    let (port, accepted) = counting_listener().await;
    assert_never_asked("http", port, "", NO_TLS_TEXT).await;
    assert_eq!(accepted.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_unverified_tls_server_is_never_asked_who_it_is_and_never_written() {
    let (port, accepted) = counting_listener().await;
    assert_never_asked(
        "https",
        port,
        "    insecure-skip-tls-verify: true\n",
        UNVERIFIED_TEXT,
    )
    .await;
    assert_eq!(accepted.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_read_only_cluster_refuses_dry_run_apply_and_exec() {
    let (store, cluster, _endpoint, _identity) = support::writable();
    store.turn_read_only_on(&cluster).unwrap();
    let (client, mut handle) = client_and_handle();
    let backend = backend_over(client, store, None);
    let access = backend.access().await;
    let refused = Access::ReadOnly(match &access {
        Access::ReadOnly(seen) => seen.clone(),
        other => panic!("expected read-only, got {other:?}"),
    });
    assert_eq!(
        backend
            .dry_run(config_map(), draft_base(), String::new())
            .await,
        Err(DraftError::ReadOnly(refused.clone()))
    );
    assert_eq!(
        backend
            .apply(
                config_map(),
                draft_base(),
                String::new(),
                Revision::new("rev")
            )
            .await,
        Err(ApplyError::Draft(DraftError::ReadOnly(refused.clone())))
    );
    let (_keys, receiver) = input();
    let mut events = backend.exec(
        ExecRequest {
            pod: pod_object(),
            container: "app".into(),
        },
        Revision::new("rev"),
        receiver,
    );
    assert_eq!(
        events.next().await,
        Some(ExecEvent::Ended(ExecEnd::ReadOnly(refused)))
    );
    no_request(&mut handle).await;
}

#[tokio::test]
async fn a_settings_file_that_cannot_be_locked_refuses_the_backend_too() {
    let (store, _cluster, _endpoint, _identity) = support::writable();
    let (client, mut handle) = client_and_handle();
    let backend = backend_over(client, store.clone(), Some(origin("dev")));
    assert!(matches!(backend.access().await, Access::Writable(_)));

    let dir = store.path().unwrap().parent().unwrap().to_path_buf();
    std::fs::remove_file(dir.join("clusters.lock")).unwrap();
    std::fs::create_dir(dir.join("clusters.lock")).unwrap();
    let refused = Access::Restricted(Restriction::Settings(UNLOCKABLE_TEXT));
    assert_eq!(
        backend
            .dry_run(config_map(), draft_base(), String::new())
            .await,
        Err(DraftError::ReadOnly(refused.clone()))
    );
    assert_eq!(
        backend
            .apply(
                config_map(),
                draft_base(),
                String::new(),
                Revision::new("rev")
            )
            .await,
        Err(ApplyError::Draft(DraftError::ReadOnly(refused.clone())))
    );
    let (_keys, receiver) = input();
    let mut events = backend.exec(
        ExecRequest {
            pod: pod_object(),
            container: "app".into(),
        },
        Revision::new("rev"),
        receiver,
    );
    assert_eq!(
        events.next().await,
        Some(ExecEvent::Ended(ExecEnd::ReadOnly(refused)))
    );
    no_request(&mut handle).await;
}

#[tokio::test]
async fn a_writable_cluster_without_context_history_refuses_until_access() {
    let (store, _cluster, _endpoint, _identity) = support::writable();
    let (client, mut handle) = client_and_handle();
    let backend = backend_over(client, store, Some(origin("dev")));
    let refused = Access::Restricted(Restriction::Settings(UNRECORDED_TEXT));
    assert_eq!(
        backend
            .dry_run(config_map(), draft_base(), String::new())
            .await,
        Err(DraftError::ReadOnly(refused.clone()))
    );
    assert_eq!(
        backend
            .apply(
                config_map(),
                draft_base(),
                String::new(),
                Revision::new("rev")
            )
            .await,
        Err(ApplyError::Draft(DraftError::ReadOnly(refused.clone())))
    );
    let (_keys, receiver) = input();
    let mut events = backend.exec(
        ExecRequest {
            pod: pod_object(),
            container: "app".into(),
        },
        Revision::new("rev"),
        receiver,
    );
    assert_eq!(
        events.next().await,
        Some(ExecEvent::Ended(ExecEnd::ReadOnly(refused)))
    );
    no_request(&mut handle).await;

    assert!(matches!(backend.access().await, Access::Writable(_)));

    let object = config_map();
    let manifest = manifest_of(
        &backend,
        &mut handle,
        object.clone(),
        &live("1", json!({"a": "one"})),
    )
    .await;
    let draft = manifest.text.replace("a: one", "a: two");
    let dry_run = tokio::spawn(backend.dry_run(object, manifest, draft));
    let send = next(&mut handle, "GET", "/api/v1/namespaces/ns/configmaps/one").await;
    send.send_response(json_response(200, &live("1", json!({"a": "one"}))));
    answer_put(&mut handle).await;
    assert!(dry_run.await.unwrap().is_ok());
}

#[tokio::test]
async fn an_apply_under_a_stale_revision_sends_nothing() {
    let (store, cluster, endpoint, _revision) = support::writable();
    let identity = Identity::Known {
        cluster: cluster.clone(),
        endpoint,
    };
    let (client, mut handle) = client_and_handle();
    let backend = backend_over(client, store.clone(), None);
    let object = config_map();

    let manifest = manifest_of(
        &backend,
        &mut handle,
        object.clone(),
        &live("1", json!({"a": "one"})),
    )
    .await;
    let draft = manifest.text.replace("a: one", "a: two");
    let dry_run = tokio::spawn(backend.dry_run(object.clone(), manifest.clone(), draft.clone()));
    let send = next(&mut handle, "GET", "/api/v1/namespaces/ns/configmaps/one").await;
    send.send_response(json_response(200, &live("1", json!({"a": "one"}))));
    answer_put(&mut handle).await;
    let reviewed = dry_run.await.unwrap().unwrap();

    store.turn_read_only_on(&cluster).unwrap();
    let seen = match store.access(None, &identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("expected read-only, got {other:?}"),
    };
    let revision2 = match store.turn_read_only_off(None, seen.as_ref(), &identity) {
        Ok(Access::Writable(revision)) => revision,
        other => panic!("expected writable, got {other:?}"),
    };

    let result = backend
        .apply(object, manifest, draft, reviewed.revision)
        .await;
    assert_eq!(
        result,
        Err(ApplyError::Draft(DraftError::ReadOnly(Access::Writable(
            revision2
        ))))
    );
    no_request(&mut handle).await;
}

#[tokio::test]
async fn a_dry_run_checks_the_revision_before_each_retry() {
    let (store, cluster, _endpoint, _identity) = support::writable();
    let (client, mut handle) = client_and_handle();
    let backend = backend_over(client, store.clone(), None);
    let object = config_map();

    let manifest = manifest_of(
        &backend,
        &mut handle,
        object.clone(),
        &live("1", json!({"a": "one"})),
    )
    .await;
    let draft = manifest.text.replace("a: one", "a: two");
    let dry_run = tokio::spawn(backend.dry_run(object, manifest, draft));
    let send = next(&mut handle, "GET", "/api/v1/namespaces/ns/configmaps/one").await;
    send.send_response(json_response(200, &live("1", json!({"a": "one"}))));
    let (request, send) = handle.next_request().await.unwrap();
    assert_eq!(request.method(), "PUT");
    let (code, body) = transient();
    send.send_response(json_response(code, &body));
    store.turn_read_only_on(&cluster).unwrap();

    let result = dry_run.await.unwrap();
    assert!(
        matches!(result, Err(DraftError::ReadOnly(Access::ReadOnly(_)))),
        "{result:?}"
    );
    no_request(&mut handle).await;
}

#[tokio::test]
async fn an_apply_after_a_409_checks_the_revision_again() {
    let (store, cluster, _endpoint, _identity) = support::writable();
    let (client, mut handle) = client_and_handle();
    let backend = backend_over(client, store.clone(), None);
    let object = config_map();

    let manifest = manifest_of(
        &backend,
        &mut handle,
        object.clone(),
        &live("1", json!({"a": "one"})),
    )
    .await;
    let draft = manifest.text.replace("a: one", "a: two");
    let revision = match backend.access().await {
        Access::Writable(revision) => revision,
        other => panic!("expected writable, got {other:?}"),
    };
    let apply = tokio::spawn(backend.apply(object, manifest, draft, revision));
    let send = next(&mut handle, "GET", "/api/v1/namespaces/ns/configmaps/one").await;
    send.send_response(json_response(200, &live("1", json!({"a": "one"}))));
    let (request, send) = handle.next_request().await.unwrap();
    assert_eq!(request.method(), "PUT");
    let (code, body) = conflict();
    send.send_response(json_response(code, &body));
    store.turn_read_only_on(&cluster).unwrap();
    let send = next(&mut handle, "GET", "/api/v1/namespaces/ns/configmaps/one").await;
    send.send_response(json_response(200, &live("2", json!({"a": "one"}))));

    let result = apply.await.unwrap();
    assert!(
        matches!(
            result,
            Err(ApplyError::Draft(DraftError::ReadOnly(Access::ReadOnly(_))))
        ),
        "{result:?}"
    );
    no_request(&mut handle).await;
}

#[tokio::test]
async fn a_terminal_checks_the_revision_right_before_connecting() {
    let (store, cluster, _endpoint, _identity) = support::writable();
    let (client, mut handle) = client_and_handle();
    let backend = backend_over(client, store.clone(), None);
    let revision = match backend.access().await {
        Access::Writable(revision) => revision,
        other => panic!("expected writable, got {other:?}"),
    };
    let (_keys, receiver) = input();
    let mut events = backend.exec(
        ExecRequest {
            pod: pod_object(),
            container: "app".into(),
        },
        revision,
        receiver,
    );
    let event: JoinHandle<Option<ExecEvent>> = tokio::spawn(async move { events.next().await });
    let send = next(&mut handle, "GET", "/api/v1/namespaces/ns/pods/one").await;
    store.turn_read_only_on(&cluster).unwrap();
    send.send_response(json_response(200, &pod("u1")));

    let event = event.await.unwrap();
    assert!(
        matches!(
            event,
            Some(ExecEvent::Ended(ExecEnd::ReadOnly(Access::ReadOnly(_))))
        ),
        "{event:?}"
    );
    no_request(&mut handle).await;
}

#[tokio::test]
async fn a_moved_context_shows_the_cluster_it_left_and_confirming_starts_read_only() {
    let store = Store::temp();
    let dev = origin("dev");
    let a = Identity::Known {
        cluster: ClusterId::new("uid-a"),
        endpoint: EndpointId::new("sha256:one"),
    };
    assert_eq!(store.access(Some(&dev), &a), Access::ReadOnly(None));
    let path = store.path().unwrap();
    let before = std::fs::read(&path).unwrap();

    let (client, _handle) = client_and_handle();
    let backend = KubeBackend::with_identity(
        client,
        Handle::current(),
        ClusterId::new("uid-b"),
        EndpointId::new("sha256:one"),
        store.clone(),
        Some(dev),
    );
    assert_eq!(
        backend.access().await,
        Access::Restricted(Restriction::Moved(ClusterId::new("uid-a")))
    );
    assert_eq!(
        backend.confirm_cluster(ClusterId::new("uid-b")).await,
        Ok(Access::Restricted(Restriction::Moved(ClusterId::new(
            "uid-a"
        ))))
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(
        backend.confirm_cluster(ClusterId::new("uid-a")).await,
        Ok(Access::ReadOnly(None))
    );
    assert_eq!(backend.access().await, Access::ReadOnly(None));
}

#[tokio::test]
async fn read_only_on_then_off_before_conflict_never_retries_apply() {
    let (store, cluster, endpoint, _revision) = support::writable();
    let identity = Identity::Known {
        cluster: cluster.clone(),
        endpoint,
    };
    let (client, mut handle) = client_and_handle();
    let backend = backend_over(client, store.clone(), None);
    let object = config_map();

    let manifest = manifest_of(
        &backend,
        &mut handle,
        object.clone(),
        &live("1", json!({"a": "one"})),
    )
    .await;
    let draft = manifest.text.replace("a: one", "a: two");
    let revision = match backend.access().await {
        Access::Writable(revision) => revision,
        other => panic!("expected writable, got {other:?}"),
    };
    let apply = tokio::spawn(backend.apply(object, manifest, draft, revision.clone()));
    let send = next(&mut handle, "GET", "/api/v1/namespaces/ns/configmaps/one").await;
    send.send_response(json_response(200, &live("1", json!({"a": "one"}))));
    let (request, send) = handle.next_request().await.unwrap();
    assert_eq!(request.method(), "PUT");
    store.turn_read_only_on(&cluster).unwrap();
    let seen = match store.access(None, &identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("expected read-only, got {other:?}"),
    };
    let new = match store.turn_read_only_off(None, seen.as_ref(), &identity) {
        Ok(Access::Writable(new)) => new,
        other => panic!("expected writable, got {other:?}"),
    };
    assert_ne!(new, revision);
    let (code, body) = conflict();
    send.send_response(json_response(code, &body));
    let send = next(&mut handle, "GET", "/api/v1/namespaces/ns/configmaps/one").await;
    send.send_response(json_response(200, &live("2", json!({"a": "one"}))));

    let result = apply.await.unwrap();
    assert_eq!(
        result,
        Err(ApplyError::Draft(DraftError::ReadOnly(Access::Writable(
            new
        ))))
    );
    no_request(&mut handle).await;
}

#[tokio::test]
async fn a_late_dry_run_answer_approves_nothing() {
    let (store, cluster, endpoint, _revision) = support::writable();
    let identity = Identity::Known {
        cluster: cluster.clone(),
        endpoint,
    };
    let (client, mut handle) = client_and_handle();
    let backend = backend_over(client, store.clone(), None);
    let object = config_map();

    let manifest = manifest_of(
        &backend,
        &mut handle,
        object.clone(),
        &live("1", json!({"a": "one"})),
    )
    .await;
    let draft = manifest.text.replace("a: one", "a: two");
    let dry_run = tokio::spawn(backend.dry_run(object, manifest, draft));
    let send = next(&mut handle, "GET", "/api/v1/namespaces/ns/configmaps/one").await;
    send.send_response(json_response(200, &live("1", json!({"a": "one"}))));
    let (request, send) = handle.next_request().await.unwrap();
    assert_eq!(request.method(), "PUT");
    let bytes = request.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    store.turn_read_only_on(&cluster).unwrap();
    let seen = match store.access(None, &identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("expected read-only, got {other:?}"),
    };
    store
        .turn_read_only_off(None, seen.as_ref(), &identity)
        .unwrap();
    send.send_response(json_response(200, &body));

    let result = dry_run.await.unwrap();
    assert!(
        matches!(result, Err(DraftError::ReadOnly(Access::Writable(_)))),
        "{result:?}"
    );
    no_request(&mut handle).await;
}

#[tokio::test]
async fn an_apply_already_sent_is_reported_as_usual() {
    let (store, cluster, _endpoint, _identity) = support::writable();
    let (client, mut handle) = client_and_handle();
    let backend = backend_over(client, store.clone(), None);
    let object = config_map();

    let manifest = manifest_of(
        &backend,
        &mut handle,
        object.clone(),
        &live("1", json!({"a": "one"})),
    )
    .await;
    let draft = manifest.text.replace("a: one", "a: two");
    let revision = match backend.access().await {
        Access::Writable(revision) => revision,
        other => panic!("expected writable, got {other:?}"),
    };
    let apply = tokio::spawn(backend.apply(object, manifest, draft, revision));
    let send = next(&mut handle, "GET", "/api/v1/namespaces/ns/configmaps/one").await;
    send.send_response(json_response(200, &live("1", json!({"a": "one"}))));
    let (request, send) = handle.next_request().await.unwrap();
    assert_eq!(request.method(), "PUT");
    let bytes = request.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    store.turn_read_only_on(&cluster).unwrap();
    send.send_response(json_response(200, &body));

    let stored = apply.await.unwrap().expect("applied");
    assert!(stored.text.contains("a: two"), "{}", stored.text);
    no_request(&mut handle).await;
}

#[tokio::test]
async fn the_mark_is_read_and_set_without_a_request() {
    let (client, mut handle) = client_and_handle();
    let store = Store::temp();
    let identity = Identity::Known {
        cluster: ClusterId::new("uid-synthetic"),
        endpoint: EndpointId::new("sha256:synthetic"),
    };
    store.access(None, &identity);
    let Ok(Access::Writable(revision)) = store.turn_read_only_off(None, None, &identity) else {
        panic!()
    };
    let backend = backend_over(client, store.clone(), None);
    assert!(!backend.production().await);
    assert_eq!(backend.set_production(true).await, Ok(()));
    assert!(backend.production().await);
    assert_eq!(backend.access().await, Access::Writable(revision));
    assert_eq!(backend.set_production(false).await, Ok(()));
    assert!(!backend.production().await);
    no_request(&mut handle).await;
}
