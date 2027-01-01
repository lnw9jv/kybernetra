//! What a row says of a Node, and the Pods counted for it.

mod support;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::channel::mpsc;
use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use k8s_openapi::api::core::v1::Node;
use kybernetra::catalog::Resource;
use kybernetra::columns::{Column, Extra};
use kybernetra::health::Level;
use kybernetra::session::{Failure, Row, WatchUpdate};
use kybernetra_cluster::kube::{COUNT_EVERY, KubeBackend, RowSource, with_pod_counts};
use kybernetra_cluster::{Backend, Timed};
use serde_json::{Value, json};
use support::{client_and_handle, json_response, ok, serve, status};
use tokio::runtime::Handle;

fn node(conditions: &[(&str, &str)], unschedulable: bool) -> Value {
    let conditions: Vec<Value> = conditions
        .iter()
        .map(|(kind, status)| json!({"type": kind, "status": status, "message": "SYNTHETIC"}))
        .collect();
    json!({
        "apiVersion": "v1", "kind": "Node",
        "metadata": {"name": "n1", "uid": "u1", "resourceVersion": "1"},
        "spec": {"unschedulable": unschedulable},
        "status": {"conditions": conditions},
    })
}

fn read(node: Value) -> Node {
    serde_json::from_value(node).expect("a valid node")
}

#[test]
fn a_node_says_whether_it_takes_pods() {
    let say = |conditions: &[(&str, &str)], unschedulable| {
        let health = read(node(conditions, unschedulable)).health().unwrap();
        (health.status, health.level)
    };
    let is = |status: &str, level| (status.to_string(), level);
    let up = ("Ready", "True");
    assert_eq!(say(&[up], false), is("Ready", Level::Good));
    assert_eq!(say(&[up], true), is("Ready, cordoned", Level::Neutral));
    assert_eq!(
        say(&[("Ready", "False")], false),
        is("NotReady", Level::Bad)
    );
    // The node stopped reporting: kubectl says the same.
    assert_eq!(
        say(&[("Ready", "Unknown")], true),
        is("NotReady, cordoned", Level::Bad)
    );
    assert_eq!(say(&[], false), is("Unknown", Level::Warning));
    assert_eq!(
        say(&[("DiskPressure", "True"), up], false),
        is("DiskPressure", Level::Warning)
    );
    assert_eq!(
        say(&[("DiskPressure", "False"), up], false),
        is("Ready", Level::Good)
    );
    // A condition of an add-on may mean anything.
    assert_eq!(
        say(&[("KernelHealthy", "True"), up], false),
        is("Ready", Level::Good)
    );
}

#[test]
fn a_node_tells_its_roles_address_version_and_room() {
    let mut full = node(&[("Ready", "True")], false);
    full["metadata"]["labels"] = json!({
        "node-role.kubernetes.io/worker": "", "node-role.kubernetes.io/control-plane": "",
        "kubernetes.io/role": "worker", "app": "x"});
    full["status"]["addresses"] = json!([
        {"type": "Hostname", "address": "n1"},
        {"type": "ExternalIP", "address": "203.0.113.7"},
        {"type": "InternalIP", "address": "10.0.0.4"},
        {"type": "InternalIP", "address": "fd00::4"}]);
    full["status"]["allocatable"] = json!({"pods": "110"});
    full["status"]["nodeInfo"] = json!({"kubeletVersion": "v1.34.1", "architecture": "",
        "bootID": "", "containerRuntimeVersion": "", "kernelVersion": "", "kubeProxyVersion": "",
        "machineID": "", "operatingSystem": "", "osImage": "", "systemUUID": ""});
    let cells = |node: Value| read(node).extra().cells;
    // How many it takes, until its Pods are counted.
    assert_eq!(
        cells(full),
        ["10.0.0.4", "110", "v1.34.1", "control-plane, worker"]
    );
    let mut large = node(&[], false);
    large["status"]["allocatable"] = json!({"pods": "1k"});
    assert_eq!(cells(large)[1], "1000");
    assert_eq!(cells(node(&[], false)), ["", "", "", ""]);
    let mut odd = node(&[], false);
    odd["status"]["addresses"] = json!([{"type": "InternalIP", "address": "not an address"}]);
    assert_eq!(cells(odd)[0], "");
}

fn nodes() -> Resource {
    Resource {
        group: String::new(),
        version: "v1".into(),
        kind: "Node".into(),
        singular: "node".into(),
        plural: "nodes".into(),
        short_names: vec![],
        namespaced: false,
    }
}

fn node_list() -> Value {
    json!({"apiVersion": "v1", "kind": "NodeList", "metadata": {"resourceVersion": "5"},
        "items": [node(&[("Ready", "True")], false)]})
}

/// Pods as the server prints them, the way `kubectl get` asks.
fn table(on: &[&str], next: &str) -> Value {
    let rows: Vec<Value> = on.iter().map(|n| json!({"cells": ["p", *n]})).collect();
    json!({"apiVersion": "meta.k8s.io/v1", "kind": "Table",
        "metadata": {"resourceVersion": "5", "continue": next},
        "columnDefinitions": [{"name": "Name"}, {"name": "Node"}], "rows": rows})
}

/// What the first node's cell for Pods says; empty when they are not counted.
async fn counted(stream: &mut (impl Stream<Item = WatchUpdate> + Unpin)) -> String {
    let update = tokio::time::timeout(Duration::from_secs(5), stream.next()).await;
    match update.expect("an update") {
        Some(WatchUpdate::Snapshot(rows)) => rows[0].extra.cells[1].clone(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn pods_are_counted_from_a_small_table_page_by_page() {
    let (client, mut handle) = client_and_handle();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Some((request, send)) = handle.next_request().await {
            let query = request.uri().query().unwrap_or_default().to_string();
            let body = match request.uri().path() {
                "/api/v1/pods" => {
                    let accept = request.headers()["accept"].to_str().unwrap().to_string();
                    log.lock().unwrap().push((accept, query.clone()));
                    if query.contains("continue=more") {
                        table(&["n1", "n2"], "")
                    } else {
                        table(&["n1", "<none>"], "more")
                    }
                }
                "/api/v1/nodes" if !query.contains("watch=") => node_list(),
                _ => {
                    open.push(send);
                    continue;
                }
            };
            send.send_response(json_response(200, &body));
        }
    });
    let mut stream = KubeBackend::new(client, Handle::current()).watch(&nodes(), None);
    let mut pods = counted(&mut stream).await;
    if pods.is_empty() {
        pods = counted(&mut stream).await;
    }
    assert_eq!(pods, "2");
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 2);
    for (accept, query) in asked.iter() {
        assert!(accept.contains("as=Table"), "{accept}");
        assert!(query.contains("includeObject=None"), "{query}");
        assert!(
            query.contains("Succeeded") && query.contains("Failed"),
            "{query}"
        );
    }
}

/// The nodes may still be seen by someone who may not list every Pod.
#[tokio::test(start_paused = true)]
async fn nodes_show_without_a_count_when_pods_are_refused_or_unreadable() {
    for pods in [
        status("/api/v1/pods", 403, "Forbidden", "SYNTHETIC"),
        ok("/api/v1/pods", json!({"kind": "PodList", "items": []})),
    ] {
        let client = serve(vec![ok("/api/v1/nodes", node_list()), pods]);
        let mut stream = KubeBackend::new(client, Handle::current()).watch(&nodes(), None);
        assert_eq!(counted(&mut stream).await, "");
        // The answer changes nothing: above all it is no count of 0.
        let later = tokio::time::timeout(COUNT_EVERY / 2, stream.next()).await;
        if let Ok(Some(WatchUpdate::Snapshot(ref rows))) = later {
            assert!(
                rows.iter().all(|row| row.extra.cells[1].is_empty()),
                "{later:?}"
            );
        }
    }
}

fn snapshot(name: &str) -> WatchUpdate {
    WatchUpdate::Snapshot(vec![Row {
        name: name.into(),
        extra: Extra {
            columns: ["IP", "Pods"].map(|title| Column::new(title, false)).into(),
            cells: vec![String::new(), "110".into()],
        },
        ..Row::default()
    }])
}

fn lost() -> Failure {
    Failure::Disconnected("x".into())
}

type Answer = futures::future::BoxFuture<'static, Result<BTreeMap<String, u32>, Failure>>;

/// Answers with `answers` in turn, then with the last of them.
fn scripted(answers: Vec<Result<u32, Failure>>) -> (Arc<AtomicUsize>, impl Fn() -> Answer) {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let ask = move || {
        let at = count.fetch_add(1, Ordering::SeqCst).min(answers.len() - 1);
        let answer = answers[at].clone();
        Box::pin(async move { answer.map(|n| BTreeMap::from([("n1".to_string(), n)])) }) as _
    };
    (calls, ask)
}

/// Without the times.
fn nodes_counted(
    rows: impl Stream<Item = WatchUpdate> + Unpin + Send + 'static,
    ask: impl Fn() -> Answer + Send + 'static,
) -> BoxStream<'static, WatchUpdate> {
    with_pod_counts(rows.map(Timed::from), ask)
        .map(|told| told.update)
        .boxed()
}

#[tokio::test(start_paused = true)]
async fn a_new_count_is_not_new_data() {
    let (tx, rows) = mpsc::unbounded();
    let (_, ask) = scripted(vec![Ok(3), Ok(4)]);
    let mut stream = with_pod_counts(rows, ask).boxed();
    let nodes = |at| {
        let update = snapshot("n1");
        tx.unbounded_send(Timed { update, at }).unwrap();
    };
    let mut told = async || {
        let told = stream.next().await.unwrap();
        let WatchUpdate::Snapshot(rows) = told.update else {
            panic!("{:?}", told.update)
        };
        (rows[0].extra.cells[1].clone(), told.at)
    };
    nodes(Some(100));
    assert_eq!(told().await, ("".into(), Some(100)));
    assert_eq!(told().await, ("3/110".into(), None));
    assert_eq!(told().await, ("4/110".into(), None));
    nodes(Some(200));
    assert_eq!(told().await, ("4/110".into(), Some(200)));
}

#[tokio::test(start_paused = true)]
async fn pods_are_counted_again_and_a_lost_count_keeps_the_last() {
    let (tx, rows) = mpsc::unbounded();
    let (_, ask) = scripted(vec![Ok(3), Err(lost()), Ok(4)]);
    let mut stream = nodes_counted(rows, ask);
    tx.unbounded_send(snapshot("n1")).unwrap();
    assert_eq!(counted(&mut stream).await, "");
    assert_eq!(counted(&mut stream).await, "3/110");
    let began = tokio::time::Instant::now();
    let next = stream.next().await;
    assert!(began.elapsed() >= COUNT_EVERY * 2);
    let Some(WatchUpdate::Snapshot(rows)) = next else {
        panic!("{next:?}")
    };
    assert_eq!(rows[0].extra.cells[1], "4/110");
    // One that no Pod runs on is known to be empty.
    tx.unbounded_send(snapshot("n2")).unwrap();
    assert_eq!(counted(&mut stream).await, "0/110");
}

/// An old count would look like a new one for as long as the answers are lost.
#[tokio::test(start_paused = true)]
async fn a_count_lost_twice_is_not_known() {
    let (tx, rows) = mpsc::unbounded();
    let (_, ask) = scripted(vec![Ok(3), Err(lost()), Err(lost()), Err(lost()), Ok(4)]);
    let mut stream = nodes_counted(rows, ask);
    tx.unbounded_send(snapshot("n1")).unwrap();
    for expected in ["", "3/110", "", "4/110"] {
        let update = stream.next().await;
        let Some(WatchUpdate::Snapshot(rows)) = update else {
            panic!("{update:?}")
        };
        assert_eq!(rows[0].extra.cells[1], expected);
    }
}

/// A new count would look like the nodes were live again.
#[tokio::test(start_paused = true)]
async fn a_count_never_hides_that_the_nodes_are_stale() {
    let (tx, rows) = mpsc::unbounded();
    let (calls, ask) = scripted(vec![Ok(3), Ok(4)]);
    let mut stream = nodes_counted(rows, ask);
    tx.unbounded_send(snapshot("n1")).unwrap();
    counted(&mut stream).await;
    counted(&mut stream).await;
    let failed = WatchUpdate::Failed(lost());
    tx.unbounded_send(failed.clone()).unwrap();
    assert_eq!(stream.next().await, Some(failed));
    let quiet = tokio::time::timeout(COUNT_EVERY * 5, stream.next()).await;
    assert!(quiet.is_err(), "{quiet:?}");
    let before = calls.load(Ordering::SeqCst);
    tx.unbounded_send(snapshot("n1")).unwrap();
    // The outage may have been long.
    assert_eq!(counted(&mut stream).await, "");
    assert_eq!(counted(&mut stream).await, "4/110");
    assert!(calls.load(Ordering::SeqCst) > before);
}

/// Asking on would run a credential plugin, or be refused, twice a minute.
#[tokio::test(start_paused = true)]
async fn a_refused_count_is_not_asked_for_again() {
    for refusal in [
        Failure::Forbidden("x".into()),
        Failure::Unauthorized("x".into()),
    ] {
        let (tx, rows) = mpsc::unbounded();
        let (calls, ask) = scripted(vec![Err(refusal)]);
        let mut stream = nodes_counted(rows, ask);
        for _ in 0..2 {
            tx.unbounded_send(snapshot("n1")).unwrap();
            assert_eq!(counted(&mut stream).await, "");
            let quiet = tokio::time::timeout(COUNT_EVERY * 5, stream.next()).await;
            assert!(quiet.is_err(), "{quiet:?}");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
