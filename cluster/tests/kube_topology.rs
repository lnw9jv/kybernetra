//! KubeBackend::topology against a scripted API. Every request is recorded, so
//! tests assert exact paths, methods, and that nothing else was asked for.

mod support;

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::{Request, Response};
use kube::Client;
use kube::client::Body;
use kybernetra::catalog::Resource;
use kybernetra::session::Failure;
use kybernetra::topology::{
    Branch, Issue, IssueKind, Kind, ObjectRef, Relation, Snapshot, TopologyError, resolve,
};
use kybernetra_cluster::Backend;
use kybernetra_cluster::kube::KubeBackend;
use serde_json::{Value, json};
use support::{client_and_handle, json_response};
use tokio::runtime::Handle;

const NS: &str = "payments";
const SENTINEL: &str = "sentinel-secret-value";

// ---- scripted server -------------------------------------------------------

enum Reply {
    Json(u16, Value),
    Hang,
    NetworkLoss,
    /// Answers with 200 after a while.
    Late(Duration, Value),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    method: String,
    path: String,
    query: String,
    metadata_only: bool,
}

impl Seen {
    fn line(&self) -> String {
        if self.query.is_empty() {
            format!("{} {}", self.method, self.path)
        } else {
            format!("{} {}?{}", self.method, self.path, self.query)
        }
    }
}

type Trace = Arc<Mutex<Vec<Seen>>>;

fn status_body(code: u16, reason: &str) -> Value {
    json!({"kind": "Status", "apiVersion": "v1", "metadata": {}, "status": "Failure",
           "message": SENTINEL, "reason": reason, "code": code})
}

fn err(code: u16, reason: &str) -> Reply {
    Reply::Json(code, status_body(code, reason))
}

fn ok(body: Value) -> Reply {
    Reply::Json(200, body)
}

/// Answers each request with `respond(path, query)` and records it.
fn serve_with(respond: impl Fn(&str, &str) -> Reply + Send + 'static) -> (Client, Trace) {
    let (client, mut handle) = client_and_handle();
    let trace: Trace = Arc::default();
    let seen = trace.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Some((request, send)) = handle.next_request().await {
            let request: Request<Body> = request;
            let path = request.uri().path().to_string();
            let query = request.uri().query().unwrap_or("").to_string();
            let accept = request
                .headers()
                .get(http::header::ACCEPT)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            seen.lock().unwrap().push(Seen {
                method: request.method().to_string(),
                path: path.clone(),
                query: query.clone(),
                metadata_only: accept.contains("PartialObjectMetadata"),
            });
            match respond(&path, &query) {
                Reply::Json(code, body) => {
                    let response: Response<Body> = json_response(code, &body);
                    send.send_response(response);
                }
                Reply::Hang => held.push(send),
                Reply::Late(after, body) => {
                    tokio::spawn(async move {
                        tokio::time::sleep(after).await;
                        send.send_response(json_response(200, &body));
                    });
                }
                Reply::NetworkLoss => {
                    send.send_error(io::Error::from(io::ErrorKind::ConnectionReset))
                }
            }
        }
    });
    (client, trace)
}

fn lines(trace: &Trace) -> Vec<String> {
    trace.lock().unwrap().iter().map(Seen::line).collect()
}

// ---- fixtures --------------------------------------------------------------

fn res(group: &str, kind: &str, plural: &str) -> Resource {
    Resource {
        group: group.into(),
        version: "v1".into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: plural.into(),
        short_names: vec![],
        namespaced: true,
    }
}

fn catalog() -> Vec<Resource> {
    vec![
        res("apps", "Deployment", "deployments"),
        res("apps", "ReplicaSet", "replicasets"),
        res("", "Pod", "pods"),
        res("", "Service", "services"),
        res("", "ConfigMap", "configmaps"),
    ]
}

fn source(kind: Kind, name: &str, uid: &str) -> ObjectRef {
    ObjectRef {
        resource: kind.find(&catalog()).unwrap().clone(),
        namespace: NS.into(),
        name: name.into(),
        uid: uid.into(),
    }
}

fn meta(name: &str, uid: &str, owner: Option<(&str, &str, &str)>) -> Value {
    let mut m = json!({"name": name, "namespace": NS, "uid": uid,
                       "labels": {"app": "checkout"}});
    if let Some((api_version, kind, owner_uid)) = owner {
        m["ownerReferences"] = json!([{"apiVersion": api_version, "kind": kind,
                                       "name": "o", "uid": owner_uid}]);
    }
    m
}

fn meta_one(m: Value) -> Value {
    json!({"apiVersion": "meta.k8s.io/v1", "kind": "PartialObjectMetadata", "metadata": m})
}

fn meta_list(items: Vec<Value>, next: Option<&str>) -> Value {
    let items: Vec<_> = items
        .into_iter()
        .map(|m| json!({"apiVersion": "meta.k8s.io/v1", "kind": "PartialObjectMetadata", "metadata": m}))
        .collect();
    json!({"apiVersion": "meta.k8s.io/v1", "kind": "PartialObjectMetadataList",
           "metadata": next.map_or(json!({}), |t| json!({"continue": t})), "items": items})
}

const DEPLOY: &str = "/apis/apps/v1/namespaces/payments/deployments/checkout";
const RS_LIST: &str = "/apis/apps/v1/namespaces/payments/replicasets";
const POD: &str = "/api/v1/namespaces/payments/pods/checkout-7d9f-abcde";
const SVC_LIST: &str = "/api/v1/namespaces/payments/services";
const CM: &str = "/api/v1/namespaces/payments/configmaps/checkout-config";

fn deployment_reply() -> Reply {
    ok(meta_one(meta("checkout", "d1", None)))
}

fn rs_item() -> Value {
    meta(
        "checkout-7d9f",
        "rs1",
        Some(("apps/v1", "Deployment", "d1")),
    )
}

/// A Pod with one used ConfigMap volume, one unused, a Secret volume and an
/// env value that must never reach the projected model.
fn pod_reply() -> Reply {
    ok(json!({"apiVersion": "v1", "kind": "Pod",
    "metadata": meta("checkout-7d9f-abcde", "p1", Some(("apps/v1", "ReplicaSet", "rs1"))),
    "spec": {
        "volumes": [
            {"name": "cfg", "configMap": {"name": "checkout-config"}},
            {"name": "unused", "configMap": {"name": "never-mounted"}},
            {"name": "tls", "secret": {"secretName": SENTINEL}},
        ],
        "containers": [{"name": "app",
            "env": [{"name": "TOKEN", "value": SENTINEL}],
            "volumeMounts": [{"name": "cfg", "mountPath": "/etc/checkout"},
                             {"name": "tls", "mountPath": "/tls"}]}],
        "initContainers": [{"name": "seed",
            "volumeMounts": [{"name": "cfg", "mountPath": "/seed"}]}],
    }}))
}

fn services_reply() -> Reply {
    ok(
        json!({"apiVersion": "v1", "kind": "ServiceList", "metadata": {}, "items": [
            {"metadata": meta("checkout", "s1", None), "spec": {"selector": {"app": "checkout"}}},
            {"metadata": meta("ledger", "s2", None), "spec": {"selector": {"app": "ledger"}}},
        ]}),
    )
}

fn backend(client: Client) -> KubeBackend {
    KubeBackend::new(client, Handle::current())
}

async fn run(
    client: Client,
    source: ObjectRef,
    catalog: Vec<Resource>,
) -> Result<Snapshot, TopologyError> {
    backend(client).topology(source, catalog.into()).await
}

fn names(branch: &Branch) -> Vec<&str> {
    branch
        .links
        .iter()
        .map(|l| l.target.name.as_str())
        .collect()
}

fn issue(target: Option<&str>, kind: IssueKind) -> Issue {
    Issue {
        target: target.map(Into::into),
        kind,
    }
}

// ---- tests -----------------------------------------------------------------

#[tokio::test]
async fn a_source_read_ends_at_its_overall_deadline() {
    let (client, _) = serve_with(|path, _| match path {
        DEPLOY => Reply::Hang,
        _ => err(404, "NotFound"),
    });
    let started = std::time::Instant::now();
    let result = kybernetra_cluster::kube::read_within(
        &client,
        source(Kind::Deployment, "checkout", "d1"),
        &catalog(),
        std::time::Duration::from_millis(200),
    )
    .await;
    assert_eq!(
        result,
        Err(TopologyError::Failure(Failure::Disconnected(
            "request timed out".into()
        )))
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[tokio::test]
async fn absent_kind_skips_list() {
    let (client, trace) = serve_with(|path, _| match path {
        DEPLOY => deployment_reply(),
        _ => err(404, "NotFound"),
    });
    let no_rs: Vec<_> = catalog()
        .into_iter()
        .filter(|r| r.plural != "replicasets")
        .collect();
    let snapshot = run(client, source(Kind::Deployment, "checkout", "d1"), no_rs)
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(
        branches[0].issues,
        [issue(None, IssueKind::UnavailableKind)]
    );
    assert_eq!(lines(&trace), [format!("GET {DEPLOY}")]);
}

#[tokio::test]
async fn replaced_source_stops_before_children() {
    let (client, trace) = serve_with(|path, _| match path {
        DEPLOY => ok(meta_one(meta("checkout", "recreated", None))),
        _ => err(404, "NotFound"),
    });
    let result = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await;
    assert_eq!(result, Err(TopologyError::Replaced));
    assert_eq!(lines(&trace), [format!("GET {DEPLOY}")]);
}

#[tokio::test]
async fn missing_source_uid_stops_before_children() {
    let (client, trace) = serve_with(|_, _| {
        let mut m = meta("checkout", "unused", None);
        m.as_object_mut().unwrap().remove("uid");
        ok(meta_one(m))
    });
    let result = run(
        client,
        source(Kind::Deployment, "checkout", "payments/checkout"),
        catalog(),
    )
    .await;
    assert_eq!(result, Err(TopologyError::MissingUid));
    assert_eq!(lines(&trace), [format!("GET {DEPLOY}")]);
}

#[tokio::test]
async fn missing_target_uids_leave_verified_links_and_an_incomplete_branch() {
    let (client, _) = serve_with(|path, _| match path {
        DEPLOY => deployment_reply(),
        RS_LIST => {
            let mut missing = rs_item();
            missing["name"] = json!("missing");
            missing.as_object_mut().unwrap().remove("uid");
            let empty = meta("empty", "", Some(("apps/v1", "Deployment", "d1")));
            ok(meta_list(vec![missing, empty, rs_item()], None))
        }
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(branches[0].links.len(), 1);
    assert_eq!(branches[0].links[0].target.uid, "rs1");
    assert_eq!(
        branches[0].issues,
        [
            issue(Some("missing"), IssueKind::MissingUid),
            issue(Some("empty"), IssueKind::MissingUid)
        ]
    );
}

#[tokio::test]
async fn second_page_failure_retains_first_page() {
    let (client, trace) = serve_with(|path, query| match (path, query.contains("continue=t1")) {
        (DEPLOY, _) => deployment_reply(),
        (RS_LIST, false) => ok(meta_list(vec![rs_item()], Some("t1"))),
        (RS_LIST, true) => err(500, "InternalError"),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f"], "first page kept");
    assert_eq!(branches[0].issues, [issue(None, IssueKind::Transient)]);
    let seen = lines(&trace);
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0], format!("GET {DEPLOY}"));
    assert!(seen[1].starts_with(&format!("GET {RS_LIST}?")) && seen[1].contains("limit="));
    assert!(seen[2].contains("continue=t1"));
}

#[tokio::test]
async fn empty_intermediate_page_is_followed() {
    let (client, trace) = serve_with(|path, query| match (path, query) {
        (DEPLOY, _) => deployment_reply(),
        (RS_LIST, q) if q.contains("continue=t2") => ok(meta_list(vec![rs_item()], None)),
        (RS_LIST, q) if q.contains("continue=t1") => ok(meta_list(vec![], Some("t2"))),
        (RS_LIST, _) => ok(meta_list(vec![], Some("t1"))),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f"]);
    assert!(branches[0].issues.is_empty());
    assert_eq!(lines(&trace).len(), 4);
}

#[tokio::test]
async fn drop_cancels_held_get() {
    let (client, _trace) = serve_with(|_, _| Reply::Hang);
    let backend = backend(client);
    let request = backend.topology(source(Kind::Deployment, "checkout", "d1"), catalog().into());
    let mut request = Box::pin(request);
    assert!(futures::poll!(&mut request).is_pending());
    tokio::time::timeout(Duration::from_secs(2), async {
        while backend.active_requests() != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("worker starts");

    drop(request);
    tokio::time::timeout(Duration::from_secs(2), async {
        while backend.active_requests() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("worker stops after drop");
}

#[tokio::test]
async fn a_projected_service_account_volume_links_its_configmap() {
    const ROOT_CA: &str = "/api/v1/namespaces/payments/configmaps/kube-root-ca.crt";
    let projected_pod = || {
        ok(json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": meta("checkout-7d9f-abcde", "p1", Some(("apps/v1", "ReplicaSet", "rs1"))),
        "spec": {
            "volumes": [{"name": "kube-api-access-x", "projected": {"sources": [
                {"serviceAccountToken": {"path": "token"}},
                {"configMap": {"name": "kube-root-ca.crt"}},
                {"secret": {"name": SENTINEL}},
            ]}}],
            "containers": [{"name": "app",
                "volumeMounts": [{"name": "kube-api-access-x", "mountPath": "/var/run/secrets"}]}],
        }}))
    };
    let (client, trace) = serve_with(move |path, _| match path {
        POD => projected_pod(),
        ROOT_CA => ok(meta_one(meta("kube-root-ca.crt", "c9", None))),
        SVC_LIST => services_reply(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["kube-root-ca.crt"]);
    assert!(lines(&trace).contains(&format!("GET {ROOT_CA}")));
    assert!(
        !format!("{snapshot:?}").contains(SENTINEL),
        "the projected Secret's name stays out"
    );
}

#[tokio::test]
async fn pod_reads_only_named_configmaps_and_services() {
    let (client, trace) = serve_with(|path, _| match path {
        POD => pod_reply(),
        CM => ok(meta_one(meta("checkout-config", "c1", None))),
        SVC_LIST => services_reply(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(branches[0].relation, Relation::Mounts);
    assert_eq!(names(&branches[0]), ["checkout-config"]);
    assert_eq!(names(&branches[1]), ["checkout"]);
    assert!(branches.iter().all(|b| b.issues.is_empty()));

    let seen = lines(&trace);
    assert_eq!(seen[0], format!("GET {POD}"));
    assert_eq!(seen[1], format!("GET {CM}"));
    assert!(seen[2].starts_with(&format!("GET {SVC_LIST}")));
    assert_eq!(
        seen.len(),
        3,
        "no unused ConfigMap, Secret or per-candidate GET"
    );
    assert!(
        trace.lock().unwrap()[1].metadata_only,
        "ConfigMap contents are never read"
    );
    assert!(
        !format!("{snapshot:?}").contains(SENTINEL),
        "env and Secret names stay out"
    );
    let pod = snapshot.source.pod.as_ref().expect("pod facts");
    let mounted: Vec<_> = pod
        .mounts
        .iter()
        .map(|m| (m.container.as_str(), m.volume.as_str()))
        .collect();
    assert_eq!(
        mounted,
        [("app", "cfg"), ("seed", "cfg")],
        "only ConfigMap mounts"
    );
}

#[tokio::test]
async fn requests_stay_in_namespace_and_read_only() {
    let (client, trace) = serve_with(|path, _| match path {
        DEPLOY => deployment_reply(),
        RS_LIST => ok(meta_list(vec![rs_item()], None)),
        POD => pod_reply(),
        CM => ok(meta_one(meta("checkout-config", "c1", None))),
        SVC_LIST => services_reply(),
        _ => err(404, "NotFound"),
    });
    for src in [
        source(Kind::Deployment, "checkout", "d1"),
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
    ] {
        run(client.clone(), src, catalog()).await.unwrap();
    }
    for seen in trace.lock().unwrap().iter() {
        assert_eq!(seen.method, "GET");
        assert!(
            seen.path.contains(&format!("/namespaces/{NS}/")),
            "{}",
            seen.path
        );
        assert!(!seen.path.contains("secrets") && !seen.path.ends_with("/log"));
    }
}

#[tokio::test]
async fn source_failures_are_classified() {
    for (reply_code, reason, expect) in [
        (404u16, "NotFound", Err(TopologyError::Missing)),
        (
            401,
            "Unauthorized",
            Err(TopologyError::Failure(Failure::Unauthorized(
                kybernetra_cluster::kube::UNAUTHORIZED_TEXT.into(),
            ))),
        ),
    ] {
        let (client, _) = serve_with(move |_, _| err(reply_code, reason));
        let result = run(
            client,
            source(Kind::Deployment, "checkout", "d1"),
            catalog(),
        )
        .await;
        assert_eq!(result, expect);
    }

    let (client, _) = serve_with(|_, _| err(403, "Forbidden"));
    let result = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await;
    let Err(TopologyError::Failure(Failure::Forbidden(text))) = result else {
        panic!("expected Forbidden, got {result:?}");
    };
    assert!(!text.contains(SENTINEL), "server text never surfaces");

    let (client, _) = serve_with(|_, _| Reply::NetworkLoss);
    let result = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await;
    assert!(matches!(
        result,
        Err(TopologyError::Failure(Failure::Disconnected(_)))
    ));
}

#[tokio::test]
async fn branch_failures_keep_other_branches() {
    // Services denied, ConfigMap deleted: each branch reports its own issue.
    let (client, _) = serve_with(|path, _| match path {
        POD => pod_reply(),
        CM => err(404, "NotFound"),
        SVC_LIST => err(403, "Forbidden"),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(
        branches[0].issues,
        [issue(Some("checkout-config"), IssueKind::MissingTarget)]
    );
    assert_eq!(branches[1].issues, [issue(None, IssueKind::Forbidden)]);

    // 401 on a branch fails the request so the session's auth path handles it.
    let (client, _) = serve_with(|path, _| match path {
        POD => pod_reply(),
        _ => err(401, "Unauthorized"),
    });
    let result = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await;
    assert!(matches!(
        result,
        Err(TopologyError::Failure(Failure::Unauthorized(_)))
    ));
}

#[tokio::test(start_paused = true)]
async fn a_silent_branch_times_out_without_losing_the_other() {
    let (client, _) = serve_with(|path, _| match path {
        POD => pod_reply(),
        CM => ok(meta_one(meta("checkout-config", "c1", None))),
        _ => Reply::Hang,
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-config"]);
    assert_eq!(branches[1].issues, [issue(None, IssueKind::Transient)]);
}

#[tokio::test]
async fn leaf_and_unsupported_sources() {
    let (client, trace) = serve_with(|path, _| match path {
        CM => ok(meta_one(meta("checkout-config", "c1", None))),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client.clone(),
        source(Kind::ConfigMap, "checkout-config", "c1"),
        catalog(),
    )
    .await
    .unwrap();
    assert!(snapshot.inputs.is_empty());
    assert_eq!(lines(&trace), [format!("GET {CM}")]);

    let widget = ObjectRef {
        resource: res("a.example", "Widget", "widgets"),
        namespace: NS.into(),
        name: "w".into(),
        uid: "u".into(),
    };
    assert_eq!(
        run(client, widget, catalog()).await,
        Err(TopologyError::Unsupported)
    );
    assert_eq!(
        trace.lock().unwrap().len(),
        1,
        "unsupported kinds never reach the network"
    );
}

#[tokio::test]
async fn endless_continuation_stops_with_the_pages_read() {
    let (client, trace) = serve_with(|path, _| match path {
        DEPLOY => deployment_reply(),
        RS_LIST => ok(meta_list(vec![rs_item()], Some("again"))),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert!(
        !branches[0].links.is_empty(),
        "pages read before the cap are kept"
    );
    assert_eq!(branches[0].issues, [issue(None, IssueKind::Transient)]);
    assert_eq!(
        lines(&trace).len(),
        1 + 200,
        "one source read, then the page cap"
    );
}

#[tokio::test]
async fn network_loss_in_a_branch_keeps_the_other() {
    let (client, _) = serve_with(|path, _| match path {
        POD => pod_reply(),
        CM => ok(meta_one(meta("checkout-config", "c1", None))),
        _ => Reply::NetworkLoss,
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-config"]);
    assert_eq!(branches[1].issues, [issue(None, IssueKind::Transient)]);
}

#[tokio::test]
async fn a_denied_configmap_does_not_hide_the_one_after_it() {
    const ALPHA: &str = "/api/v1/namespaces/payments/configmaps/alpha-config";
    const BETA: &str = "/api/v1/namespaces/payments/configmaps/beta-config";
    let (client, trace) = serve_with(|path, _| match path {
        POD => ok(json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": meta("checkout-7d9f-abcde", "p1", None),
        "spec": {
            "volumes": [
                {"name": "a", "configMap": {"name": "alpha-config"}},
                {"name": "b", "configMap": {"name": "beta-config"}},
            ],
            "containers": [{"name": "app", "volumeMounts": [
                {"name": "a", "mountPath": "/a"}, {"name": "b", "mountPath": "/b"}]}],
        }})),
        ALPHA => err(403, "Forbidden"), // RBAC may name single ConfigMaps
        BETA => ok(meta_one(meta("beta-config", "c2", None))),
        SVC_LIST => services_reply(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    let mounts = &resolve(&snapshot)[0];
    assert_eq!(names(mounts), ["beta-config"], "the readable one is shown");
    assert_eq!(
        mounts.issues,
        [issue(Some("alpha-config"), IssueKind::Forbidden)],
        "and the denied one is named"
    );
    let seen = lines(&trace);
    assert_eq!(seen[1], format!("GET {ALPHA}"));
    assert_eq!(seen[2], format!("GET {BETA}"), "reading went on");
}

#[tokio::test]
async fn an_outage_while_reading_configmaps_stops_the_rest() {
    const ALPHA: &str = "/api/v1/namespaces/payments/configmaps/alpha-config";
    let (client, trace) = serve_with(|path, _| match path {
        POD => ok(json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": meta("checkout-7d9f-abcde", "p1", None),
        "spec": {
            "volumes": [
                {"name": "a", "configMap": {"name": "alpha-config"}},
                {"name": "b", "configMap": {"name": "beta-config"}},
            ],
            "containers": [{"name": "app", "volumeMounts": [
                {"name": "a", "mountPath": "/a"}, {"name": "b", "mountPath": "/b"}]}],
        }})),
        ALPHA => err(500, "InternalError"),
        SVC_LIST => services_reply(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(
        resolve(&snapshot)[0].issues,
        [issue(None, IssueKind::Transient)]
    );
    assert!(
        !lines(&trace).iter().any(|l| l.ends_with("beta-config")),
        "an outage is not retried name by name"
    );
}

#[tokio::test]
async fn a_401_on_a_configmap_stops_before_the_service_list() {
    let (client, trace) = serve_with(|path, _| match path {
        POD => pod_reply(),
        CM => err(401, "Unauthorized"),
        SVC_LIST => services_reply(),
        _ => err(404, "NotFound"),
    });
    let result = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await;
    assert!(
        matches!(
            result,
            Err(TopologyError::Failure(Failure::Unauthorized(_)))
        ),
        "{result:?}"
    );
    assert!(
        !lines(&trace).iter().any(|l| l.contains("/services")),
        "no request follows an authentication failure: {:?}",
        lines(&trace)
    );
}

#[tokio::test(start_paused = true)]
async fn overall_deadline_preserves_completed_mounts() {
    let (client, _) = serve_with(|path, _| match path {
        POD => pod_reply(),
        CM => ok(meta_one(meta("checkout-config", "c1", None))),
        SVC_LIST => Reply::Hang,
        _ => err(404, "NotFound"),
    });
    let limit = std::time::Duration::from_secs(1);
    let start = tokio::time::Instant::now();
    let snapshot = kybernetra_cluster::kube::read_within(
        &client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        &catalog(),
        limit,
    )
    .await
    .unwrap();
    assert_eq!(start.elapsed(), limit);
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-config"]);
    assert_eq!(branches[1].issues, [issue(None, IssueKind::Transient)]);
}

#[tokio::test]
async fn nameless_child_is_incomplete_and_cannot_be_opened() {
    let (client, _) = serve_with(|path, _| match path {
        DEPLOY => deployment_reply(),
        RS_LIST => {
            let mut child = rs_item();
            child.as_object_mut().unwrap().remove("name");
            ok(meta_list(vec![child], None))
        }
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert!(branches[0].links.is_empty());
    assert_eq!(branches[0].issues, [issue(None, IssueKind::MissingName)]);
}

#[tokio::test]
async fn missing_source_name_stops_before_any_child_request() {
    let (client, trace) = serve_with(|_, _| ok(meta_one(meta("", "d1", None))));
    for name in ["", "checkout"] {
        let result = run(
            client.clone(),
            source(Kind::Deployment, name, "d1"),
            catalog(),
        )
        .await;
        assert_eq!(result, Err(TopologyError::MissingName));
    }
    assert_eq!(lines(&trace), [format!("GET {DEPLOY}")]);
}

#[tokio::test(start_paused = true)]
async fn deadline_mid_list_keeps_earlier_pages() {
    let (client, _) = serve_with(|path, query| match path {
        DEPLOY => deployment_reply(),
        RS_LIST if query.contains("continue=t1") => Reply::Hang,
        RS_LIST => ok(meta_list(vec![rs_item()], Some("t1"))),
        _ => err(404, "NotFound"),
    });
    let snapshot = kybernetra_cluster::kube::read_within(
        &client,
        source(Kind::Deployment, "checkout", "d1"),
        &catalog(),
        std::time::Duration::from_secs(1),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f"]);
    assert_eq!(branches[0].issues, [issue(None, IssueKind::Transient)]);
}

#[tokio::test]
async fn malformed_mount_keeps_valid_projected_links() {
    let projected = |reference: k8s_openapi::serde_json::Value| {
        json!({"name":"tls","projected":{"sources":[
            {"configMap":reference}, {"configMap":{"name":"checkout-config"}}
        ]}})
    };
    for (volume, expected) in [
        (json!({"name":"tls","configMap":{}}), IssueKind::MissingName),
        (projected(json!({"name":""})), IssueKind::MissingName),
        (projected(json!({})), IssueKind::MissingName),
        (projected(json!({"name":"."})), IssueKind::InvalidName),
        (projected(json!({"name":".."})), IssueKind::InvalidName),
        (projected(json!({"name":"a/b"})), IssueKind::InvalidName),
        (projected(json!({"name":"a%b"})), IssueKind::InvalidName),
        (
            projected(json!({"name":"app config"})),
            IssueKind::InvalidName,
        ),
        (projected(json!({"name":"app?x"})), IssueKind::InvalidName),
        (projected(json!({"name":"app#x"})), IssueKind::InvalidName),
        (projected(json!({"name":"App"})), IssueKind::InvalidName),
        // Each part between dots has to start and end with a letter or digit.
        (
            projected(json!({"name":"app..config"})),
            IssueKind::InvalidName,
        ),
        (
            projected(json!({"name":"app.-config"})),
            IssueKind::InvalidName,
        ),
        (
            projected(json!({"name":"app-.config"})),
            IssueKind::InvalidName,
        ),
    ] {
        let (client, trace) = serve_with(move |path, _| match path {
            POD => {
                let Reply::Json(_, mut pod) = pod_reply() else {
                    unreachable!()
                };
                pod["spec"]["volumes"][2] = volume.clone();
                ok(pod)
            }
            CM => ok(meta_one(meta("checkout-config", "c1", None))),
            SVC_LIST => services_reply(),
            _ => err(404, "NotFound"),
        });
        let snapshot = run(
            client,
            source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
            catalog(),
        )
        .await
        .unwrap();
        let branches = resolve(&snapshot);
        assert_eq!(names(&branches[0]), ["checkout-config"]);
        assert_eq!(branches[0].issues, [issue(None, expected)]);
        let seen = trace.lock().unwrap();
        assert_eq!(
            seen.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
            [POD, CM, SVC_LIST]
        );
        assert!(seen[1].metadata_only);
    }
}

#[tokio::test]
async fn malformed_selector_links_nothing_and_spares_other_services() {
    let (client, _) = serve_with(|path, _| match path {
        POD => pod_reply(),
        CM => ok(meta_one(meta("checkout-config", "c1", None))),
        SVC_LIST => ok(
            json!({"apiVersion": "v1", "kind": "ServiceList", "metadata": {}, "items": [
                {"metadata": meta("bad", "s1", None),
                 "spec": {"selector": {"app": "checkout", "tier": 1}}},
                {"metadata": meta("good", "s2", None),
                 "spec": {"selector": {"app": "checkout"}}},
            ]}),
        ),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[1]), ["good"]);
}

#[tokio::test]
async fn service_page_failure_retains_earlier_pages() {
    let (client, _) = serve_with(|path, query| match (path, query.contains("continue=t1")) {
        (POD, _) => pod_reply(),
        (CM, _) => ok(meta_one(meta("checkout-config", "c1", None))),
        (SVC_LIST, false) => ok(
            json!({"apiVersion": "v1", "kind": "ServiceList", "metadata": {"continue": "t1"},
                   "items": [{"metadata": meta("checkout", "s1", None),
                              "spec": {"selector": {"app": "checkout"}}}]}),
        ),
        (SVC_LIST, true) => err(500, "InternalError"),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[1]), ["checkout"]);
    assert_eq!(branches[1].issues, [issue(None, IssueKind::Transient)]);
}

#[tokio::test]
async fn a_configmap_only_a_debug_container_mounts_is_still_linked() {
    let (client, _) = serve_with(|path, _| match path {
        POD => {
            let Reply::Json(_, mut pod) = pod_reply() else {
                unreachable!()
            };
            // Only an ephemeral container mounts `debug-cfg`.
            pod["spec"]["volumes"][2] =
                json!({"name": "dbg", "configMap": {"name": "debug-config"}});
            pod["spec"]["ephemeralContainers"] = json!([{"name": "debugger",
                "volumeMounts": [{"name": "dbg", "mountPath": "/dbg"}]}]);
            ok(pod)
        }
        CM => ok(meta_one(meta("checkout-config", "c1", None))),
        p if p.ends_with("/debug-config") => ok(meta_one(meta("debug-config", "c2", None))),
        SVC_LIST => services_reply(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-config", "debug-config"]);
}

/// kube refreshes an expired token inside the first request, and a plugin may
/// take longer than one request is otherwise given.
#[tokio::test(start_paused = true)]
async fn the_source_read_waits_for_a_token_refresh() {
    let (client, _) = serve_with(|path, _| match path {
        DEPLOY => {
            let Reply::Json(_, body) = deployment_reply() else {
                unreachable!()
            };
            Reply::Late(Duration::from_secs(25), body)
        }
        _ => Reply::Hang,
    });
    let start = tokio::time::Instant::now();
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    // The branches keep their own time after a slow source read.
    assert_eq!(start.elapsed(), Duration::from_secs(25 + 10));
    let branches = resolve(&snapshot);
    assert_eq!(branches[0].issues, [issue(None, IssueKind::Transient)]);
}

#[tokio::test]
async fn an_external_name_service_selects_nothing() {
    let (client, _) = serve_with(|path, _| match path {
        POD => pod_reply(),
        CM => ok(meta_one(meta("checkout-config", "c1", None))),
        SVC_LIST => ok(
            json!({"apiVersion": "v1", "kind": "ServiceList", "metadata": {}, "items": [
                {"metadata": meta("external", "s1", None),
                 "spec": {"type": "ExternalName", "externalName": "db.example",
                          "selector": {"app": "checkout"}}},
                {"metadata": meta("checkout", "s2", None),
                 "spec": {"type": "ClusterIP", "selector": {"app": "checkout"}}},
            ]}),
        ),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(names(&resolve(&snapshot)[1]), ["checkout"]);
}

/// A server that is briefly throttling answers the second time.
#[tokio::test(start_paused = true)]
async fn a_busy_answer_is_retried_within_the_read() {
    const ALPHA: &str = "/api/v1/namespaces/payments/configmaps/alpha-config";
    const BETA: &str = "/api/v1/namespaces/payments/configmaps/beta-config";
    let busy = Mutex::new(std::collections::HashSet::from([POD, ALPHA, SVC_LIST]));
    let (client, trace) = serve_with(move |path, _| {
        if busy.lock().unwrap().remove(path) {
            return err(503, "ServiceUnavailable");
        }
        match path {
            POD => ok(json!({"apiVersion": "v1", "kind": "Pod",
            "metadata": meta("checkout-7d9f-abcde", "p1", None),
            "spec": {
                "volumes": [
                    {"name": "a", "configMap": {"name": "alpha-config"}},
                    {"name": "b", "configMap": {"name": "beta-config"}},
                ],
                "containers": [{"name": "app", "volumeMounts": [
                    {"name": "a", "mountPath": "/a"}, {"name": "b", "mountPath": "/b"}]}],
            }})),
            ALPHA => ok(meta_one(meta("alpha-config", "c1", None))),
            BETA => ok(meta_one(meta("beta-config", "c2", None))),
            SVC_LIST => services_reply(),
            _ => err(404, "NotFound"),
        }
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["alpha-config", "beta-config"]);
    assert_eq!(names(&branches[1]), ["checkout"]);
    assert!(branches.iter().all(|branch| branch.issues.is_empty()));
    assert_eq!(lines(&trace).len(), 7, "{:?}", lines(&trace));
}

/// The Pod starts without an optional ConfigMap, so its absence is no fault.
/// A name that any reference requires is still missing.
#[tokio::test]
async fn an_absent_optional_configmap_is_not_reported_as_missing() {
    let (client, _) = serve_with(|path, _| match path {
        POD => ok(json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": meta("checkout-7d9f-abcde", "p1", None),
        "spec": {
            "volumes": [
                {"name": "direct", "configMap": {"name": "alpha", "optional": true}},
                {"name": "projected", "projected": {"sources": [
                    {"configMap": {"name": "beta", "optional": true}}]}},
                {"name": "loose", "configMap": {"name": "gamma", "optional": true}},
                {"name": "strict", "projected": {"sources": [
                    {"configMap": {"name": "gamma"}},
                    {"configMap": {"name": "gamma", "optional": true}}]}},
            ],
            "containers": [{"name": "app", "volumeMounts": [
                {"name": "direct", "mountPath": "/a"},
                {"name": "projected", "mountPath": "/b"},
                {"name": "loose", "mountPath": "/c"},
                {"name": "strict", "mountPath": "/d"}]}],
        }})),
        SVC_LIST => services_reply(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(
        resolve(&snapshot)[0].issues,
        [
            issue(Some("alpha"), IssueKind::MissingOptional),
            issue(Some("beta"), IssueKind::MissingOptional),
            issue(Some("gamma"), IssueKind::MissingTarget),
        ]
    );
}
