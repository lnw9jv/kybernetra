//! KubeBackend::topology against a scripted API. Every request is recorded, so
//! tests assert exact paths, methods, and that nothing else was asked for.

mod support;

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::{Request, Response};
use kube::Client;
use kube::client::Body;
use kybernetra::catalog::Resource;
use kybernetra::events::ObjectEvent;
use kybernetra::health::{Level, PodSummary};
use kybernetra::pod::{Condition, ContainerState, Ended, Now, PodState, Quoted, Resources};
use kybernetra::session::Failure;
use kybernetra::topology::{
    Branch, ContainerKind, Evidence, Issue, IssueKind, Kind, ObjectRef, PodHealth, Relation,
    Snapshot, TopologyError, Unread, resolve,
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

/// All requests but those for Events, in their order. Events are asked for at the
/// same time, so no test may count on the order between the two.
fn relation_requests(trace: &Trace) -> Vec<Seen> {
    let seen = trace.lock().unwrap();
    seen.iter().filter(|s| s.path != EVENTS).cloned().collect()
}

fn lines(trace: &Trace) -> Vec<String> {
    relation_requests(trace).iter().map(Seen::line).collect()
}

fn event_lines(trace: &Trace) -> Vec<String> {
    let seen = trace.lock().unwrap();
    let events = seen.iter().filter(|s| s.path == EVENTS);
    events.map(Seen::line).collect()
}

/// Whether ConfigMaps were asked for, and only for their metadata.
fn reads_only_metadata_of_configmaps(trace: &Trace) -> bool {
    let seen = trace.lock().unwrap();
    let mut maps = seen
        .iter()
        .filter(|s| s.path.contains("/configmaps"))
        .peekable();
    maps.peek().is_some() && maps.all(|s| s.metadata_only)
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
        res("discovery.k8s.io", "EndpointSlice", "endpointslices"),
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

fn meta_with_owners(name: &str, uid: &str, owners: &[(&str, &str, &str, &str)]) -> Value {
    let mut m = meta(name, uid, None);
    if !owners.is_empty() {
        m["ownerReferences"] = json!(
            owners
                .iter()
                .map(|(api_version, kind, name, uid)| json!({
                    "apiVersion": api_version, "kind": kind, "name": name, "uid": uid
                }))
                .collect::<Vec<_>>()
        );
    }
    m
}

/// A Pod with no volumes and no owner, unless `owners` says otherwise.
fn bare_pod(owners: &[(&str, &str, &str, &str)]) -> Reply {
    ok(json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": meta_with_owners("checkout-7d9f-abcde", "p1", owners),
        "spec": {"containers": [{"name": "app"}]}
    }))
}

fn empty_services() -> Reply {
    ok(json!({"apiVersion": "v1", "kind": "ServiceList", "metadata": {}, "items": []}))
}

fn extended_catalog() -> Vec<Resource> {
    let mut all = catalog();
    all.extend([
        res("apps", "StatefulSet", "statefulsets"),
        res("batch", "Job", "jobs"),
        res("batch", "CronJob", "cronjobs"),
        res("", "Secret", "secrets"),
    ]);
    all
}

fn object(resource: &Resource, name: &str, uid: &str) -> ObjectRef {
    ObjectRef {
        resource: resource.clone(),
        namespace: NS.into(),
        name: name.into(),
        uid: uid.into(),
    }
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
const RS: &str = "/apis/apps/v1/namespaces/payments/replicasets/checkout-7d9f";
const PODS_LIST: &str = "/api/v1/namespaces/payments/pods";
const POD: &str = "/api/v1/namespaces/payments/pods/checkout-7d9f-abcde";
const SVC: &str = "/api/v1/namespaces/payments/services/checkout";
const SVC_LIST: &str = "/api/v1/namespaces/payments/services";
const EPS_LIST: &str = "/apis/discovery.k8s.io/v1/namespaces/payments/endpointslices";
const EVENTS: &str = "/api/v1/namespaces/payments/events";
const CM: &str = "/api/v1/namespaces/payments/configmaps/checkout-config";

fn deployment_reply() -> Reply {
    ok(deployment_json(
        Some(1),
        Some(selector_labels()),
        Some(available_status()),
    ))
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
fn pod_body() -> Value {
    json!({"apiVersion": "v1", "kind": "Pod",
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
    }})
}

fn pod_reply() -> Reply {
    ok(pod_body())
}

fn services_reply() -> Reply {
    ok(
        json!({"apiVersion": "v1", "kind": "ServiceList", "metadata": {}, "items": [
            {"metadata": meta("checkout", "s1", None), "spec": {"selector": {"app": "checkout"}}},
            {"metadata": meta("ledger", "s2", None), "spec": {"selector": {"app": "ledger"}}},
        ]}),
    )
}

fn service_reply() -> Reply {
    ok(meta_one(meta("checkout", "s1", None)))
}

fn empty_events() -> Reply {
    ok(json!({"apiVersion": "v1", "kind": "EventList", "metadata": {}, "items": []}))
}

fn target(
    api_version: Option<&str>,
    kind: &str,
    namespace: Option<&str>,
    name: &str,
    uid: &str,
) -> Value {
    let mut target = json!({"kind": kind, "name": name, "uid": uid});
    if let Some(api_version) = api_version {
        target["apiVersion"] = json!(api_version);
    }
    if let Some(namespace) = namespace {
        target["namespace"] = json!(namespace);
    }
    target
}

fn endpoint(addresses: &[&str], ready: Option<bool>, target: Option<Value>) -> Value {
    let mut endpoint = json!({"addresses": addresses});
    if let Some(ready) = ready {
        endpoint["conditions"] = json!({"ready": ready});
    }
    if let Some(target) = target {
        endpoint["targetRef"] = target;
    }
    endpoint
}

fn slice(name: &str, endpoints: Vec<Value>) -> Value {
    let mut metadata = meta(name, &format!("{name}-uid"), None);
    metadata["labels"] = json!({"kubernetes.io/service-name": "checkout"});
    json!({
        "apiVersion": "discovery.k8s.io/v1",
        "kind": "EndpointSlice",
        "metadata": metadata,
        "addressType": "IPv4",
        "endpoints": endpoints,
    })
}

fn slices(items: Vec<Value>, next: Option<&str>) -> Reply {
    ok(json!({
        "apiVersion": "discovery.k8s.io/v1",
        "kind": "EndpointSliceList",
        "metadata": next.map_or(json!({}), |token| json!({"continue": token})),
        "items": items,
    }))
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
    assert_eq!(
        unknown(&snapshot),
        (Kind::ReplicaSet, Unread::UnavailableKind)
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
    assert_eq!(
        lines(&trace).len(),
        5,
        "source, three ReplicaSet pages, then Pods"
    );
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
        reads_only_metadata_of_configmaps(&trace),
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
async fn a_pod_names_its_owner_without_a_request() {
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
    assert_eq!(branches.len(), 3);
    let last = branches.last().unwrap();
    assert_eq!(last.relation, Relation::OwnedBy);
    assert_eq!(names(last), ["o"]);
    assert_eq!(last.links[0].target.uid, "rs1");
    assert_eq!(
        last.links[0].target.resource,
        res("apps", "ReplicaSet", "replicasets")
    );
    assert!(last.issues.is_empty());
    let with_owner = lines(&trace);

    let mut no_owner = pod_body();
    no_owner["metadata"]
        .as_object_mut()
        .unwrap()
        .remove("ownerReferences");
    let (client, trace) = serve_with(move |path, _| match path {
        POD => ok(no_owner.clone()),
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
    assert_eq!(branches.len(), 2, "no owner, no branch");
    assert_eq!(lines(&trace), with_owner, "naming the owner reads nothing");
}

#[tokio::test]
async fn an_owner_that_cannot_be_opened_is_only_named() {
    let mut catalog = catalog();
    let mut node = res("", "Node", "nodes");
    node.namespaced = false;
    catalog.push(node);
    let owners = [
        ("v1", "Node", "node-a", "n1"),
        ("example.io/v1", "Foo", "thing", "f1"),
        ("v1", "ConfigMap", "../../secrets/x", "c1"),
        ("extensions/v1beta1", "Deployment", "old", "d1"),
    ];
    let (client, trace) = serve_with(move |path, _| match path {
        POD => bare_pod(&owners),
        SVC_LIST => empty_services(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog,
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    let owned = branches.last().unwrap();
    assert_eq!(owned.relation, Relation::OwnedBy);
    assert!(owned.links.is_empty());
    assert_eq!(
        owned.issues,
        [
            issue(Some("Node node-a"), IssueKind::NotLinked),
            issue(Some("Foo thing"), IssueKind::NotLinked),
            issue(Some("ConfigMap ../../secrets/x"), IssueKind::NotLinked),
            issue(Some("Deployment old"), IssueKind::NotLinked),
        ]
    );
    let paths: Vec<_> = relation_requests(&trace)
        .into_iter()
        .map(|s| s.path)
        .collect();
    assert_eq!(
        paths,
        [POD.to_string(), SVC_LIST.to_string()],
        "no request for an owner that cannot be opened"
    );
}

#[tokio::test]
async fn owners_are_listed_once_and_none_has_no_branch() {
    let owners = [
        ("apps/v1", "ReplicaSet", "checkout-7d9f", "rs1"),
        ("apps/v1", "ReplicaSet", "checkout-7d9f", "rs1"),
    ];
    let (client, _) = serve_with(move |path, _| match path {
        POD => bare_pod(&owners),
        SVC_LIST => empty_services(),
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
    let owned: Vec<_> = branches
        .iter()
        .filter(|b| b.relation == Relation::OwnedBy)
        .collect();
    assert_eq!(owned.len(), 1);
    assert_eq!(names(owned[0]), ["checkout-7d9f"]);
    assert_eq!(owned[0].links[0].target.uid, "rs1");

    let (client, _) = serve_with(|path, _| match path {
        POD => bare_pod(&[]),
        SVC_LIST => empty_services(),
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
    assert!(branches.iter().all(|b| b.relation != Relation::OwnedBy));
}

#[tokio::test]
async fn owners_without_a_uid_are_each_reported() {
    let owners = [
        ("apps/v1", "ReplicaSet", "first", ""),
        ("apps/v1", "ReplicaSet", "second", ""),
        ("apps/v1", "ReplicaSet", "real", "rs1"),
    ];
    let (client, _) = serve_with(move |path, _| match path {
        POD => bare_pod(&owners),
        SVC_LIST => empty_services(),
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
    let owned = branches.last().unwrap();
    assert_eq!(owned.relation, Relation::OwnedBy);
    assert_eq!(names(owned), ["real"]);
    assert_eq!(
        owned.issues,
        [
            issue(Some("first"), IssueKind::MissingUid),
            issue(Some("second"), IssueKind::MissingUid),
        ]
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
    assert!(reads_only_metadata_of_configmaps(&trace));
    assert_eq!(event_lines(&trace).len(), 2, "one for each object");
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
    assert_eq!(event_lines(&trace).len(), 1);

    let widget = object(&res("a.example", "Widget", "widgets"), "w", "u");
    assert_eq!(
        run(client.clone(), widget, catalog()).await,
        Err(TopologyError::Unsupported)
    );
    let mut cluster_scoped = res("", "Node", "nodes");
    cluster_scoped.namespaced = false;
    let mut scoped = catalog();
    scoped.push(cluster_scoped.clone());
    let node = object(&cluster_scoped, "node-a", "n1");
    assert_eq!(
        run(client, node, scoped).await,
        Err(TopologyError::Unsupported)
    );
    assert_eq!(
        trace.lock().unwrap().len(),
        2,
        "unsupported kinds never reach the network"
    );
}

#[tokio::test]
async fn an_owner_of_another_kind_is_read_as_metadata() {
    const JOB: &str = "/apis/batch/v1/namespaces/payments/jobs/backup";
    const SECRET: &str = "/api/v1/namespaces/payments/secrets/db";
    let all = extended_catalog();
    let job = all.iter().find(|r| r.kind == "Job").unwrap();
    let secret = all.iter().find(|r| r.kind == "Secret").unwrap();

    let (client, trace) = serve_with(|path, _| match path {
        JOB => ok(meta_one(meta_with_owners(
            "backup",
            "j1",
            &[("batch/v1", "CronJob", "nightly", "cj1")],
        ))),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, object(job, "backup", "j1"), all.clone())
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].relation, Relation::OwnedBy);
    assert_eq!(names(&branches[0]), ["nightly"]);
    assert_eq!(branches[0].links[0].target.uid, "cj1");
    let seen = relation_requests(&trace);
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "GET");
    assert_eq!(seen[0].path, JOB);
    assert!(seen[0].metadata_only, "metadata only");
    assert_eq!(event_lines(&trace).len(), 1);

    let (client, trace) = serve_with(|path, _| match path {
        SECRET => ok(json!({
            "apiVersion": "v1", "kind": "Secret",
            "metadata": meta_with_owners("db", "s1", &[("apps/v1", "ReplicaSet", "db-1", "rs1")]),
            "data": {"password": SENTINEL},
            "stringData": {"password": SENTINEL},
        })),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, object(secret, "db", "s1"), all).await.unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].relation, Relation::OwnedBy);
    assert_eq!(names(&branches[0]), ["db-1"]);
    let seen = relation_requests(&trace);
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, SECRET);
    assert!(seen[0].metadata_only, "metadata only");
    assert!(
        !format!("{snapshot:?}").contains(SENTINEL),
        "the Secret's text stays out"
    );
    assert_eq!(event_lines(&trace).len(), 1);
}

#[tokio::test]
async fn an_owner_that_went_or_was_replaced_says_so() {
    const JOB: &str = "/apis/batch/v1/namespaces/payments/jobs/backup";
    let all = extended_catalog();
    let job = all.iter().find(|r| r.kind == "Job").unwrap();

    let (client, _) = serve_with(|_, _| err(404, "NotFound"));
    assert_eq!(
        run(client, object(job, "backup", "j1"), all.clone()).await,
        Err(TopologyError::Missing)
    );

    let (client, _) = serve_with(|path, _| match path {
        JOB => ok(meta_one(meta_with_owners("backup", "j2", &[]))),
        _ => err(404, "NotFound"),
    });
    assert_eq!(
        run(client, object(job, "backup", "j1"), all.clone()).await,
        Err(TopologyError::Replaced)
    );

    let (client, _) = serve_with(|_, _| err(403, "Forbidden"));
    assert!(matches!(
        run(client, object(job, "backup", "j1"), all).await,
        Err(TopologyError::Failure(Failure::Forbidden(_)))
    ));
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
        let seen = relation_requests(&trace);
        assert_eq!(
            seen.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
            [POD, CM, SVC_LIST]
        );
        assert!(reads_only_metadata_of_configmaps(&trace));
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
async fn a_service_reads_its_endpoint_slices() {
    let (client, trace) = serve_with(|path, _| match path {
        SVC => service_reply(),
        EPS_LIST => slices(
            vec![slice(
                "checkout-7d9f",
                vec![
                    endpoint(
                        &["10.1.2.11"],
                        Some(true),
                        Some(target(None, "Pod", Some(NS), "checkout-7d9f-abcde", "p1")),
                    ),
                    endpoint(
                        &["10.1.2.12"],
                        Some(false),
                        Some(target(
                            Some("v1"),
                            "Pod",
                            Some(NS),
                            "checkout-7d9f-abcdf",
                            "p2",
                        )),
                    ),
                ],
            )],
            None,
        ),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, source(Kind::Service, "checkout", "s1"), catalog())
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert_eq!(
        names(&branches[0]),
        ["checkout-7d9f-abcde", "checkout-7d9f-abcdf"]
    );
    assert_eq!(branches[0].links[0].target.uid, "p1");
    assert_eq!(branches[0].links[1].target.uid, "p2");
    assert!(matches!(
        &branches[0].links[0].evidence,
        Evidence::Endpoint(link)
            if link.addresses == vec!["10.1.2.11".to_string()] && link.ready == Some(true)
    ));
    assert!(matches!(
        &branches[0].links[1].evidence,
        Evidence::Endpoint(link)
            if link.addresses == vec!["10.1.2.12".to_string()] && link.ready == Some(false)
    ));
    assert!(branches[0].issues.is_empty());

    let seen = lines(&trace);
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0], format!("GET {SVC}"));
    assert!(
        seen[1].starts_with(&format!("GET {EPS_LIST}?")),
        "{}",
        seen[1]
    );
    assert!(
        seen[1].contains("labelSelector=kubernetes.io%2Fservice-name%3Dcheckout"),
        "{}",
        seen[1]
    );
    let eps = relation_requests(&trace)
        .into_iter()
        .find(|request| request.path == EPS_LIST)
        .expect("EndpointSlice list");
    assert!(!eps.metadata_only);
    assert_eq!(event_lines(&trace).len(), 1);
}

#[tokio::test]
async fn a_controller_target_ref_without_api_version_links_its_pod() {
    let (client, trace) = serve_with(|path, _| match path {
        SVC => service_reply(),
        EPS_LIST => slices(
            vec![slice(
                "checkout-7d9f",
                vec![
                    endpoint(
                        &["10.1.2.11"],
                        Some(true),
                        Some(target(None, "Pod", Some(NS), "checkout-7d9f-abcde", "p1")),
                    ),
                    endpoint(
                        &["10.1.2.12"],
                        Some(true),
                        Some(target(
                            Some("v1"),
                            "Pod",
                            Some(NS),
                            "checkout-7d9f-abcdf",
                            "p2",
                        )),
                    ),
                    endpoint(
                        &["10.1.2.13"],
                        Some(false),
                        Some(target(
                            Some("apps/v1"),
                            "Pod",
                            Some(NS),
                            "checkout-7d9f-abcdeg",
                            "p3",
                        )),
                    ),
                ],
            )],
            None,
        ),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, source(Kind::Service, "checkout", "s1"), catalog())
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(
        names(&branches[0]),
        ["checkout-7d9f-abcde", "checkout-7d9f-abcdf"]
    );
    assert_eq!(
        branches[0].issues,
        [issue(
            Some("Pod checkout-7d9f-abcdeg: 10.1.2.13, not ready"),
            IssueKind::NotLinked
        )]
    );
    assert_eq!(lines(&trace).len(), 2, "no request for any target");
}

#[tokio::test]
async fn a_service_without_endpoints_is_empty() {
    let (client, _) = serve_with(|path, _| match path {
        SVC => service_reply(),
        EPS_LIST => slices(vec![], None),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, source(Kind::Service, "checkout", "s1"), catalog())
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert!(branches[0].links.is_empty());
    assert!(branches[0].issues.is_empty());

    for (code, reason, expected) in [
        (403u16, "Forbidden", IssueKind::Forbidden),
        (404, "NotFound", IssueKind::UnavailableKind),
        (500, "InternalError", IssueKind::Transient),
    ] {
        let (client, _) = serve_with(move |path, _| match path {
            SVC => service_reply(),
            EPS_LIST => err(code, reason),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        });
        let snapshot = run(client, source(Kind::Service, "checkout", "s1"), catalog())
            .await
            .unwrap();
        let branches = resolve(&snapshot);
        assert!(branches[0].links.is_empty());
        assert_eq!(branches[0].issues, [issue(None, expected)]);
    }

    let (client, trace) = serve_with(|path, query| match (path, query.contains("continue=t1")) {
        (SVC, _) => service_reply(),
        (EPS_LIST, false) => slices(
            vec![slice(
                "checkout-7d9f",
                vec![endpoint(
                    &["10.1.2.11"],
                    Some(true),
                    Some(target(None, "Pod", Some(NS), "checkout-7d9f-abcde", "p1")),
                )],
            )],
            Some("t1"),
        ),
        (EPS_LIST, true) => err(500, "InternalError"),
        (EVENTS, _) => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, source(Kind::Service, "checkout", "s1"), catalog())
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f-abcde"]);
    assert_eq!(branches[0].issues, [issue(None, IssueKind::Transient)]);
    assert_eq!(lines(&trace).len(), 3);

    let (client, _) = serve_with(|path, _| match path {
        SVC => service_reply(),
        EPS_LIST => err(401, "Unauthorized"),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let result = run(client, source(Kind::Service, "checkout", "s1"), catalog()).await;
    assert!(matches!(
        result,
        Err(TopologyError::Failure(Failure::Unauthorized(_)))
    ));
}

#[tokio::test]
async fn endpoint_slices_of_a_missing_kind_are_not_listed() {
    let no_slices: Vec<_> = catalog()
        .into_iter()
        .filter(|resource| resource.plural != "endpointslices")
        .collect();
    let (client, trace) = serve_with(|path, _| match path {
        SVC => service_reply(),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, source(Kind::Service, "checkout", "s1"), no_slices)
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert!(branches[0].links.is_empty());
    assert_eq!(
        branches[0].issues,
        [issue(None, IssueKind::UnavailableKind)]
    );
    assert_eq!(lines(&trace), [format!("GET {SVC}")]);
    assert_eq!(event_lines(&trace).len(), 1);
}

#[tokio::test]
async fn endpoint_slices_without_pods_in_the_catalog_are_still_shown() {
    let no_pods: Vec<_> = catalog()
        .into_iter()
        .filter(|resource| resource.plural != "pods")
        .collect();
    let (client, trace) = serve_with(|path, _| match path {
        SVC => service_reply(),
        EPS_LIST => slices(
            vec![slice(
                "checkout-7d9f",
                vec![
                    endpoint(
                        &["10.1.2.11"],
                        Some(true),
                        Some(target(None, "Pod", Some(NS), "checkout-7d9f-abcde", "p1")),
                    ),
                    endpoint(
                        &["10.1.2.12"],
                        Some(false),
                        Some(target(None, "Pod", Some(NS), "checkout-7d9f-abcdf", "")),
                    ),
                ],
            )],
            None,
        ),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, source(Kind::Service, "checkout", "s1"), no_pods)
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert!(branches[0].links.is_empty());
    assert_eq!(
        branches[0].issues,
        [
            issue(
                Some("Pod checkout-7d9f-abcde: 10.1.2.11, ready"),
                IssueKind::NotLinked
            ),
            issue(
                Some("Pod checkout-7d9f-abcdf: 10.1.2.12, not ready"),
                IssueKind::NotLinked
            ),
        ]
    );
    let seen = lines(&trace);
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0], format!("GET {SVC}"));
    assert!(seen[1].starts_with(&format!("GET {EPS_LIST}?")));
    assert!(
        trace
            .lock()
            .unwrap()
            .iter()
            .all(|request| !request.path.contains("/pods")),
        "Pods are never read for endpoints"
    );
}

#[tokio::test]
async fn endpoints_without_a_pod_target_stay_notes_and_merge_dual_stack() {
    let (client, trace) = serve_with(|path, _| match path {
        SVC => service_reply(),
        EPS_LIST => slices(
            vec![
                slice(
                    "checkout-7d9f-a",
                    vec![
                        endpoint(&["10.1.2.99"], Some(true), None),
                        endpoint(
                            &["10.0.0.4"],
                            None,
                            Some(target(None, "Node", None, "node-a", "n1")),
                        ),
                        endpoint(
                            &["10.1.2.20"],
                            Some(true),
                            Some(target(None, "Pod", Some("other"), "name", "p20")),
                        ),
                        endpoint(
                            &["10.1.2.21"],
                            Some(false),
                            Some(target(None, "Pod", Some(NS), "../../secrets/x", "p21")),
                        ),
                        endpoint(
                            &["10.1.2.22"],
                            Some(true),
                            Some(target(
                                Some("/v1"),
                                "Pod",
                                Some(NS),
                                "checkout-7d9f-abcde",
                                "p22",
                            )),
                        ),
                        endpoint(
                            &["10.1.2.24"],
                            Some(true),
                            Some(target(
                                Some("apps/v1"),
                                "Pod",
                                Some(NS),
                                "checkout-7d9f-abcdd",
                                "p24",
                            )),
                        ),
                        endpoint(
                            &["10.1.2.23"],
                            Some(true),
                            Some(target(None, "Pod", Some(NS), "checkout\u{0007}", "p23")),
                        ),
                        endpoint(
                            &["10.1.2.25"],
                            Some(true),
                            Some(target(None, "Pod", Some(NS), "checkout-7d9f-nouid", "")),
                        ),
                        endpoint(
                            &["10.1.2.26"],
                            Some(false),
                            Some(target(None, "Pod", Some(NS), "", "p26")),
                        ),
                        endpoint(
                            &["10.1.2.11"],
                            Some(true),
                            Some(target(None, "Pod", Some(NS), "checkout-7d9f-abcde", "p1")),
                        ),
                        endpoint(
                            &["10.1.2.30"],
                            Some(true),
                            Some(target(None, "Pod", Some(NS), "ledger-5c4b-fghij", "p30")),
                        ),
                        endpoint(
                            &["10.1.2.31"],
                            None,
                            Some(target(None, "Pod", Some(NS), "refunds-9c6f-h2kqp", "p31")),
                        ),
                    ],
                ),
                slice(
                    "checkout-7d9f-b",
                    vec![
                        endpoint(
                            &["fd00::11"],
                            Some(true),
                            Some(target(None, "Pod", Some(NS), "checkout-7d9f-abcde", "p1")),
                        ),
                        endpoint(
                            &["10.1.2.32"],
                            Some(false),
                            Some(target(None, "Pod", Some(NS), "ledger-5c4b-fghij", "p30")),
                        ),
                        endpoint(
                            &["10.1.2.40"],
                            Some(true),
                            Some(target(None, "Pod", None, "checkout-7d9f-abcdf", "p40")),
                        ),
                    ],
                ),
            ],
            None,
        ),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, source(Kind::Service, "checkout", "s1"), catalog())
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert_eq!(
        names(&branches[0]),
        [
            "checkout-7d9f-abcde",
            "checkout-7d9f-abcdf",
            "ledger-5c4b-fghij",
            "refunds-9c6f-h2kqp",
        ]
    );
    let links: Vec<_> = branches[0]
        .links
        .iter()
        .map(|link| match &link.evidence {
            Evidence::Endpoint(link) => link.clone(),
            other => panic!("unexpected evidence: {other:?}"),
        })
        .collect();
    assert_eq!(
        links[0].addresses,
        vec!["10.1.2.11".to_string(), "fd00::11".to_string()]
    );
    assert_eq!(links[0].ready, Some(true));
    assert_eq!(links[1].addresses, vec!["10.1.2.40".to_string()]);
    assert_eq!(links[1].ready, Some(true));
    assert_eq!(
        links[2].addresses,
        vec!["10.1.2.30".to_string(), "10.1.2.32".to_string()]
    );
    assert_eq!(links[2].ready, None);
    assert_eq!(links[3].ready, None);
    assert_eq!(
        branches[0].issues,
        [
            issue(Some("10.1.2.99, ready"), IssueKind::NotLinked),
            issue(
                Some("Node node-a: 10.0.0.4, readiness unknown"),
                IssueKind::NotLinked
            ),
            issue(
                Some("Pod other/name: 10.1.2.20, ready"),
                IssueKind::NotLinked
            ),
            issue(
                Some("Pod ../../secrets/x: 10.1.2.21, not ready"),
                IssueKind::NotLinked
            ),
            issue(
                Some("Pod checkout-7d9f-abcde: 10.1.2.22, ready"),
                IssueKind::NotLinked
            ),
            issue(
                Some("Pod checkout-7d9f-abcdd: 10.1.2.24, ready"),
                IssueKind::NotLinked
            ),
            issue(Some("Pod checkout: 10.1.2.23, ready"), IssueKind::NotLinked),
            issue(
                Some("Pod checkout-7d9f-nouid: 10.1.2.25, ready"),
                IssueKind::NotLinked
            ),
            issue(Some("checkout-7d9f-nouid"), IssueKind::MissingUid),
            issue(Some("Pod: 10.1.2.26, not ready"), IssueKind::NotLinked),
            issue(None, IssueKind::MissingName),
        ]
    );
    assert_eq!(lines(&trace).len(), 2, "no request for any target");
}

#[tokio::test]
async fn wrong_typed_target_fields_stay_neutral_notes() {
    let (client, trace) = serve_with(|path, _| match path {
        SVC => service_reply(),
        EPS_LIST => slices(
            vec![slice(
                "checkout-7d9f",
                vec![
                    endpoint(
                        &["10.1.2.11"],
                        Some(true),
                        Some(target(None, "Pod", Some(NS), "checkout-7d9f-abcde", "p1")),
                    ),
                    endpoint(
                        &["10.1.2.12"],
                        Some(true),
                        Some(json!({
                            "apiVersion": 123,
                            "kind": "Pod",
                            "namespace": NS,
                            "name": "checkout-7d9f-abcde",
                            "uid": "p1",
                        })),
                    ),
                    endpoint(
                        &["10.1.2.13"],
                        Some(false),
                        Some(json!({
                            "kind": "Pod",
                            "namespace": false,
                            "name": "checkout-7d9f-abcde",
                            "uid": "p1",
                        })),
                    ),
                    endpoint(
                        &["10.1.2.14"],
                        Some(true),
                        Some(json!({
                            "kind": 5,
                            "namespace": NS,
                            "name": "checkout-7d9f-abcde",
                            "uid": "p1",
                        })),
                    ),
                    endpoint(
                        &["10.1.2.15"],
                        Some(true),
                        Some(json!({
                            "kind": "Pod",
                            "namespace": NS,
                            "name": 7,
                            "uid": "p1",
                        })),
                    ),
                    endpoint(
                        &["10.1.2.16"],
                        Some(true),
                        Some(json!({
                            "kind": "Pod",
                            "namespace": NS,
                            "name": "checkout-7d9f-abcde",
                            "uid": 9,
                        })),
                    ),
                ],
            )],
            None,
        ),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, source(Kind::Service, "checkout", "s1"), catalog())
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert_eq!(names(&branches[0]), ["checkout-7d9f-abcde"]);
    assert_eq!(branches[0].links.len(), 1);
    assert!(matches!(
        &branches[0].links[0].evidence,
        Evidence::Endpoint(link)
            if link.addresses == vec!["10.1.2.11".to_string()] && link.ready == Some(true)
    ));
    assert_eq!(
        branches[0].issues,
        [
            issue(
                Some("Pod checkout-7d9f-abcde: 10.1.2.12, ready"),
                IssueKind::NotLinked
            ),
            issue(
                Some("Pod checkout-7d9f-abcde: 10.1.2.13, not ready"),
                IssueKind::NotLinked
            ),
            issue(
                Some("checkout-7d9f-abcde: 10.1.2.14, ready"),
                IssueKind::NotLinked
            ),
            issue(Some("Pod: 10.1.2.15, ready"), IssueKind::NotLinked),
            issue(
                Some("Pod checkout-7d9f-abcde: 10.1.2.16, ready"),
                IssueKind::NotLinked
            ),
        ]
    );
    assert_eq!(lines(&trace).len(), 2, "no request for any target");
}

#[tokio::test]
async fn wrong_typed_endpoints_are_incomplete_and_keep_other_slices() {
    let mut bad = slice("checkout-7d9f-bad", vec![]);
    bad["endpoints"] = json!({});
    let good = slice(
        "checkout-7d9f-good",
        vec![endpoint(
            &["10.1.2.11"],
            Some(true),
            Some(target(None, "Pod", Some(NS), "checkout-7d9f-abcde", "p1")),
        )],
    );
    let (client, trace) = serve_with(move |path, _| match path {
        SVC => service_reply(),
        EPS_LIST => slices(vec![bad.clone(), good.clone()], None),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, source(Kind::Service, "checkout", "s1"), catalog())
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert_eq!(names(&branches[0]), ["checkout-7d9f-abcde"]);
    assert_eq!(branches[0].links.len(), 1);
    assert_eq!(branches[0].issues, [issue(None, IssueKind::Transient)]);
    assert_eq!(lines(&trace).len(), 2, "no request for any target");

    let mut only_bad = slice("checkout-7d9f-bad", vec![]);
    only_bad["endpoints"] = json!("not a list");
    let (client, _) = serve_with(move |path, _| match path {
        SVC => service_reply(),
        EPS_LIST => slices(vec![only_bad.clone()], None),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, source(Kind::Service, "checkout", "s1"), catalog())
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert!(branches[0].links.is_empty());
    assert_eq!(branches[0].issues, [issue(None, IssueKind::Transient)]);
}

#[tokio::test]
async fn duplicate_transient_issues_are_merged_but_other_failures_stay() {
    let mut bad = slice("checkout-7d9f-bad", vec![]);
    bad["endpoints"] = json!({});

    // First page malformed, next page fails with 500: one Incomplete, not two.
    let (client, _) = serve_with(
        move |path, query| match (path, query.contains("continue=t1")) {
            (SVC, _) => service_reply(),
            (EPS_LIST, false) => slices(vec![bad.clone()], Some("t1")),
            (EPS_LIST, true) => err(500, "InternalError"),
            (EVENTS, _) => empty_events(),
            _ => err(404, "NotFound"),
        },
    );
    let snapshot = run(client, source(Kind::Service, "checkout", "s1"), catalog())
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert!(branches[0].links.is_empty());
    assert_eq!(branches[0].issues, [issue(None, IssueKind::Transient)]);

    // First page malformed, next page forbidden: both kinds stay.
    let mut bad = slice("checkout-7d9f-bad", vec![]);
    bad["endpoints"] = json!({});
    let (client, _) = serve_with(
        move |path, query| match (path, query.contains("continue=t1")) {
            (SVC, _) => service_reply(),
            (EPS_LIST, false) => slices(vec![bad.clone()], Some("t1")),
            (EPS_LIST, true) => err(403, "Forbidden"),
            (EVENTS, _) => empty_events(),
            _ => err(404, "NotFound"),
        },
    );
    let snapshot = run(client, source(Kind::Service, "checkout", "s1"), catalog())
        .await
        .unwrap();
    let branches = resolve(&snapshot);
    assert!(branches[0].links.is_empty());
    assert_eq!(
        branches[0].issues,
        [
            issue(None, IssueKind::Transient),
            issue(None, IssueKind::Forbidden),
        ]
    );
}

#[tokio::test]
async fn service_endpoint_reads_stay_in_namespace_and_read_only() {
    let (client, trace) = serve_with(|path, _| match path {
        SVC => service_reply(),
        EPS_LIST => slices(
            vec![slice(
                "checkout-7d9f",
                vec![endpoint(
                    &["10.1.2.11"],
                    Some(true),
                    Some(target(None, "Pod", Some(NS), "checkout-7d9f-abcde", "p1")),
                )],
            )],
            None,
        ),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    run(client, source(Kind::Service, "checkout", "s1"), catalog())
        .await
        .unwrap();
    let seen = trace.lock().unwrap();
    assert!(!seen.is_empty());
    for request in seen.iter() {
        assert_eq!(request.method, "GET");
        assert!(
            request.path.contains("/namespaces/payments/"),
            "{}",
            request.path
        );
        assert!(!request.path.contains("/pods") && !request.path.contains("secrets"));
    }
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

// ---- volume claims ---------------------------------------------------------

const PVC_PREFIX: &str = "/api/v1/namespaces/payments/persistentvolumeclaims/";

fn catalog_with_claims() -> Vec<Resource> {
    let mut all = catalog();
    all.push(res("", "PersistentVolumeClaim", "persistentvolumeclaims"));
    all
}

/// A claim whose annotations hold `SENTINEL`, with an optional phase.
fn claim(name: &str, uid: &str, phase: Option<&str>) -> Value {
    let mut value = json!({
        "apiVersion": "v1",
        "kind": "PersistentVolumeClaim",
        "metadata": {
            "name": name,
            "namespace": NS,
            "uid": uid,
            "annotations": {"example.com/secret": SENTINEL},
        },
    });
    if let Some(phase) = phase {
        value["status"] = json!({"phase": phase});
    }
    value
}

fn pod_body_with_spec(spec: Value) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": meta("checkout-7d9f-abcde", "p1", None),
        "spec": spec,
    })
}

fn branch(branches: &[Branch], relation: Relation) -> &Branch {
    branches
        .iter()
        .find(|branch| branch.relation == relation)
        .unwrap_or_else(|| panic!("no {relation:?} branch in {branches:?}"))
}

fn claim_evidence(branch: &Branch) -> BTreeMap<String, String> {
    branch
        .links
        .iter()
        .map(|link| {
            let text = match &link.evidence {
                Evidence::Claim(claim) => claim.text(),
                other => panic!("unexpected evidence: {other:?}"),
            };
            (link.target.name.clone(), text)
        })
        .collect()
}

#[tokio::test]
async fn a_pod_reads_each_claim_once() {
    let pod = pod_body_with_spec(json!({
        "volumes": [
            {"name": "data", "persistentVolumeClaim": {"claimName": "shared"}},
            {"name": "again", "persistentVolumeClaim": {"claimName": "shared"}},
            {"name": "raw", "persistentVolumeClaim": {"claimName": "disk"}},
            {"name": "idle", "persistentVolumeClaim": {"claimName": "idle"}},
        ],
        "containers": [{
            "name": "app",
            "volumeMounts": [
                {"name": "data", "mountPath": "/data"},
                {"name": "again", "mountPath": "/again"},
            ],
            "volumeDevices": [{"name": "raw", "devicePath": "/dev/xvda"}],
        }],
    }));
    let (client, trace) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
        Some("shared") => ok(claim("shared", "pvc-shared", Some("Bound"))),
        Some("disk") => ok(claim("disk", "pvc-disk", Some("Bound"))),
        Some("idle") => ok(claim("idle", "pvc-idle", Some("Pending"))),
        _ => match path {
            POD => ok(pod.clone()),
            SVC_LIST => empty_services(),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        },
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog_with_claims(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    let claims = branch(&branches, Relation::Claims);
    assert_eq!(names(claims), ["disk", "idle", "shared"]);
    assert!(claims.issues.is_empty());
    assert_eq!(
        claim_evidence(claims),
        BTreeMap::from([
            ("disk".into(), "Bound, used at /dev/xvda".into()),
            (
                "idle".into(),
                "Pending, not mounted by any container".into()
            ),
            ("shared".into(), "Bound, used at /again, /data".into()),
        ])
    );
    let claim_requests: Vec<_> = relation_requests(&trace)
        .into_iter()
        .filter(|request| request.path.starts_with(PVC_PREFIX))
        .collect();
    assert_eq!(claim_requests.len(), 3, "{claim_requests:?}");
    assert!(claim_requests.iter().all(|request| !request.metadata_only));
    assert!(
        relation_requests(&trace)
            .iter()
            .all(|request| request.path != PVC_PREFIX.trim_end_matches('/')),
        "no claim list"
    );
    assert!(!format!("{snapshot:?}").contains(SENTINEL));
}

#[tokio::test]
async fn a_refused_claim_hides_no_other() {
    let pod = pod_body_with_spec(json!({
        "volumes": [
            {"name": "a", "persistentVolumeClaim": {"claimName": "a"}},
            {"name": "b", "persistentVolumeClaim": {"claimName": "b"}},
        ],
        "containers": [{"name": "app", "volumeMounts": [
            {"name": "a", "mountPath": "/a"},
            {"name": "b", "mountPath": "/b"},
        ]}],
    }));
    let (client, trace) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
        Some("a") => err(403, "Forbidden"),
        Some("b") => ok(claim("b", "pvc-b", Some("Bound"))),
        _ => match path {
            POD => ok(pod.clone()),
            SVC_LIST => empty_services(),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        },
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog_with_claims(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    let claims = branch(&branches, Relation::Claims);
    assert_eq!(names(claims), ["b"]);
    assert_eq!(claims.issues, [issue(Some("a"), IssueKind::Forbidden)]);
    let asked: Vec<_> = lines(&trace)
        .into_iter()
        .filter(|line| line.contains(PVC_PREFIX))
        .collect();
    assert_eq!(asked.len(), 2, "{asked:?}");
}

#[tokio::test]
async fn a_missing_claim_is_not_a_refused_one() {
    let pod = pod_body_with_spec(json!({
        "volumes": [{"name": "data", "persistentVolumeClaim": {"claimName": "missing"}}],
        "containers": [{"name": "app"}],
    }));
    let (client, _) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
        Some("missing") => err(404, "NotFound"),
        _ => match path {
            POD => ok(pod.clone()),
            SVC_LIST => empty_services(),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        },
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog_with_claims(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    let claims = branch(&branches, Relation::Claims);
    assert!(claims.links.is_empty());
    assert_eq!(
        claims.issues,
        [issue(Some("missing"), IssueKind::MissingTarget)]
    );
}

#[tokio::test]
async fn a_missing_claim_does_not_hide_the_next() {
    let pod = pod_body_with_spec(json!({
        "volumes": [
            {"name": "a", "persistentVolumeClaim": {"claimName": "missing"}},
            {"name": "b", "persistentVolumeClaim": {"claimName": "present"}},
        ],
        "containers": [{"name": "app", "volumeMounts": [
            {"name": "a", "mountPath": "/a"},
            {"name": "b", "mountPath": "/b"},
        ]}],
    }));
    let (client, _) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
        Some("missing") => err(404, "NotFound"),
        Some("present") => ok(claim("present", "pvc-present", Some("Bound"))),
        _ => match path {
            POD => ok(pod.clone()),
            SVC_LIST => empty_services(),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        },
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog_with_claims(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    let claims = branch(&branches, Relation::Claims);
    assert_eq!(names(claims), ["present"]);
    assert_eq!(
        claims.issues,
        [issue(Some("missing"), IssueKind::MissingTarget)]
    );
}

#[tokio::test]
async fn a_busy_server_is_asked_again_for_the_same_claim() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let pod = pod_body_with_spec(json!({
        "volumes": [
            {"name": "data", "persistentVolumeClaim": {"claimName": "shared"}},
            {"name": "again", "persistentVolumeClaim": {"claimName": "shared"}},
        ],
        "containers": [{"name": "app", "volumeMounts": [
            {"name": "data", "mountPath": "/data"},
            {"name": "again", "mountPath": "/again"},
        ]}],
    }));
    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = attempts.clone();
    let (client, trace) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
        Some("shared") => {
            if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                err(503, "ServiceUnavailable")
            } else {
                ok(claim("shared", "pvc-shared", Some("Bound")))
            }
        }
        _ => match path {
            POD => ok(pod.clone()),
            SVC_LIST => empty_services(),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        },
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog_with_claims(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    let claims = branch(&branches, Relation::Claims);
    assert_eq!(names(claims), ["shared"]);
    assert!(claims.issues.is_empty());
    assert_eq!(
        claim_evidence(claims)["shared"],
        "Bound, used at /again, /data"
    );
    let asked: Vec<_> = lines(&trace)
        .into_iter()
        .filter(|line| line.contains(PVC_PREFIX))
        .collect();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0], asked[1]);
}

#[tokio::test]
async fn an_answer_about_another_claim_is_not_linked() {
    let pod = pod_body_with_spec(json!({
        "volumes": [
            {"name": "a", "persistentVolumeClaim": {"claimName": "data-a"}},
            {"name": "b", "persistentVolumeClaim": {"claimName": "data-b"}},
        ],
        "containers": [{"name": "app", "volumeMounts": [
            {"name": "a", "mountPath": "/a"},
            {"name": "b", "mountPath": "/b"},
        ]}],
    }));
    let (client, _) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
        Some("data-a") => ok(claim("data-b", "pvc-b", Some("Bound"))),
        Some("data-b") => ok(claim("data-b", "pvc-b", Some("Bound"))),
        _ => match path {
            POD => ok(pod.clone()),
            SVC_LIST => empty_services(),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        },
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog_with_claims(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    let claims = branch(&branches, Relation::Claims);
    assert_eq!(names(claims), ["data-b"]);
    assert_eq!(claim_evidence(claims)["data-b"], "Bound, used at /b");
    assert_eq!(claims.issues, [issue(Some("data-a"), IssueKind::Transient)]);
}

#[tokio::test]
async fn an_answer_from_another_namespace_is_not_linked() {
    let pod = pod_body_with_spec(json!({
        "volumes": [
            {"name": "a", "persistentVolumeClaim": {"claimName": "data-a"}},
            {"name": "b", "persistentVolumeClaim": {"claimName": "data-b"}},
        ],
        "containers": [{"name": "app", "volumeMounts": [
            {"name": "a", "mountPath": "/a"},
            {"name": "b", "mountPath": "/b"},
        ]}],
    }));
    let mut wrong = claim("data-a", "pvc-a", Some("Bound"));
    wrong["metadata"]["namespace"] = json!("other");
    let (client, _) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
        Some("data-a") => ok(wrong.clone()),
        Some("data-b") => ok(claim("data-b", "pvc-b", Some("Bound"))),
        _ => match path {
            POD => ok(pod.clone()),
            SVC_LIST => empty_services(),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        },
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog_with_claims(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    let claims = branch(&branches, Relation::Claims);
    assert_eq!(names(claims), ["data-b"]);
    assert_eq!(claims.issues, [issue(Some("data-a"), IssueKind::Transient)]);
}

#[tokio::test]
async fn a_claim_without_a_uid_is_not_linked() {
    for (volume, claim_name, ephemeral) in [
        (
            json!({"name": "data", "persistentVolumeClaim": {"claimName": "data"}}),
            "data",
            false,
        ),
        (
            json!({"name": "scratch", "ephemeral": {}}),
            "checkout-7d9f-abcde-scratch",
            true,
        ),
    ] {
        let pod = pod_body_with_spec(json!({
            "volumes": [volume],
            "containers": [{"name": "app", "volumeMounts": [{
                "name": if ephemeral { "scratch" } else { "data" },
                "mountPath": "/data",
            }]}],
        }));
        let response = claim(claim_name, "", Some("Bound"));
        let (client, _) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
            Some(name) if name == claim_name => ok(response.clone()),
            _ => match path {
                POD => ok(pod.clone()),
                SVC_LIST => empty_services(),
                EVENTS => empty_events(),
                _ => err(404, "NotFound"),
            },
        });
        let snapshot = run(
            client,
            source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
            catalog_with_claims(),
        )
        .await
        .unwrap();
        let branches = resolve(&snapshot);
        let claims = branch(&branches, Relation::Claims);
        assert!(claims.links.is_empty(), "{claim_name}");
        assert_eq!(
            claims.issues,
            [issue(Some(claim_name), IssueKind::MissingUid)],
            "{claim_name}"
        );
    }
}

#[tokio::test]
async fn an_outage_stops_the_claims_and_keeps_the_rest() {
    let pod = pod_body_with_spec(json!({
        "volumes": [
            {"name": "a", "persistentVolumeClaim": {"claimName": "a"}},
            {"name": "b", "persistentVolumeClaim": {"claimName": "b"}},
            {"name": "c", "persistentVolumeClaim": {"claimName": "c"}},
        ],
        "containers": [{"name": "app", "volumeMounts": [
            {"name": "a", "mountPath": "/a"},
            {"name": "b", "mountPath": "/b"},
            {"name": "c", "mountPath": "/c"},
        ]}],
    }));
    let (client, trace) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
        Some("a") => ok(claim("a", "pvc-a", Some("Bound"))),
        Some("b") => Reply::NetworkLoss,
        Some("c") => ok(claim("c", "pvc-c", Some("Bound"))),
        _ => match path {
            POD => ok(pod.clone()),
            SVC_LIST => services_reply(),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        },
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog_with_claims(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    let claims = branch(&branches, Relation::Claims);
    assert_eq!(names(claims), ["a"]);
    assert_eq!(claims.issues, [issue(None, IssueKind::Transient)]);
    let selected = branch(&branches, Relation::SelectedBy);
    assert_eq!(names(selected), ["checkout"]);
    assert!(selected.issues.is_empty());
    assert!(
        lines(&trace).iter().all(|line| !line.ends_with("/c")),
        "an outage stops the rest"
    );
}

#[tokio::test(start_paused = true)]
async fn slow_claims_do_not_cost_the_services() {
    let pod = json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": meta(
            "checkout-7d9f-abcde",
            "p1",
            Some(("apps/v1", "ReplicaSet", "rs1")),
        ),
        "spec": {
            "volumes": [
                {"name": "cfg", "configMap": {"name": "checkout-config"}},
                {"name": "a", "persistentVolumeClaim": {"claimName": "a"}},
                {"name": "b", "persistentVolumeClaim": {"claimName": "b"}},
                {"name": "c", "persistentVolumeClaim": {"claimName": "c"}},
            ],
            "containers": [{"name": "app", "volumeMounts": [
                {"name": "cfg", "mountPath": "/etc/checkout"},
                {"name": "a", "mountPath": "/a"},
                {"name": "b", "mountPath": "/b"},
                {"name": "c", "mountPath": "/c"},
            ]}],
        },
    });
    let (client, _) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
        Some("a") => ok(claim("a", "pvc-a", Some("Bound"))),
        Some("b") => Reply::Hang,
        Some("c") => ok(claim("c", "pvc-c", Some("Bound"))),
        _ => match path {
            POD => ok(pod.clone()),
            CM => ok(meta_one(meta("checkout-config", "c1", None))),
            SVC_LIST => services_reply(),
            EVENTS => event_list(vec![event("e.1", json!({}))], None),
            _ => err(404, "NotFound"),
        },
    });
    let limit = std::time::Duration::from_millis(200);
    let start = tokio::time::Instant::now();
    let snapshot = kybernetra_cluster::kube::read_within(
        &client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        &catalog_with_claims(),
        limit,
    )
    .await
    .unwrap();
    assert!(start.elapsed() >= limit);
    let branches = resolve(&snapshot);
    assert_eq!(
        branches
            .iter()
            .map(|branch| branch.relation)
            .collect::<Vec<_>>(),
        [
            Relation::Mounts,
            Relation::Claims,
            Relation::SelectedBy,
            Relation::OwnedBy,
        ]
    );
    assert_eq!(names(&branches[0]), ["checkout-config"]);
    assert_eq!(names(&branches[1]), ["a"]);
    assert_eq!(branches[1].issues, [issue(None, IssueKind::Transient)]);
    assert_eq!(names(&branches[2]), ["checkout"]);
    assert!(branches[2].issues.is_empty());
    assert_eq!(snapshot.events.newest.len(), 1);
    assert_eq!(snapshot.events.issue, None);
}

#[tokio::test]
async fn dropping_the_read_stops_the_claims() {
    let pod = pod_body_with_spec(json!({
        "volumes": [
            {"name": "a", "persistentVolumeClaim": {"claimName": "a"}},
            {"name": "b", "persistentVolumeClaim": {"claimName": "b"}},
        ],
        "containers": [{"name": "app", "volumeMounts": [
            {"name": "a", "mountPath": "/a"},
            {"name": "b", "mountPath": "/b"},
        ]}],
    }));
    let (client, trace) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
        Some("a") => Reply::Hang,
        Some("b") => ok(claim("b", "pvc-b", Some("Bound"))),
        _ => match path {
            POD => ok(pod.clone()),
            SVC_LIST => empty_services(),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        },
    });
    let backend = backend(client);
    let request = backend.topology(
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog_with_claims().into(),
    );
    let mut request = Box::pin(request);
    assert!(futures::poll!(&mut request).is_pending());
    tokio::time::timeout(Duration::from_secs(2), async {
        while backend.active_requests() != 1 {
            tokio::task::yield_now().await;
        }
        while !trace
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.path.ends_with("/a"))
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("claim GET starts");

    drop(request);
    tokio::time::timeout(Duration::from_secs(2), async {
        while backend.active_requests() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("worker stops after drop");
    assert!(
        trace
            .lock()
            .unwrap()
            .iter()
            .all(|request| !request.path.ends_with("/b")),
        "b was never asked for"
    );
}

#[tokio::test]
async fn an_expired_login_during_claims_ends_the_read() {
    let pod = pod_body_with_spec(json!({
        "volumes": [
            {"name": "a", "persistentVolumeClaim": {"claimName": "a"}},
            {"name": "b", "persistentVolumeClaim": {"claimName": "b"}},
        ],
        "containers": [{"name": "app", "volumeMounts": [
            {"name": "a", "mountPath": "/a"},
            {"name": "b", "mountPath": "/b"},
        ]}],
    }));
    let (client, trace) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
        Some("a") => err(401, "Unauthorized"),
        Some("b") => ok(claim("b", "pvc-b", Some("Bound"))),
        _ => match path {
            POD => ok(pod.clone()),
            SVC_LIST => empty_services(),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        },
    });
    let result = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog_with_claims(),
    )
    .await;
    assert!(matches!(
        result,
        Err(TopologyError::Failure(Failure::Unauthorized(_)))
    ));
    assert!(
        trace
            .lock()
            .unwrap()
            .iter()
            .all(|request| !request.path.ends_with("/b")),
        "no claim is read after an authentication failure"
    );
}

#[tokio::test]
async fn an_ephemeral_claim_belongs_to_its_pod() {
    let claim_name = "checkout-7d9f-abcde-scratch";
    let pod = pod_body_with_spec(json!({
        "volumes": [{"name": "scratch", "ephemeral": {}}],
        "containers": [{"name": "app", "volumeMounts": [
            {"name": "scratch", "mountPath": "/scratch"},
        ]}],
    }));
    let cases = [
        (Some("p1"), Some(true), true),
        (None, None, false),
        (Some("p1"), Some(false), false),
        (Some("p1"), None, false),
        (Some("p0"), Some(true), false),
    ];
    for (owner_uid, controller, should_link) in cases {
        let mut response = claim(claim_name, "pvc-scratch", Some("Bound"));
        if let Some(owner_uid) = owner_uid {
            let mut owner = json!({
                "apiVersion": "v1",
                "kind": "Pod",
                "name": "checkout-7d9f-abcde",
                "uid": owner_uid,
            });
            if let Some(controller) = controller {
                owner["controller"] = json!(controller);
            }
            response["metadata"]["ownerReferences"] = json!([owner]);
        }
        let pod = pod.clone();
        let (client, _) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
            Some(name) if name == claim_name => ok(response.clone()),
            _ => match path {
                POD => ok(pod.clone()),
                SVC_LIST => empty_services(),
                EVENTS => empty_events(),
                _ => err(404, "NotFound"),
            },
        });
        let snapshot = run(
            client,
            source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
            catalog_with_claims(),
        )
        .await
        .unwrap();
        let branches = resolve(&snapshot);
        let claims = branch(&branches, Relation::Claims);
        if should_link {
            assert_eq!(names(claims), [claim_name]);
            assert!(claims.issues.is_empty());
        } else {
            assert!(claims.links.is_empty());
            assert_eq!(
                claims.issues,
                [issue(Some(claim_name), IssueKind::NotOwned)]
            );
        }
        assert!(!format!("{snapshot:?}").contains(SENTINEL));
    }
}

#[tokio::test]
async fn a_direct_reference_survives_an_ephemeral_conflict() {
    let claim_name = "checkout-7d9f-abcde-scratch";
    let pod = pod_body_with_spec(json!({
        "volumes": [
            {"name": "data", "persistentVolumeClaim": {"claimName": claim_name}},
            {"name": "scratch", "ephemeral": {}},
        ],
        "containers": [{"name": "app", "volumeMounts": [
            {"name": "data", "mountPath": "/data"},
            {"name": "scratch", "mountPath": "/scratch"},
        ]}],
    }));
    let (client, trace) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
        Some(name) if name == claim_name => ok(claim(claim_name, "pvc-scratch", Some("Bound"))),
        _ => match path {
            POD => ok(pod.clone()),
            SVC_LIST => empty_services(),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        },
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog_with_claims(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    let claims = branch(&branches, Relation::Claims);
    assert_eq!(names(claims), [claim_name]);
    assert_eq!(claim_evidence(claims)[claim_name], "Bound, used at /data");
    assert_eq!(
        claims.issues,
        [issue(Some(claim_name), IssueKind::NotOwned)]
    );
    let asked = lines(&trace)
        .into_iter()
        .filter(|line| line.contains(PVC_PREFIX))
        .count();
    assert_eq!(asked, 1, "one read for both references");
}

#[tokio::test]
async fn a_claim_being_deleted_is_terminating() {
    let pod = pod_body_with_spec(json!({
        "volumes": [{"name": "data", "persistentVolumeClaim": {"claimName": "data"}}],
        "containers": [{"name": "app", "volumeMounts": [
            {"name": "data", "mountPath": "/data"},
        ]}],
    }));
    let cases = [
        (Some("Bound"), Some("2026-12-31T12:00:00Z"), "Terminating"),
        (None, None, ""),
    ];
    for (phase, deletion, expected) in cases {
        let mut response = claim("data", "pvc-data", phase);
        if let Some(deletion) = deletion {
            response["metadata"]["deletionTimestamp"] = json!(deletion);
        }
        let pod = pod.clone();
        let (client, _) = serve_with(move |path, _| match path.strip_prefix(PVC_PREFIX) {
            Some("data") => ok(response.clone()),
            _ => match path {
                POD => ok(pod.clone()),
                SVC_LIST => empty_services(),
                EVENTS => empty_events(),
                _ => err(404, "NotFound"),
            },
        });
        let snapshot = run(
            client,
            source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
            catalog_with_claims(),
        )
        .await
        .unwrap();
        let branches = resolve(&snapshot);
        let claims = branch(&branches, Relation::Claims);
        let Evidence::Claim(link) = &claims.links[0].evidence else {
            panic!("unexpected evidence");
        };
        assert_eq!(link.state, expected);
    }
}

#[tokio::test]
async fn a_claim_name_that_is_a_path_is_not_read() {
    let pod = pod_body_with_spec(json!({
        "volumes": [{"name": "data", "persistentVolumeClaim": {
            "claimName": "../secrets/x"
        }}],
        "containers": [{"name": "app"}],
    }));
    let (client, trace) = serve_with(move |path, _| match path {
        POD => ok(pod.clone()),
        SVC_LIST => empty_services(),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
        catalog_with_claims(),
    )
    .await
    .unwrap();
    let branches = resolve(&snapshot);
    let claims = branch(&branches, Relation::Claims);
    assert!(claims.links.is_empty());
    assert_eq!(claims.issues, [issue(None, IssueKind::InvalidName)]);
    assert!(
        relation_requests(&trace)
            .iter()
            .all(|request| !request.path.starts_with(PVC_PREFIX)),
        "invalid claim names never reach the network"
    );
}

#[tokio::test]
async fn a_pod_without_claims_asks_for_none() {
    let pod = pod_body_with_spec(json!({"containers": [{"name": "app"}]}));
    for catalog in [catalog_with_claims(), catalog()] {
        let pod = pod.clone();
        let (client, trace) = serve_with(move |path, _| match path {
            POD => ok(pod.clone()),
            SVC_LIST => empty_services(),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        });
        let snapshot = run(
            client,
            source(Kind::Pod, "checkout-7d9f-abcde", "p1"),
            catalog,
        )
        .await
        .unwrap();
        let branches = resolve(&snapshot);
        assert!(
            branches
                .iter()
                .all(|branch| branch.relation != Relation::Claims)
        );
        assert!(
            relation_requests(&trace)
                .iter()
                .all(|request| !request.path.starts_with(PVC_PREFIX))
        );
    }
}

#[tokio::test]
async fn claims_without_their_kind_are_unavailable() {
    let pod = pod_body_with_spec(json!({
        "volumes": [{"name": "data", "persistentVolumeClaim": {"claimName": "data"}}],
        "containers": [{"name": "app"}],
    }));
    let (client, trace) = serve_with(move |path, _| match path {
        POD => ok(pod.clone()),
        SVC_LIST => empty_services(),
        EVENTS => empty_events(),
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
    let claims = branch(&branches, Relation::Claims);
    assert!(claims.links.is_empty());
    assert_eq!(claims.issues, [issue(None, IssueKind::UnavailableKind)]);
    assert!(
        relation_requests(&trace)
            .iter()
            .all(|request| !request.path.starts_with(PVC_PREFIX))
    );
}

// ---- events ----------------------------------------------------------------

const POD_NAME: &str = "checkout-7d9f-abcde";
/// 2026-12-31 12:00:00 UTC.
const NOON: i64 = 1_798_718_400;

fn pod() -> ObjectRef {
    source(Kind::Pod, POD_NAME, "p1")
}

/// An Event of the Pod `p1`, with `more` over what every one has.
fn event(name: &str, more: Value) -> Value {
    let mut event = json!({
        "metadata": {"name": name, "namespace": NS},
        "involvedObject": {"kind": "Pod", "name": POD_NAME, "namespace": NS, "uid": "p1"},
        "type": "Normal", "reason": "Started", "message": "Started container app",
        "source": {"component": "kubelet"},
    });
    for (key, value) in more.as_object().unwrap() {
        event[key] = value.clone();
    }
    event
}

fn event_list(items: Vec<Value>, next: Option<&str>) -> Reply {
    ok(json!({"apiVersion": "v1", "kind": "EventList",
        "metadata": next.map_or(json!({}), |t| json!({"continue": t})), "items": items}))
}

/// The Pod `p1` with both its links; `events` answers for its Events.
fn serve_events(events: impl Fn(&str) -> Reply + Send + 'static) -> (Client, Trace) {
    serve_with(move |path, query| match path {
        POD => pod_reply(),
        CM => ok(meta_one(meta("checkout-config", "c1", None))),
        SVC_LIST => services_reply(),
        EVENTS => events(query),
        _ => err(404, "NotFound"),
    })
}

fn assert_links(snapshot: &Snapshot) {
    let branches = resolve(snapshot);
    assert_eq!(names(&branches[0]), ["checkout-config"]);
    assert_eq!(names(&branches[1]), ["checkout"]);
    assert!(branches.iter().all(|b| b.issues.is_empty()));
}

fn event_names(snapshot: &Snapshot) -> Vec<&str> {
    let events = snapshot.events.newest.iter();
    events.map(|e| e.name.as_str()).collect()
}

/// The Events of the Pod, all of which the server gives on one page.
async fn events_of(items: Vec<Value>) -> Vec<ObjectEvent> {
    let (client, _) = serve_events(move |_| event_list(items.clone(), None));
    let snapshot = run(client, pod(), catalog()).await.unwrap();
    assert_eq!(snapshot.events.issue, None);
    snapshot.events.newest
}

#[tokio::test]
async fn events_are_asked_for_by_uid() {
    let (client, trace) = serve_events(|_| event_list(vec![event("e.1", json!({}))], None));
    let snapshot = run(client, pod(), catalog()).await.unwrap();
    assert_links(&snapshot);
    assert_eq!(event_names(&snapshot), ["e.1"]);
    let asked = event_lines(&trace);
    assert_eq!(asked.len(), 1, "{asked:?}");
    let query = asked[0].replace("%3D", "=");
    assert!(
        query.contains("fieldSelector=involvedObject.uid=p1"),
        "{query}"
    );
    assert!(query.contains("limit=500"), "{query}");
}

#[tokio::test]
async fn events_of_another_object_are_dropped() {
    let about = |name: &str, uid: &str| json!({"involvedObject": {"name": name, "uid": uid}});
    let events = events_of(vec![
        event("own.1", about(POD_NAME, "p1")),
        event("recreated.1", about(POD_NAME, "p0")),
        event("other.1", about("ledger", "p1")),
    ])
    .await;
    let names: Vec<_> = events.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["own.1"]);
}

#[tokio::test]
async fn a_static_pod_is_matched_by_its_mirror_annotation() {
    for (annotation, uid) in [("abc123", "abc123"), ("", "p1"), ("x,type=Normal", "p1")] {
        let (client, trace) = serve_with(move |path, _| match path {
            POD => {
                let Reply::Json(_, mut pod) = pod_reply() else {
                    unreachable!()
                };
                pod["metadata"]["annotations"] = json!({"kubernetes.io/config.mirror": annotation});
                ok(pod)
            }
            EVENTS => event_list(
                vec![event(
                    "e.1",
                    json!({"involvedObject": {"name": POD_NAME, "uid": uid}}),
                )],
                None,
            ),
            _ => err(404, "NotFound"),
        });
        let snapshot = run(client, pod(), catalog()).await.unwrap();
        assert_eq!(event_names(&snapshot), ["e.1"], "{annotation:?}");
        let asked = event_lines(&trace)[0].replace("%3D", "=");
        let selector = format!("fieldSelector=involvedObject.uid={uid}");
        assert!(
            asked.split(['?', '&']).any(|part| part == selector),
            "{asked}"
        );
    }
}

#[tokio::test]
async fn event_times_and_counts_follow_kubectl() {
    let events = events_of(vec![
        event(
            "series",
            json!({"count": 1, "eventTime": "2026-12-31T11:00:00.250000Z",
                "series": {"count": 7, "lastObservedTime": "2026-12-31T12:00:00.900000Z"}}),
        ),
        event(
            "counted",
            json!({"count": 12, "eventTime": null, "firstTimestamp": "2026-12-31T11:00:00Z",
                "lastTimestamp": "2026-12-31T11:55:00Z"}),
        ),
        event(
            "single",
            json!({"eventTime": "2026-12-31T11:50:00.500000Z", "lastTimestamp": null}),
        ),
        event("old", json!({"firstTimestamp": "2026-12-31T11:40:00Z"})),
        event("timeless", json!({})),
    ])
    .await;
    let told: Vec<_> = events
        .iter()
        .map(|e| (e.name.as_str(), e.first, e.last, e.count))
        .collect();
    let at = |seconds: i64, micros: i64| Some((NOON + seconds) * 1_000_000 + micros);
    assert_eq!(
        told,
        [
            ("series", at(-3600, 250_000), at(0, 900_000), 7),
            ("counted", at(-3600, 0), at(-300, 0), 12),
            ("single", at(-600, 500_000), at(-600, 500_000), 1),
            ("old", at(-1200, 0), at(-1200, 0), 1),
            ("timeless", None, None, 1),
        ]
    );
}

/// A name as client-go makes it, `millis` after noon.
fn made_at(millis: i64) -> String {
    format!("{POD_NAME}.{:x}", (NOON * 1000 + millis) * 1_000_000)
}

#[tokio::test]
async fn events_of_one_second_are_in_the_order_they_happened() {
    const SECOND: &str = "2026-12-31T12:00:00Z";
    let whole = |reason: &str, millis| {
        event(
            &made_at(millis),
            json!({"reason": reason, "firstTimestamp": SECOND, "lastTimestamp": SECOND}),
        )
    };
    let events = events_of(vec![
        whole("Pulled", 600),
        whole("Started", 800),
        event(
            &made_at(500),
            json!({"reason": "Scheduled", "eventTime": "2026-12-31T12:00:00.500000Z"}),
        ),
        whole("Created", 700),
        event(
            &made_at(100),
            json!({"reason": "Series", "eventTime": "2026-12-31T12:00:00.100000Z",
                "series": {"count": 2, "lastObservedTime": "2026-12-31T12:00:00.900000Z"}}),
        ),
    ])
    .await;
    let reasons: Vec<_> = events.iter().map(|e| e.reason.as_str()).collect();
    assert_eq!(
        reasons,
        ["Series", "Started", "Created", "Pulled", "Scheduled"]
    );
}

#[tokio::test]
async fn a_name_refines_only_its_own_second() {
    for name in [
        made_at(700),
        "checkout.0b4e9d0c-6f6e-4a55-9d55-0a4f3c1b2a99".into(),
        "checkout".into(),
        "checkout.ffffffffffffffffffff".into(),
        "checkout.".into(),
    ] {
        let later = json!({"lastTimestamp": "2026-12-31T12:05:00Z"});
        let events = events_of(vec![event(&name, later)]).await;
        assert_eq!(events[0].last, Some((NOON + 300) * 1_000_000), "{name}");
    }
}

#[tokio::test]
async fn the_newest_event_may_be_on_the_last_page() {
    let (client, trace) = serve_events(|query| {
        if query.contains("continue=t1") {
            let newest = json!({"lastTimestamp": "2026-12-31T12:00:00Z"});
            return event_list(vec![event("newest", newest)], None);
        }
        let old = json!({"lastTimestamp": "2026-12-31T11:00:00Z"});
        let old = (0..500).map(|i| event(&format!("old-{i:03}"), old.clone()));
        event_list(old.collect(), Some("t1"))
    });
    let snapshot = run(client, pod(), catalog()).await.unwrap();
    assert_eq!(event_lines(&trace).len(), 2);
    assert!(event_lines(&trace)[1].contains("fieldSelector="));
    assert_eq!(event_names(&snapshot)[0], "newest");
    assert_eq!(snapshot.events.newest.len(), 50);
    assert_eq!(snapshot.events.older, 451);
}

#[tokio::test]
async fn only_the_path_of_a_container_names_one() {
    for (path, container) in [
        ("spec.containers{app}", Some("app")),
        ("spec.initContainers{init}", Some("init")),
        ("spec.ephemeralContainers{debug}", Some("debug")),
        ("spec.volumes{data}", None),
        ("spec.containers{}", None),
        ("spec.containers{app", None),
        ("spec.containers[0]", None),
    ] {
        let about = json!({"name": POD_NAME, "uid": "p1", "fieldPath": path});
        let events = events_of(vec![event("e", json!({"involvedObject": about}))]).await;
        assert_eq!(events[0].container.as_deref(), container, "{path}");
    }
}

#[tokio::test]
async fn an_event_is_reduced_to_what_is_shown() {
    let events = events_of(vec![
        event(
            "c",
            json!({"involvedObject": {"name": POD_NAME, "uid": "p1",
                    "fieldPath": "spec.containers{app}"},
                "reportingComponent": "ignored", "message": "a\n\u{1b}[31mb\tc"}),
        ),
        event(
            "b",
            json!({"source": {}, "reportingComponent": "default-scheduler",
                "message": "é".repeat(1025)}),
        ),
        event("a", json!({"message": "é".repeat(1024)})),
    ])
    .await;
    assert_eq!(events[0].container.as_deref(), Some("app"));
    assert_eq!(events[0].source, "kubelet");
    assert_eq!(events[0].message, "a\nb    c");
    assert_eq!(events[1].container, None);
    assert_eq!(events[1].source, "default-scheduler");
    assert_eq!(events[1].message, format!("{}\u{2026}", "é".repeat(1024)));
    assert_eq!(events[2].message, "é".repeat(1024));
}

#[tokio::test]
async fn events_that_cannot_be_read_hide_no_link() {
    let lost = || Reply::NetworkLoss;
    let replies: [(fn() -> Reply, IssueKind); 4] = [
        (|| err(403, "Forbidden"), IssueKind::Forbidden),
        (|| err(404, "NotFound"), IssueKind::UnavailableKind),
        (|| err(500, "InternalError"), IssueKind::Transient),
        (lost, IssueKind::Transient),
    ];
    for (reply, kind) in replies {
        let (client, _) = serve_events(move |_| reply());
        let snapshot = run(client, pod(), catalog()).await.unwrap();
        assert_links(&snapshot);
        assert_eq!(snapshot.events.issue, Some(kind));
        assert!(snapshot.events.newest.is_empty());
        assert!(!format!("{snapshot:?}").contains(SENTINEL));
    }
}

#[tokio::test]
async fn a_401_on_events_ends_the_read() {
    let (client, _) = serve_events(|_| err(401, "Unauthorized"));
    let result = run(client, pod(), catalog()).await;
    assert!(
        matches!(
            result,
            Err(TopologyError::Failure(Failure::Unauthorized(_)))
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_second_page_of_events_that_fails_keeps_the_first() {
    let (client, _) = serve_events(|query| match query.contains("continue=t1") {
        false => event_list(vec![event("e.1", json!({}))], Some("t1")),
        true => err(500, "InternalError"),
    });
    let snapshot = run(client, pod(), catalog()).await.unwrap();
    assert_eq!(event_names(&snapshot), ["e.1"]);
    assert_eq!(snapshot.events.issue, Some(IssueKind::Transient));
}

#[tokio::test(start_paused = true)]
async fn events_and_relationships_are_read_together() {
    let (client, _) = serve_with(|path, _| match path {
        POD => pod_reply(),
        CM => ok(meta_one(meta("checkout-config", "c1", None))),
        _ => Reply::Hang,
    });
    let start = tokio::time::Instant::now();
    let snapshot = run(client, pod(), catalog()).await.unwrap();
    assert_eq!(start.elapsed(), Duration::from_secs(10));
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-config"]);
    assert_eq!(branches[1].issues, [issue(None, IssueKind::Transient)]);
    assert_eq!(snapshot.events.issue, Some(IssueKind::Transient));
}

#[tokio::test]
async fn a_replaced_or_missing_object_asks_for_no_events() {
    let replaced = || ok(meta_one(meta("checkout", "recreated", None)));
    let missing = || err(404, "NotFound");
    let answers: [(fn() -> Reply, TopologyError); 2] = [
        (replaced, TopologyError::Replaced),
        (missing, TopologyError::Missing),
    ];
    for (reply, error) in answers {
        let (client, trace) = serve_with(move |path, _| match path {
            DEPLOY => reply(),
            _ => event_list(vec![], None),
        });
        let checkout = source(Kind::Deployment, "checkout", "d1");
        assert_eq!(run(client, checkout, catalog()).await, Err(error));
        assert_eq!(lines(&trace), [format!("GET {DEPLOY}")]);
        assert!(event_lines(&trace).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn slow_pages_of_events_end_at_the_deadline() {
    let page = Mutex::new(0);
    let (client, _) = serve_events(move |_| {
        let mut page = page.lock().unwrap();
        *page += 1;
        let Reply::Json(_, body) =
            event_list(vec![event(&format!("e.{page}"), json!({}))], Some("more"))
        else {
            unreachable!()
        };
        Reply::Late(Duration::from_secs(9), body)
    });
    let start = tokio::time::Instant::now();
    let snapshot = run(client, pod(), catalog()).await.unwrap();
    assert_eq!(start.elapsed(), Duration::from_secs(30));
    assert_links(&snapshot);
    assert_eq!(event_names(&snapshot), ["e.3", "e.2", "e.1"]);
    assert_eq!(snapshot.events.issue, Some(IssueKind::Transient));
}

// ---- the state of a Pod ----------------------------------------------------

/// A Pod with this spec and status, read together with its links.
async fn state_of(spec: Value, status: Value) -> Snapshot {
    let pod_body = json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": meta(POD_NAME, "p1", None), "spec": spec, "status": status});
    let (client, _) = serve_with(move |path, _| match path {
        POD => ok(pod_body.clone()),
        CM => ok(meta_one(meta("checkout-config", "c1", None))),
        SVC_LIST => services_reply(),
        _ => err(404, "NotFound"),
    });
    run(client, pod(), catalog()).await.unwrap()
}

fn state(snapshot: &Snapshot) -> &PodState {
    let pod = snapshot.source.pod.as_ref().expect("pod facts");
    pod.state.as_ref().expect("a state")
}

fn one_container() -> Value {
    json!({"nodeName": "node-b", "containers": [{"name": "app"}]})
}

/// `HH:MM:SS` on the day of [`NOON`].
fn day(time: &str) -> String {
    format!("2026-12-31T{time}Z")
}

fn quoted(text: &str) -> Quoted {
    Quoted(text.into())
}

#[tokio::test]
async fn an_unschedulable_pod_keeps_its_message() {
    let snapshot = state_of(
        json!({"containers": [{"name": "app"}, {"name": "proxy"}]}),
        json!({"phase": "Pending", "conditions": [{
            "type": "PodScheduled", "status": "False", "reason": "Unschedulable",
            "message": "0/3 nodes are available", "lastTransitionTime": day("12:00:00")}]}),
    )
    .await;
    let state = state(&snapshot);
    assert_eq!(
        state.conditions,
        [Condition {
            kind: "PodScheduled".into(),
            status: "False".into(),
            reason: "Unschedulable".into(),
            message: quoted("0/3 nodes are available"),
            since: Some(NOON),
        }]
    );
    let containers: Vec<_> = state
        .containers
        .iter()
        .map(|c| (c.name.as_str(), &c.now))
        .collect();
    assert_eq!(
        containers,
        [("app", &Now::NotStarted), ("proxy", &Now::NotStarted)]
    );
    assert_eq!(state.phase, "Pending");
}

#[tokio::test]
async fn a_state_that_is_missing_is_unknown() {
    let snapshot = state_of(
        json!({"nodeName": "node-b", "containers": [{"name": "app"}, {"name": "proxy"}]}),
        json!({"containerStatuses": [{"name": "app", "restartCount": 3, "ready": false,
            "lastState": {"terminated": {"exitCode": 137, "reason": "OOMKilled"}}}]}),
    )
    .await;
    let [app, proxy] = &state(&snapshot).containers[..] else {
        panic!("two containers")
    };
    assert_eq!((&app.now, app.restarts), (&Now::Unknown, 3));
    assert_eq!(app.last.as_ref().unwrap().reason, "OOMKilled");
    assert_eq!((&proxy.now, &proxy.last), (&Now::Unknown, &None));

    let snapshot = state_of(
        json!({"containers": [{"name": "app"}]}),
        json!({"containerStatuses": [{"name": "app", "state": {}}]}),
    )
    .await;
    assert_eq!(state(&snapshot).containers[0].now, Now::Unknown);
}

#[tokio::test]
async fn every_kind_of_container_has_its_own_state() {
    let snapshot = state_of(
        json!({"nodeName": "node-b",
            "containers": [{"name": "app"}],
            "initContainers": [{"name": "migrate"}, {"name": "proxy", "restartPolicy": "Always"}],
            "ephemeralContainers": [{"name": "debug"}]}),
        json!({"phase": "Running",
            "initContainerStatuses": [
                {"name": "proxy", "ready": true, "restartCount": 1,
                    "state": {"running": {"startedAt": day("12:01:00")}}},
                {"name": "migrate", "ready": true, "restartCount": 0,
                    "state": {"terminated": {"exitCode": 0, "reason": "Completed",
                        "startedAt": day("12:00:00"), "finishedAt": day("12:00:30")}}}],
            "containerStatuses": [{"name": "app", "ready": false, "restartCount": 14,
                "state": {"waiting": {"reason": "CrashLoopBackOff", "message": "back-off"}},
                "lastState": {"terminated": {"exitCode": 137, "signal": 9, "reason": "OOMKilled",
                    "startedAt": day("12:02:00"), "finishedAt": day("12:03:00")}}}],
            "ephemeralContainerStatuses": [{"name": "debug", "ready": false, "restartCount": 0,
                "state": {"running": {"startedAt": day("12:04:00")}}}]}),
    )
    .await;
    let container = |name: &str, kind, now| ContainerState {
        name: name.into(),
        kind,
        sidecar: false,
        ready: false,
        restarts: 0,
        now,
        last: None,
        image: String::new(),
        image_id: String::new(),
        resources: Default::default(),
    };
    let migrated = Ended {
        reason: "Completed".into(),
        message: quoted(""),
        exit_code: Some(0),
        signal: None,
        started: Some(NOON),
        finished: Some(NOON + 30),
    };
    let killed = Ended {
        reason: "OOMKilled".into(),
        exit_code: Some(137),
        signal: Some(9),
        started: Some(NOON + 120),
        finished: Some(NOON + 180),
        ..migrated.clone()
    };
    let running = |after: i64| Now::Running {
        since: Some(NOON + after),
    };
    let waiting = Now::Waiting {
        reason: "CrashLoopBackOff".into(),
        message: quoted("back-off"),
    };
    assert_eq!(
        state(&snapshot).containers,
        [
            ContainerState {
                ready: true,
                ..container("migrate", ContainerKind::Init, Now::Ended(migrated))
            },
            ContainerState {
                sidecar: true,
                ready: true,
                restarts: 1,
                ..container("proxy", ContainerKind::Init, running(60))
            },
            ContainerState {
                restarts: 14,
                last: Some(killed),
                ..container("app", ContainerKind::Regular, waiting)
            },
            container("debug", ContainerKind::Ephemeral, running(240)),
        ]
    );
}

/// The library reads a missing exit code as 0, which would be a success.
#[tokio::test]
async fn a_missing_exit_code_is_not_zero() {
    let ended = |code: Option<Value>| {
        let mut ended = json!({"reason": "Error", "finishedAt": day("12:00:00")});
        if let Some(code) = code {
            ended["exitCode"] = code;
        }
        json!({"terminated": ended})
    };
    for (code, expected) in [
        (None, None),
        (Some(Value::Null), None),
        (Some(json!(0)), Some(0)),
    ] {
        let status = json!({"containerStatuses": [{"name": "app",
            "state": ended(code.clone()), "lastState": ended(code)}]});
        let snapshot = state_of(one_container(), status).await;
        let app = &state(&snapshot).containers[0];
        let Now::Ended(now) = &app.now else {
            panic!("{app:?}")
        };
        for ended in [now, app.last.as_ref().unwrap()] {
            assert_eq!(ended.exit_code, expected);
            assert_eq!(ended.reason, "Error");
            assert_eq!(ended.finished, Some(NOON));
        }
    }

    let snapshot = state_of(
        json!({"nodeName": "node-b", "containers": [{"name": "app"}, {"name": "proxy"}]}),
        json!({"containerStatuses": [
            {"name": "proxy", "state": ended(None)},
            {"name": "app", "state": ended(Some(json!(2)))}]}),
    )
    .await;
    let codes = state(&snapshot).containers.iter().map(|c| match &c.now {
        Now::Ended(ended) => ended.exit_code,
        other => panic!("{other:?}"),
    });
    assert_eq!(codes.collect::<Vec<_>>(), [Some(2), None]);
}

#[tokio::test]
async fn a_condition_is_dated_by_its_last_transition() {
    let snapshot = state_of(
        one_container(),
        json!({"conditions": [
            {"type": "Ready", "status": "True",
                "lastProbeTime": day("12:05:00"), "lastTransitionTime": day("12:00:00")},
            {"type": "Initialized", "status": "True", "lastProbeTime": day("12:05:00")}]}),
    )
    .await;
    let since: Vec<_> = state(&snapshot)
        .conditions
        .iter()
        .map(|c| c.since)
        .collect();
    assert_eq!(since, [Some(NOON), None]);
}

#[tokio::test]
async fn an_evicted_pod_says_why() {
    let text = "The node was low on resource: memory.";
    let status = json!({"phase": "Failed", "reason": "Evicted", "message": text});
    let snapshot = state_of(one_container(), status).await;
    let evicted = state(&snapshot);
    assert_eq!(evicted.phase, "Failed");
    assert_eq!(evicted.reason, "Evicted");
    assert_eq!(evicted.message, quoted(text));

    let snapshot = state_of(one_container(), json!({"message": text})).await;
    let unnamed = state(&snapshot);
    assert_eq!(
        (unnamed.reason.as_str(), &unnamed.message.0[..]),
        ("", text)
    );
}

#[tokio::test]
async fn a_long_reason_is_cut() {
    for (length, shown) in [
        (128, "é".repeat(128)),
        (129, format!("{}\u{2026}", "é".repeat(128))),
    ] {
        let reason = "é".repeat(length);
        let snapshot = state_of(
            one_container(),
            json!({"reason": reason,
                "conditions": [{"type": "Ready", "status": "False", "reason": reason}],
                "containerStatuses": [{"name": "app",
                    "state": {"waiting": {"reason": reason}},
                    "lastState": {"terminated": {"exitCode": 1, "reason": reason}}}]}),
        )
        .await;
        let state = state(&snapshot);
        let app = &state.containers[0];
        let Now::Waiting {
            reason: waiting, ..
        } = &app.now
        else {
            panic!("{app:?}")
        };
        let last = &app.last.as_ref().unwrap().reason;
        for reason in [&state.reason, &state.conditions[0].reason, waiting, last] {
            assert_eq!(*reason, shown);
        }
    }
}

/// A crash ends with its cause, so the end is what is kept.
#[tokio::test]
async fn a_termination_message_keeps_its_end() {
    let kept = "é".repeat(1024);
    for (waits, waited, stopped, end) in [
        (
            "é".repeat(1025),
            format!("{kept}\u{2026}"),
            format!("a{kept}"),
            format!("\u{2026}{kept}"),
        ),
        (kept.clone(), kept.clone(), kept.clone(), kept.clone()),
        (
            "a\n\u{1b}[31mb".into(),
            "a\nb".into(),
            "a\n\u{1b}[31mb\n".into(),
            "a\nb".into(),
        ),
    ] {
        let snapshot = state_of(
            one_container(),
            json!({"containerStatuses": [{"name": "app",
                "state": {"waiting": {"message": waits}},
                "lastState": {"terminated": {"exitCode": 1, "message": stopped}}}]}),
        )
        .await;
        let app = &state(&snapshot).containers[0];
        let Now::Waiting { message, .. } = &app.now else {
            panic!("{app:?}")
        };
        assert_eq!(message.0, waited);
        assert_eq!(app.last.as_ref().unwrap().message.0, end);
    }
}

#[tokio::test]
async fn debug_shows_no_message_of_a_container() {
    let ended = json!({"terminated":
        {"exitCode": 137, "reason": "OOMKilled", "message": SENTINEL}});
    let snapshot = state_of(
        json!({"nodeName": "node-b", "containers": [
            {"name": "app", "command": [SENTINEL], "args": [SENTINEL],
                "env": [{"name": "TOKEN", "value": SENTINEL}]},
            {"name": "proxy"}]}),
        json!({"message": SENTINEL,
            "conditions": [{"type": "Ready", "status": "False", "message": SENTINEL}],
            "containerStatuses": [
                {"name": "app", "state": {"waiting": {"message": SENTINEL}}, "lastState": ended},
                {"name": "proxy", "state": ended}]}),
    )
    .await;
    assert_eq!(state(&snapshot).message, quoted(SENTINEL), "it is kept");
    let text = format!("{snapshot:?}");
    assert!(!text.contains(SENTINEL), "{text}");
    assert!(text.contains("OOMKilled"), "{text}");
}

#[tokio::test]
async fn a_pod_keeps_its_images_and_resources() {
    let snapshot = state_of(
        json!({"nodeName": "node-b",
            "resources": {"limits": {"memory": "1Gi"}},
            "containers": [
                {"name": "app", "image": "registry.example/app:v2", "resources": {
                    "requests": {"memory": "128Mi", "cpu": "100m"},
                    "limits": {"memory": "256Mi"}}},
                {"name": "proxy", "image": "registry.example/proxy:v1"}]}),
        json!({"podIP": "10.1.2.3", "qosClass": "Burstable", "containerStatuses": [
            {"name": "app", "image": "other", "imageID": "registry.example/app@sha256:0a"}]}),
    )
    .await;
    let state = state(&snapshot);
    assert_eq!(
        (state.node.as_str(), state.ip.as_str(), state.qos.as_str()),
        ("node-b", "10.1.2.3", "Burstable")
    );
    let amounts = |of: &[(&str, &str)]| -> BTreeMap<String, String> {
        of.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    assert_eq!(state.resources.limits, amounts(&[("memory", "1Gi")]));
    assert_eq!(state.resources.requests, amounts(&[]));
    let [app, proxy] = &state.containers[..] else {
        panic!("two containers")
    };
    assert_eq!(app.image, "registry.example/app:v2", "the one asked for");
    assert_eq!(app.image_id, "registry.example/app@sha256:0a");
    assert_eq!(
        app.resources,
        Resources {
            requests: amounts(&[("cpu", "100m"), ("memory", "128Mi")]),
            limits: amounts(&[("memory", "256Mi")]),
        }
    );
    assert_eq!(proxy.image, "registry.example/proxy:v1");
    assert_eq!(
        (proxy.image_id.as_str(), &proxy.resources),
        ("", &Resources::default())
    );
}

#[tokio::test]
async fn what_a_new_pod_does_not_have_is_empty() {
    let snapshot = state_of(
        json!({"containers": [{"name": "app"}]}),
        json!({"podIP": "no"}),
    )
    .await;
    let state = state(&snapshot);
    assert_eq!(
        (state.node.as_str(), state.ip.as_str(), state.qos.as_str()),
        ("", "", "")
    );
}

/// Cut names would make the two resources one.
#[tokio::test]
async fn long_names_are_kept_whole() {
    let prefix = format!("{}.example/", "a".repeat(140));
    let (one, two) = (format!("{prefix}one"), format!("{prefix}two"));
    let node = format!("{}.node", "n".repeat(200));
    let mut requests = json!({});
    requests[&one] = json!("1");
    requests[&two] = json!("2");
    let snapshot = state_of(
        json!({"nodeName": node, "containers": [
            {"name": "app", "resources": {"requests": requests}}]}),
        json!({}),
    )
    .await;
    let state = state(&snapshot);
    assert_eq!(state.node, node);
    let kept = &state.containers[0].resources.requests;
    assert_eq!(
        *kept,
        BTreeMap::from([(one, "1".into()), (two, "2".into())])
    );
}

#[tokio::test]
async fn annotations_are_kept_out_of_debug() {
    const APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";
    let long = "x".repeat(1025);
    let mut body = json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": meta(POD_NAME, "p1", None), "spec": one_container()});
    body["metadata"]["annotations"] = json!({"z.example/token": SENTINEL, APPLIED: SENTINEL,
        "a.example/long": long, "b.example/lines": "one\n\u{1b}[31mtwo"});
    let (client, _) = serve_with(move |path, _| match path {
        POD => ok(body.clone()),
        SVC_LIST => services_reply(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(client, pod(), catalog()).await.unwrap();
    let kept = &snapshot.source.pod.as_ref().unwrap().annotations;
    let keys: Vec<_> = kept.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "a.example/long",
            "b.example/lines",
            APPLIED,
            "z.example/token"
        ]
    );
    assert_eq!(kept[0].1.0, format!("{}\u{2026}", "x".repeat(1024)));
    assert!(kept[1].1.0.starts_with("one\n") && !kept[1].1.0.contains('\u{1b}'));
    assert_eq!(kept[2].1.0, "Not shown here. The YAML has it.");
    assert_eq!(kept[3].1.0, SENTINEL, "it is kept");
    assert!(!format!("{snapshot:?}").contains(SENTINEL));
}

#[tokio::test]
async fn a_status_that_does_not_parse_hides_no_link() {
    let spec = json!({
        "volumes": [{"name": "cfg", "configMap": {"name": "checkout-config"}}],
        "containers": [{"name": "app",
            "volumeMounts": [{"name": "cfg", "mountPath": "/etc/checkout"}]}]});
    let broken = state_of(spec.clone(), json!({"containerStatuses": "x"})).await;
    assert_eq!(broken.source.pod.as_ref().unwrap().state, None);
    let absent = state_of(spec, Value::Null).await;
    assert_eq!(state(&absent).containers[0].now, Now::NotStarted);
    for snapshot in [broken, absent] {
        let branches = resolve(&snapshot);
        assert_eq!(names(&branches[0]), ["checkout-config"]);
        assert_eq!(names(&branches[1]), ["checkout"]);
    }
}

/// A list that is `null` is one that is empty, and hides nothing beside it.
#[tokio::test]
async fn status_lists_that_are_null_hide_nothing() {
    let lists = json!({
        "conditions": [{"type": "PodScheduled", "status": "False",
            "message": "0/3 nodes are available"}],
        "initContainerStatuses": null,
        "containerStatuses": null,
        "ephemeralContainerStatuses": null});
    for (node, now) in [
        (Value::Null, Now::NotStarted),
        (json!("node-b"), Now::Unknown),
    ] {
        let spec = json!({"nodeName": node,
            "initContainers": [{"name": "migrate"}],
            "containers": [{"name": "app"}],
            "ephemeralContainers": [{"name": "debug"}]});
        let snapshot = state_of(spec, lists.clone()).await;
        let state = state(&snapshot);
        assert_eq!(
            state.conditions[0].message,
            quoted("0/3 nodes are available")
        );
        let containers = state.containers.iter().map(|c| (c.name.as_str(), &c.now));
        assert_eq!(
            containers.collect::<Vec<_>>(),
            [("migrate", &now), ("app", &now), ("debug", &now)]
        );
    }

    let unlisted = state_of(
        one_container(),
        json!({"phase": "Running", "conditions": null}),
    )
    .await;
    assert!(state(&unlisted).conditions.is_empty());
    assert_eq!(state(&unlisted).phase, "Running");
}

// ---- workload health -------------------------------------------------------

fn owner_ref(api_version: &str, kind: &str, name: &str, uid: &str, controller: bool) -> Value {
    json!({
        "apiVersion": api_version,
        "kind": kind,
        "name": name,
        "uid": uid,
        "controller": controller,
    })
}

fn controlled_meta(name: &str, uid: &str, controller: Option<(&str, &str, &str, &str)>) -> Value {
    let mut metadata = meta(name, uid, None);
    if let Some((api_version, kind, owner_name, owner_uid)) = controller {
        metadata["ownerReferences"] =
            json!([owner_ref(api_version, kind, owner_name, owner_uid, true,)]);
    }
    metadata
}

fn deployment_json(replicas: Option<i32>, selector: Option<Value>, status: Option<Value>) -> Value {
    let mut spec = json!({});
    if let Some(replicas) = replicas {
        spec["replicas"] = json!(replicas);
    }
    if let Some(selector) = selector {
        spec["selector"] = selector;
    }
    let mut object = json!({
        "apiVersion": "apps/v1",
        "kind": "Deployment",
        "metadata": meta("checkout", "d1", None),
        "spec": spec,
    });
    if let Some(status) = status {
        object["status"] = status;
    }
    object
}

fn available_status() -> Value {
    json!({
        "readyReplicas": 1,
        "updatedReplicas": 1,
        "availableReplicas": 1,
        "replicas": 1,
        "observedGeneration": 1,
        "conditions": [{"type": "Progressing", "status": "True", "reason": "NewReplicaSetAvailable"}],
    })
}

fn updating_status() -> Value {
    json!({
        "readyReplicas": 0,
        "updatedReplicas": 0,
        "availableReplicas": 0,
        "replicas": 0,
        "observedGeneration": 1,
        "conditions": [{"type": "Progressing", "status": "True", "reason": "ReplicaSetUpdated"}],
    })
}

fn selector_labels() -> Value {
    json!({"matchLabels": {"app": "checkout"}})
}

fn deployment_with(selector: Value) -> Reply {
    ok(deployment_json(
        Some(1),
        Some(selector),
        Some(available_status()),
    ))
}

fn rs_object(
    name: &str,
    uid: &str,
    replicas: i32,
    controller: Option<(&str, &str, &str, &str)>,
) -> Value {
    json!({
        "apiVersion": "apps/v1",
        "kind": "ReplicaSet",
        "metadata": controlled_meta(name, uid, controller),
        "spec": {"replicas": replicas, "selector": selector_labels()},
    })
}

fn rs_metadata(name: &str, uid: &str, controller: Option<(&str, &str, &str, &str)>) -> Value {
    controlled_meta(name, uid, controller)
}

fn pod_json(
    name: &str,
    uid: &str,
    owners: Vec<Value>,
    ready: Option<bool>,
    phase: &str,
    waiting: Option<&str>,
    deleting: bool,
) -> Value {
    let mut metadata = meta(name, uid, None);
    metadata["labels"] = json!({"app": "checkout"});
    metadata["annotations"] = json!({"example/token": SENTINEL});
    if !owners.is_empty() {
        metadata["ownerReferences"] = json!(owners);
    }
    if deleting {
        metadata["deletionTimestamp"] = json!("2026-12-31T12:00:00Z");
    }
    let conditions = match ready {
        Some(true) => json!([{"type": "Ready", "status": "True"}]),
        Some(false) => json!([{"type": "Ready", "status": "False"}]),
        None => json!([]),
    };
    let container_status = match waiting {
        Some(reason) => json!({
            "name": "app",
            "ready": false,
            "state": {"waiting": {"reason": reason, "message": SENTINEL}},
        }),
        None => json!({
            "name": "app",
            "ready": true,
            "state": {"running": {}},
        }),
    };
    let mut status = json!({
        "phase": phase,
        "conditions": conditions,
        "containerStatuses": [container_status],
    });
    if phase == "Failed" {
        status["reason"] = json!("Evicted");
    }
    json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": metadata,
        "spec": {
            "containers": [{
                "name": "app",
                "env": [{"name": "TOKEN", "value": SENTINEL}],
            }],
        },
        "status": status,
    })
}

fn pod_meta(name: &str, uid: &str, controller: Option<(&str, &str, &str, &str)>) -> Value {
    controlled_meta(name, uid, controller)
}

fn pod_list(items: Vec<Value>, next: Option<&str>) -> Reply {
    ok(json!({
        "apiVersion": "v1",
        "kind": "PodList",
        "metadata": next.map_or(json!({}), |token| json!({"continue": token})),
        "items": items,
    }))
}

fn known(snapshot: &Snapshot) -> &PodSummary {
    match snapshot.pod_health.as_ref().expect("pod health") {
        PodHealth::Known(summary) => summary,
        other => panic!("expected known health, got {other:?}"),
    }
}

fn unknown(snapshot: &Snapshot) -> (Kind, Unread) {
    match snapshot.pod_health.as_ref().expect("pod health") {
        PodHealth::Unknown(kind, unread) => (*kind, *unread),
        other => panic!("expected unknown health, got {other:?}"),
    }
}

fn rs_owned_pod(name: &str, uid: &str) -> Value {
    pod_json(
        name,
        uid,
        vec![owner_ref(
            "apps/v1",
            "ReplicaSet",
            "checkout-7d9f",
            "rs1",
            true,
        )],
        Some(true),
        "Running",
        None,
        false,
    )
}

#[tokio::test]
async fn workload_health_requests_whole_sources_and_one_selector_list() {
    let (client, trace) = serve_with(|path, _| match path {
        DEPLOY => ok(deployment_json(
            Some(1),
            Some(selector_labels()),
            Some(available_status()),
        )),
        RS_LIST => ok(meta_list(
            vec![
                rs_metadata(
                    "checkout-a",
                    "rs1",
                    Some(("apps/v1", "Deployment", "checkout", "d1")),
                ),
                rs_metadata(
                    "checkout-b",
                    "rs2",
                    Some(("apps/v1", "Deployment", "checkout", "d1")),
                ),
                rs_metadata(
                    "checkout-c",
                    "rs3",
                    Some(("apps/v1", "Deployment", "checkout", "d1")),
                ),
            ],
            None,
        )),
        PODS_LIST => pod_list(vec![rs_owned_pod("checkout-7d9f-abcde", "p1")], None),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    let seen = relation_requests(&trace);
    assert_eq!(seen[0].path, DEPLOY);
    assert!(!seen[0].metadata_only, "the Deployment is read whole");
    assert_eq!(seen[1].path, RS_LIST);
    assert!(
        seen[1].metadata_only,
        "ReplicaSets are metadata for the links"
    );
    assert_eq!(seen[2].path, PODS_LIST);
    assert!(!seen[2].metadata_only, "Pods are read whole for health");
    assert_eq!(
        seen[2].query.trim_start_matches('&'),
        "labelSelector=app%3Dcheckout&limit=500"
    );
    assert!(!seen[1].query.contains("labelSelector="));
    assert_eq!(seen.len(), 3, "one Pod list, not one per ReplicaSet");
    let summary = known(&snapshot);
    assert_eq!((summary.desired, summary.active, summary.ready), (1, 1, 1));
    assert_eq!(summary.level, Level::Good);
}

#[tokio::test]
async fn selector_shapes_and_invalid_selectors() {
    let valid = [
        (
            json!({"matchLabels": {"app": "checkout"}}),
            "labelSelector=app%3Dcheckout&limit=500",
        ),
        (
            json!({"matchExpressions": [{"key": "app", "operator": "In", "values": ["checkout"]}]}),
            "labelSelector=app+in+%28checkout%29&limit=500",
        ),
        (
            json!({
                "matchLabels": {"app": "checkout"},
                "matchExpressions": [{"key": "tier", "operator": "Exists"}],
            }),
            "labelSelector=app%3Dcheckout%2Ctier&limit=500",
        ),
        (
            json!({
                "matchLabels": {},
                "matchExpressions": [{"key": "app", "operator": "NotIn", "values": ["other"]}],
            }),
            "labelSelector=app+notin+%28other%29&limit=500",
        ),
        (
            json!({
                "matchLabels": {"app": "checkout"},
                "matchExpressions": [],
            }),
            "labelSelector=app%3Dcheckout&limit=500",
        ),
    ];
    for (selector, query) in valid {
        let value = selector.clone();
        let (client, trace) = serve_with(move |path, _| match path {
            DEPLOY => deployment_with(value.clone()),
            RS_LIST => ok(meta_list(vec![], None)),
            PODS_LIST => pod_list(vec![], None),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        });
        let snapshot = run(
            client,
            source(Kind::Deployment, "checkout", "d1"),
            catalog(),
        )
        .await
        .unwrap();
        assert!(known(&snapshot).desired == 1);
        let pods = relation_requests(&trace)
            .into_iter()
            .find(|request| request.path == PODS_LIST)
            .unwrap_or_else(|| panic!("selector {selector} should list Pods"));
        assert_eq!(
            pods.query.trim_start_matches('&'),
            query,
            "selector {selector}"
        );
    }

    let invalid = [
        None,
        Some(json!({})),
        Some(json!({"matchLabels": {}})),
        Some(json!({"matchExpressions": []})),
        Some(json!({"matchExpressions": [{"key": "app", "operator": "In"}]})),
        Some(json!({"matchExpressions": [{"key": "app", "operator": "In", "values": []}]})),
        Some(json!({"matchExpressions": [{"key": "app", "operator": "NotIn"}]})),
        Some(json!({"matchExpressions": [{"key": "app", "operator": "NotIn", "values": []}]})),
        Some(json!({"matchExpressions": [{"key": "app", "operator": "Matches", "values": ["x"]}]})),
    ];
    for selector in invalid {
        let value = selector.clone();
        let (client, trace) = serve_with(move |path, _| match path {
            DEPLOY => ok(deployment_json(
                Some(1),
                value.clone(),
                Some(available_status()),
            )),
            RS_LIST => ok(meta_list(vec![], None)),
            EVENTS => empty_events(),
            _ => err(404, "NotFound"),
        });
        let snapshot = run(
            client,
            source(Kind::Deployment, "checkout", "d1"),
            catalog(),
        )
        .await
        .unwrap();
        assert_eq!(
            unknown(&snapshot),
            (Kind::Pod, Unread::Incomplete),
            "{selector:?}"
        );
        assert!(
            !lines(&trace)
                .iter()
                .any(|line| line.starts_with(&format!("GET {PODS_LIST}"))),
            "selector {selector:?} must not list Pods"
        );
    }
}

#[tokio::test]
async fn ownership_of_pods_and_replicasets_is_exact() {
    let uncontrolled_rs = owner_ref("apps/v1", "Deployment", "checkout", "d1", false);
    let (client, _trace) = serve_with(move |path, _| match path {
        DEPLOY => ok(deployment_json(
            Some(1),
            Some(selector_labels()),
            Some(available_status()),
        )),
        RS_LIST => ok(meta_list(
            vec![
                rs_metadata(
                    "checkout-7d9f",
                    "rs1",
                    Some(("apps/v1", "Deployment", "checkout", "d1")),
                ),
                rs_metadata(
                    "checkout-old",
                    "rs2",
                    Some(("apps/v1", "Deployment", "checkout", "d1")),
                ),
            ],
            None,
        )),
        PODS_LIST => pod_list(
            vec![
                pod_json(
                    "checkout-7d9f-abcde",
                    "p1",
                    vec![owner_ref(
                        "apps/v1",
                        "ReplicaSet",
                        "checkout-7d9f",
                        "rs1",
                        true,
                    )],
                    Some(true),
                    "Running",
                    None,
                    false,
                ),
                pod_json(
                    "checkout-old-crash",
                    "p2",
                    vec![uncontrolled_rs.clone()],
                    Some(false),
                    "Running",
                    Some("CrashLoopBackOff"),
                    false,
                ),
                pod_json(
                    "checkout-job",
                    "p3",
                    vec![owner_ref("batch/v1", "Job", "backup", "j1", true)],
                    Some(false),
                    "Running",
                    Some("CrashLoopBackOff"),
                    false,
                ),
                pod_json(
                    "checkout-stateful",
                    "p4",
                    vec![owner_ref("apps/v1", "StatefulSet", "db", "ss1", true)],
                    Some(false),
                    "Running",
                    Some("CrashLoopBackOff"),
                    false,
                ),
                pod_json(
                    "checkout-other-group",
                    "p5",
                    vec![owner_ref(
                        "example.io/v1",
                        "ReplicaSet",
                        "other",
                        "or1",
                        true,
                    )],
                    Some(false),
                    "Running",
                    Some("CrashLoopBackOff"),
                    false,
                ),
                pod_json(
                    "checkout-none",
                    "p6",
                    vec![],
                    Some(false),
                    "Running",
                    Some("CrashLoopBackOff"),
                    false,
                ),
            ],
            None,
        ),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    let summary = known(&snapshot);
    assert_eq!((summary.active, summary.ready), (1, 1));
    assert_eq!(summary.level, Level::Good);
    assert!(summary.reasons.is_empty());

    // A Pod of an unlisted apps ReplicaSet means the two lists disagreed.
    let (client, _) = serve_with(move |path, _| match path {
        DEPLOY => ok(deployment_json(
            Some(1),
            Some(selector_labels()),
            Some(available_status()),
        )),
        RS_LIST => ok(meta_list(
            vec![rs_metadata(
                "checkout-7d9f",
                "rs1",
                Some(("apps/v1", "Deployment", "checkout", "d1")),
            )],
            None,
        )),
        PODS_LIST => pod_list(
            vec![pod_json(
                "checkout-new-abcde",
                "p9",
                vec![owner_ref(
                    "apps/v1",
                    "ReplicaSet",
                    "checkout-new",
                    "rs9",
                    true,
                )],
                Some(false),
                "Running",
                Some("CrashLoopBackOff"),
                false,
            )],
            None,
        ),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Changed));

    // ReplicaSet: a Pod whose controller is not this ReplicaSet is ignored.
    let (client, trace) = serve_with(move |path, query| match path {
        RS => ok(rs_object(
            "checkout-7d9f",
            "rs1",
            1,
            Some(("apps/v1", "Deployment", "checkout", "d1")),
        )),
        PODS_LIST if query.contains("labelSelector=") => pod_list(
            vec![
                rs_owned_pod("checkout-7d9f-abcde", "p1"),
                pod_json(
                    "checkout-7d9f-other",
                    "p2",
                    vec![owner_ref(
                        "apps/v1",
                        "ReplicaSet",
                        "checkout-7d9f",
                        "rs-old",
                        true,
                    )],
                    Some(false),
                    "Running",
                    Some("CrashLoopBackOff"),
                    false,
                ),
                pod_json(
                    "checkout-7d9f-not-controller",
                    "p3",
                    vec![owner_ref(
                        "apps/v1",
                        "ReplicaSet",
                        "checkout-7d9f",
                        "rs1",
                        false,
                    )],
                    Some(false),
                    "Running",
                    Some("CrashLoopBackOff"),
                    false,
                ),
            ],
            None,
        ),
        PODS_LIST => ok(meta_list(
            vec![pod_meta(
                "checkout-7d9f-abcde",
                "p1",
                Some(("apps/v1", "ReplicaSet", "checkout-7d9f", "rs1")),
            )],
            None,
        )),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::ReplicaSet, "checkout-7d9f", "rs1"),
        catalog(),
    )
    .await
    .unwrap();
    let seen = relation_requests(&trace);
    assert_eq!(seen[0].path, RS);
    assert!(!seen[0].metadata_only, "the ReplicaSet is read whole");
    assert_eq!(seen[1].path, PODS_LIST);
    assert!(
        seen[1].metadata_only,
        "the first Pod list is metadata for links"
    );
    assert_eq!(seen[2].path, PODS_LIST);
    assert!(
        !seen[2].metadata_only,
        "the second Pod list is whole for health"
    );
    assert_eq!(
        seen[2].query.trim_start_matches('&'),
        "labelSelector=app%3Dcheckout&limit=500"
    );
    let summary = known(&snapshot);
    assert_eq!((summary.active, summary.ready), (1, 1));
    assert_eq!(summary.level, Level::Good);
}

async fn rs_health_snapshot(desired: i32, first: Vec<Value>, health: Vec<Value>) -> Snapshot {
    let (client, _) = serve_with(move |path, query| match path {
        RS => ok(rs_object(
            "checkout-7d9f",
            "rs1",
            desired,
            Some(("apps/v1", "Deployment", "checkout", "d1")),
        )),
        PODS_LIST if query.contains("labelSelector=") => pod_list(health.clone(), None),
        PODS_LIST => ok(meta_list(first.clone(), None)),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    run(
        client,
        source(Kind::ReplicaSet, "checkout-7d9f", "rs1"),
        catalog(),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_deployment_counts_only_pods_of_replicasets_it_controls() {
    let mut uncontrolled = rs_metadata("checkout-old", "rs2", None);
    uncontrolled["ownerReferences"] =
        json!([owner_ref("apps/v1", "Deployment", "checkout", "d1", false)]);
    let (client, _) = serve_with(move |path, _| match path {
        DEPLOY => ok(deployment_json(
            Some(1),
            Some(selector_labels()),
            Some(available_status()),
        )),
        RS_LIST => ok(meta_list(
            vec![
                rs_metadata(
                    "checkout-7d9f",
                    "rs1",
                    Some(("apps/v1", "Deployment", "checkout", "d1")),
                ),
                uncontrolled.clone(),
            ],
            None,
        )),
        PODS_LIST => pod_list(
            vec![
                rs_owned_pod("checkout-7d9f-abcde", "p1"),
                pod_json(
                    "checkout-old-crash",
                    "p2",
                    vec![owner_ref(
                        "apps/v1",
                        "ReplicaSet",
                        "checkout-old",
                        "rs2",
                        true,
                    )],
                    Some(false),
                    "Running",
                    Some("CrashLoopBackOff"),
                    false,
                ),
            ],
            None,
        ),
        EVENTS => empty_events(),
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
    assert_eq!(names(&branches[0]), ["checkout-7d9f", "checkout-old"]);
    let summary = known(&snapshot);
    assert_eq!((summary.active, summary.ready), (1, 1));
    assert_eq!(summary.level, Level::Good);
    assert!(summary.reasons.is_empty());
}

#[tokio::test]
async fn a_new_active_pod_in_the_health_list_is_a_change() {
    let first = vec![pod_meta(
        "checkout-7d9f-abcde",
        "p1",
        Some(("apps/v1", "ReplicaSet", "checkout-7d9f", "rs1")),
    )];
    let snapshot = rs_health_snapshot(
        1,
        first.clone(),
        vec![
            rs_owned_pod("checkout-7d9f-abcde", "p1"),
            rs_owned_pod("checkout-7d9f-new", "p2"),
        ],
    )
    .await;
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Changed));

    let snapshot = rs_health_snapshot(
        1,
        first.clone(),
        vec![
            rs_owned_pod("checkout-7d9f-abcde", "p1"),
            pod_json(
                "checkout-7d9f-terminating",
                "p2",
                vec![owner_ref(
                    "apps/v1",
                    "ReplicaSet",
                    "checkout-7d9f",
                    "rs1",
                    true,
                )],
                Some(false),
                "Running",
                None,
                true,
            ),
        ],
    )
    .await;
    let summary = known(&snapshot);
    assert_eq!((summary.active, summary.ready), (1, 1));
    assert_eq!(summary.level, Level::Good);
    assert_eq!(summary.left_out, [("Terminating".into(), 1)]);

    let snapshot = rs_health_snapshot(1, first, vec![]).await;
    let summary = known(&snapshot);
    assert_eq!(summary.active, 0);
    assert_eq!(summary.level, Level::Bad);
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f-abcde"]);
}

#[tokio::test]
async fn readiness_gate_missing_condition_and_deleted_or_evicted_pods() {
    let first = vec![
        pod_meta(
            "checkout-7d9f-abcde",
            "p1",
            Some(("apps/v1", "ReplicaSet", "checkout-7d9f", "rs1")),
        ),
        pod_meta(
            "checkout-7d9f-old",
            "p2",
            Some(("apps/v1", "ReplicaSet", "checkout-7d9f", "rs1")),
        ),
        pod_meta(
            "checkout-7d9f-evicted",
            "p3",
            Some(("apps/v1", "ReplicaSet", "checkout-7d9f", "rs1")),
        ),
    ];
    let snapshot = rs_health_snapshot(
        1,
        first.clone(),
        vec![pod_json(
            "checkout-7d9f-abcde",
            "p1",
            vec![owner_ref(
                "apps/v1",
                "ReplicaSet",
                "checkout-7d9f",
                "rs1",
                true,
            )],
            Some(false),
            "Running",
            None,
            false,
        )],
    )
    .await;
    let summary = known(&snapshot);
    assert_eq!(summary.ready, 0);
    assert_eq!(summary.reasons, [("Not ready".into(), 1)]);
    assert_eq!(summary.level, Level::Bad);

    let snapshot = rs_health_snapshot(
        1,
        first.clone(),
        vec![pod_json(
            "checkout-7d9f-abcde",
            "p1",
            vec![owner_ref(
                "apps/v1",
                "ReplicaSet",
                "checkout-7d9f",
                "rs1",
                true,
            )],
            None,
            "Running",
            None,
            false,
        )],
    )
    .await;
    let summary = known(&snapshot);
    assert_eq!(summary.ready, 0);
    assert_eq!(summary.reasons, [("Readiness unknown".into(), 1)]);
    assert_eq!(summary.level, Level::Warning);

    let snapshot = rs_health_snapshot(
        1,
        first,
        vec![
            rs_owned_pod("checkout-7d9f-abcde", "p1"),
            pod_json(
                "checkout-7d9f-old",
                "p2",
                vec![owner_ref(
                    "apps/v1",
                    "ReplicaSet",
                    "checkout-7d9f",
                    "rs1",
                    true,
                )],
                Some(true),
                "Running",
                None,
                true,
            ),
            pod_json(
                "checkout-7d9f-evicted",
                "p3",
                vec![owner_ref(
                    "apps/v1",
                    "ReplicaSet",
                    "checkout-7d9f",
                    "rs1",
                    true,
                )],
                Some(false),
                "Failed",
                None,
                false,
            ),
        ],
    )
    .await;
    let summary = known(&snapshot);
    assert_eq!((summary.active, summary.ready), (1, 1));
    assert_eq!(summary.level, Level::Good);
    assert_eq!(
        summary.left_out,
        [("Terminating".into(), 1), ("Evicted".into(), 1)]
    );
}

#[tokio::test]
async fn incomplete_workload_reads_are_unknown_with_links_and_events() {
    let deploy = || {
        ok(deployment_json(
            Some(1),
            Some(selector_labels()),
            Some(available_status()),
        ))
    };
    let rs_list = || {
        ok(meta_list(
            vec![rs_metadata(
                "checkout-7d9f",
                "rs1",
                Some(("apps/v1", "Deployment", "checkout", "d1")),
            )],
            None,
        ))
    };

    // ReplicaSets refused: no Pod health list is sent.
    let (client, trace) = serve_with(move |path, _| match path {
        DEPLOY => deploy(),
        RS_LIST => err(403, "Forbidden"),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(unknown(&snapshot), (Kind::ReplicaSet, Unread::Forbidden));
    let branches = resolve(&snapshot);
    assert_eq!(branches[0].issues, [issue(None, IssueKind::Forbidden)]);
    assert!(
        !lines(&trace)
            .iter()
            .any(|line| line.starts_with(&format!("GET {PODS_LIST}")))
    );

    // Pods refused: links and Events stay.
    let (client, trace) = serve_with(move |path, _| match path {
        DEPLOY => deploy(),
        RS_LIST => rs_list(),
        PODS_LIST => err(403, "Forbidden"),
        EVENTS => event_list(
            vec![event(
                "e.1",
                json!({"involvedObject": {"kind": "Deployment", "name": "checkout",
                    "namespace": NS, "uid": "d1"}}),
            )],
            None,
        ),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Forbidden));
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f"]);
    assert_eq!(snapshot.events.newest.len(), 1);
    assert!(
        lines(&trace)
            .iter()
            .any(|line| line.starts_with(&format!("GET {PODS_LIST}")))
    );

    // The second page of ReplicaSets fails: the first page's link stays.
    let (client, _) = serve_with(move |path, query| match path {
        DEPLOY => deploy(),
        RS_LIST if query.contains("continue=t1") => err(500, "InternalError"),
        RS_LIST => ok(meta_list(
            vec![rs_metadata(
                "checkout-7d9f",
                "rs1",
                Some(("apps/v1", "Deployment", "checkout", "d1")),
            )],
            Some("t1"),
        )),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(unknown(&snapshot), (Kind::ReplicaSet, Unread::Incomplete));
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f"]);
    assert_eq!(branches[0].issues, [issue(None, IssueKind::Transient)]);

    // The second page of Pods fails: links stay.
    let (client, _) = serve_with(move |path, query| match path {
        DEPLOY => deploy(),
        RS_LIST => rs_list(),
        PODS_LIST if query.contains("continue=t1") => err(500, "InternalError"),
        PODS_LIST => pod_list(vec![rs_owned_pod("checkout-7d9f-abcde", "p1")], Some("t1")),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Incomplete));
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f"]);

    // Missing Pod kind: no Pod request.
    let (client, trace) = serve_with(move |path, _| match path {
        DEPLOY => deploy(),
        RS_LIST => rs_list(),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let no_pods: Vec<_> = catalog().into_iter().filter(|r| r.kind != "Pod").collect();
    let snapshot = run(client, source(Kind::Deployment, "checkout", "d1"), no_pods)
        .await
        .unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::UnavailableKind));
    assert!(
        !lines(&trace)
            .iter()
            .any(|line| line.starts_with(&format!("GET {PODS_LIST}")))
    );

    // One Pod that does not parse makes the health incomplete, not the links.
    let mut broken = rs_owned_pod("checkout-7d9f-broken", "p2");
    broken["spec"]["containers"] = json!("not-a-list");
    let (client, _) = serve_with(move |path, _| match path {
        DEPLOY => deploy(),
        RS_LIST => rs_list(),
        PODS_LIST => pod_list(
            vec![rs_owned_pod("checkout-7d9f-abcde", "p1"), broken.clone()],
            None,
        ),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Incomplete));
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f"]);

    // A source spec that does not parse leaves links and health unknown.
    let (client, _) = serve_with(move |path, _| match path {
        DEPLOY => {
            let mut object =
                deployment_json(None, Some(selector_labels()), Some(available_status()));
            object["spec"]["replicas"] = json!("many");
            ok(object)
        }
        RS_LIST => rs_list(),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Incomplete));
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f"]);
}

#[tokio::test(start_paused = true)]
async fn a_silent_health_list_ends_at_the_relationship_deadline() {
    let (client, _) = serve_with(move |path, _| match path {
        DEPLOY => ok(deployment_json(
            Some(1),
            Some(selector_labels()),
            Some(available_status()),
        )),
        RS_LIST => ok(meta_list(
            vec![rs_metadata(
                "checkout-7d9f",
                "rs1",
                Some(("apps/v1", "Deployment", "checkout", "d1")),
            )],
            None,
        )),
        PODS_LIST => Reply::Hang,
        EVENTS => event_list(
            vec![event(
                "e.1",
                json!({"involvedObject": {"kind": "Deployment", "name": "checkout",
                    "namespace": NS, "uid": "d1"}}),
            )],
            None,
        ),
        _ => err(404, "NotFound"),
    });
    let limit = std::time::Duration::from_secs(1);
    let start = tokio::time::Instant::now();
    let snapshot = kybernetra_cluster::kube::read_within(
        &client,
        source(Kind::Deployment, "checkout", "d1"),
        &catalog(),
        limit,
    )
    .await
    .unwrap();
    assert_eq!(start.elapsed(), limit);
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Incomplete));
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f"]);
    assert_eq!(snapshot.events.newest.len(), 1);
}

#[tokio::test]
async fn a_401_on_pods_ends_the_whole_read() {
    let (client, _) = serve_with(move |path, _| match path {
        DEPLOY => ok(deployment_json(
            Some(1),
            Some(selector_labels()),
            Some(available_status()),
        )),
        RS_LIST => ok(meta_list(
            vec![rs_metadata(
                "checkout-7d9f",
                "rs1",
                Some(("apps/v1", "Deployment", "checkout", "d1")),
            )],
            None,
        )),
        PODS_LIST => err(401, "Unauthorized"),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let result = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await;
    assert_eq!(
        result,
        Err(TopologyError::Failure(Failure::Unauthorized(
            kybernetra_cluster::kube::UNAUTHORIZED_TEXT.into(),
        )))
    );
}

#[tokio::test]
async fn refused_events_leave_the_health_alone() {
    let (client, _) = serve_with(move |path, _| match path {
        DEPLOY => ok(deployment_json(
            Some(1),
            Some(selector_labels()),
            Some(available_status()),
        )),
        RS_LIST => ok(meta_list(
            vec![rs_metadata(
                "checkout-7d9f",
                "rs1",
                Some(("apps/v1", "Deployment", "checkout", "d1")),
            )],
            None,
        )),
        PODS_LIST => pod_list(vec![rs_owned_pod("checkout-7d9f-abcde", "p1")], None),
        EVENTS => err(403, "Forbidden"),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(snapshot.events.issue, Some(IssueKind::Forbidden));
    let summary = known(&snapshot);
    assert_eq!((summary.active, summary.ready), (1, 1));
    assert_eq!(summary.level, Level::Good);
}

#[tokio::test]
async fn a_rollout_goes_from_crashing_through_mixed_to_ready() {
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = reads.clone();
    let (client, _) = serve_with(move |path, _| match path {
        DEPLOY => {
            let read = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let status = if read < 3 {
                updating_status()
            } else {
                json!({
                    "readyReplicas": 2,
                    "updatedReplicas": 2,
                    "availableReplicas": 2,
                    "replicas": 2,
                    "observedGeneration": 1,
                    "conditions": [{"type": "Progressing", "status": "True", "reason": "NewReplicaSetAvailable"}],
                })
            };
            ok(deployment_json(
                Some(2),
                Some(selector_labels()),
                Some(status),
            ))
        }
        RS_LIST => ok(meta_list(
            vec![rs_metadata(
                "checkout-7d9f",
                "rs1",
                Some(("apps/v1", "Deployment", "checkout", "d1")),
            )],
            None,
        )),
        PODS_LIST => {
            let read = reads.load(std::sync::atomic::Ordering::SeqCst);
            let pods = match read {
                1 => vec![
                    pod_json(
                        "checkout-7d9f-a",
                        "p1",
                        vec![owner_ref(
                            "apps/v1",
                            "ReplicaSet",
                            "checkout-7d9f",
                            "rs1",
                            true,
                        )],
                        Some(false),
                        "Running",
                        Some("CrashLoopBackOff"),
                        false,
                    ),
                    pod_json(
                        "checkout-7d9f-b",
                        "p2",
                        vec![owner_ref(
                            "apps/v1",
                            "ReplicaSet",
                            "checkout-7d9f",
                            "rs1",
                            true,
                        )],
                        Some(false),
                        "Running",
                        Some("CrashLoopBackOff"),
                        false,
                    ),
                ],
                2 => vec![
                    rs_owned_pod("checkout-7d9f-a", "p1"),
                    pod_json(
                        "checkout-7d9f-b",
                        "p2",
                        vec![owner_ref(
                            "apps/v1",
                            "ReplicaSet",
                            "checkout-7d9f",
                            "rs1",
                            true,
                        )],
                        Some(false),
                        "Running",
                        Some("CrashLoopBackOff"),
                        false,
                    ),
                ],
                _ => vec![
                    rs_owned_pod("checkout-7d9f-a", "p1"),
                    rs_owned_pod("checkout-7d9f-b", "p2"),
                ],
            };
            pod_list(pods, None)
        }
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let mut levels = vec![];
    let mut counts = vec![];
    for _ in 0..3 {
        let snapshot = run(
            client.clone(),
            source(Kind::Deployment, "checkout", "d1"),
            catalog(),
        )
        .await
        .unwrap();
        let summary = known(&snapshot);
        levels.push(summary.level);
        counts.push((summary.active, summary.ready));
    }
    assert_eq!(levels, [Level::Bad, Level::Warning, Level::Good]);
    assert_eq!(counts, [(2, 0), (2, 1), (2, 2)]);
}

#[tokio::test]
async fn debug_of_health_has_no_pod_text() {
    let (client, _) = serve_with(move |path, _| match path {
        DEPLOY => {
            let mut object =
                deployment_json(Some(1), Some(selector_labels()), Some(available_status()));
            object["metadata"]["annotations"] = json!({"example/token": SENTINEL});
            ok(object)
        }
        RS_LIST => ok(meta_list(
            vec![rs_metadata(
                "checkout-7d9f",
                "rs1",
                Some(("apps/v1", "Deployment", "checkout", "d1")),
            )],
            None,
        )),
        PODS_LIST => pod_list(
            vec![pod_json(
                "checkout-7d9f-abcde",
                "p1",
                vec![owner_ref(
                    "apps/v1",
                    "ReplicaSet",
                    "checkout-7d9f",
                    "rs1",
                    true,
                )],
                Some(false),
                "Running",
                Some("CrashLoopBackOff"),
                false,
            )],
            None,
        ),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::Deployment, "checkout", "d1"),
        catalog(),
    )
    .await
    .unwrap();
    let debug = format!("{snapshot:?}");
    assert!(!debug.contains(SENTINEL), "{debug}");
    assert!(debug.contains("CrashLoopBackOff"), "{debug}");
}

#[tokio::test]
async fn replica_set_incomplete_lists_keep_links_and_skip_the_next_list() {
    let rs = || {
        ok(rs_object(
            "checkout-7d9f",
            "rs1",
            1,
            Some(("apps/v1", "Deployment", "checkout", "d1")),
        ))
    };
    let first = || {
        ok(meta_list(
            vec![pod_meta(
                "checkout-7d9f-abcde",
                "p1",
                Some(("apps/v1", "ReplicaSet", "checkout-7d9f", "rs1")),
            )],
            None,
        ))
    };
    let health = || pod_list(vec![rs_owned_pod("checkout-7d9f-abcde", "p1")], None);

    // Metadata list refused: no second list.
    let (client, trace) = serve_with(move |path, query| match path {
        RS => rs(),
        PODS_LIST if query.contains("labelSelector=") => health(),
        PODS_LIST => err(403, "Forbidden"),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::ReplicaSet, "checkout-7d9f", "rs1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Forbidden));
    let seen = relation_requests(&trace);
    assert_eq!(seen.len(), 2, "source and refused metadata list");
    assert_eq!(seen[1].path, PODS_LIST);
    assert!(!seen.iter().any(|s| s.query.contains("labelSelector=")));

    // Second page of the metadata list fails: the first page's link stays.
    let (client, trace) = serve_with(move |path, query| match path {
        RS => rs(),
        PODS_LIST if query.contains("labelSelector=") => health(),
        PODS_LIST if query.contains("continue=t1") => err(500, "InternalError"),
        PODS_LIST => ok(meta_list(
            vec![pod_meta(
                "checkout-7d9f-abcde",
                "p1",
                Some(("apps/v1", "ReplicaSet", "checkout-7d9f", "rs1")),
            )],
            Some("t1"),
        )),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::ReplicaSet, "checkout-7d9f", "rs1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Incomplete));
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f-abcde"]);
    assert!(
        !relation_requests(&trace)
            .iter()
            .any(|s| s.query.contains("labelSelector="))
    );

    // Health list refused: links stay.
    let (client, _) = serve_with(move |path, query| match path {
        RS => rs(),
        PODS_LIST if query.contains("labelSelector=") => err(403, "Forbidden"),
        PODS_LIST => first(),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::ReplicaSet, "checkout-7d9f", "rs1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Forbidden));
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f-abcde"]);

    // Second page of the health list fails: links stay.
    let (client, _) = serve_with(move |path, query| match path {
        RS => rs(),
        PODS_LIST if query.contains("continue=t1") => err(500, "InternalError"),
        PODS_LIST if query.contains("labelSelector=") => {
            pod_list(vec![rs_owned_pod("checkout-7d9f-abcde", "p1")], Some("t1"))
        }
        PODS_LIST => first(),
        EVENTS => empty_events(),
        _ => err(404, "NotFound"),
    });
    let snapshot = run(
        client,
        source(Kind::ReplicaSet, "checkout-7d9f", "rs1"),
        catalog(),
    )
    .await
    .unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Incomplete));
    let branches = resolve(&snapshot);
    assert_eq!(names(&branches[0]), ["checkout-7d9f-abcde"]);
}
