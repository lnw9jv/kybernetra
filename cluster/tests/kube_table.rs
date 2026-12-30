//! Kinds watched as the server prints them, with the columns of `kubectl get`.

use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use futures::stream::BoxStream;
use http::{Request, Response};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::Bytes;
use kube::Client;
use kube::client::Body;
use kybernetra::catalog::Resource;
use kybernetra::session::{Failure, Row, WatchUpdate};
use kybernetra_cluster::Backend;
use kybernetra_cluster::kube::KubeBackend;
use serde_json::{Value, json};
use tokio::runtime::Handle;

fn widgets() -> Resource {
    Resource {
        group: "a.example".into(),
        version: "v1".into(),
        kind: "Widget".into(),
        singular: "widget".into(),
        plural: "widgets".into(),
        short_names: vec![],
        namespaced: true,
    }
}

fn definitions() -> Value {
    json!([
        {"name": "Name", "type": "string", "format": "name", "priority": 0},
        {"name": "Type", "type": "string", "priority": 0},
        {"name": "Data", "type": "integer", "priority": 0},
        {"name": "Selector", "type": "string", "priority": 1},
        {"name": "Age", "type": "string", "priority": 0},
    ])
}

/// Rows are a name, a type and a count, at `version`.
fn table(version: &str, columns: Value, rows: &[(&str, Value, Value)]) -> Value {
    let rows: Vec<Value> = rows
        .iter()
        .map(|(name, kind, data)| {
            json!({"cells": [name, kind, data, "WIDE", "5m"], "object": {
                "kind": "PartialObjectMetadata", "apiVersion": "meta.k8s.io/v1",
                "metadata": {"name": name, "namespace": "ns", "uid": format!("u{name}"),
                    "resourceVersion": version, "creationTimestamp": "2023-11-14T22:13:20Z"}}})
        })
        .collect();
    json!({"kind": "Table", "apiVersion": "meta.k8s.io/v1",
        "metadata": {"resourceVersion": version}, "columnDefinitions": columns, "rows": rows})
}

/// What the server does with a request; the last answer repeats.
enum Answer {
    Json(u16, Value),
    /// Events, and then the watch ends.
    Events(Vec<Value>),
    /// A list that takes this many seconds.
    Late(u64, Value),
    /// A watch with nothing to tell.
    Quiet,
    /// Never.
    Silent,
}

type Reply = Response<UnsyncBoxBody<Bytes, Infallible>>;

fn reply(code: u16, body: impl Into<Bytes>) -> Reply {
    let body = Full::new(body.into()).boxed_unsync();
    Response::builder().status(code).body(body).unwrap()
}

struct Asked {
    accept: String,
    query: String,
}

fn script(answers: Vec<Answer>) -> (BoxStream<'static, WatchUpdate>, Arc<Mutex<Vec<Asked>>>) {
    let (service, mut handle) = tower_test::mock::pair::<Request<Body>, Reply>();
    let client = Client::new(service, "default");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        let mut at = 0;
        while let Some((request, send)) = handle.next_request().await {
            log.lock().unwrap().push(Asked {
                accept: request.headers()["accept"].to_str().unwrap().into(),
                query: request.uri().query().unwrap_or_default().into(),
            });
            match answers.get(at).unwrap_or(&Answer::Quiet) {
                Answer::Json(code, body) => send.send_response(reply(*code, body.to_string())),
                Answer::Late(seconds, body) => {
                    tokio::time::sleep(Duration::from_secs(*seconds)).await;
                    send.send_response(reply(200, body.to_string()));
                }
                Answer::Events(events) => {
                    let lines: String = events.iter().map(|event| format!("{event}\n")).collect();
                    send.send_response(reply(200, lines));
                }
                Answer::Quiet => {
                    let body = StreamBody::new(futures::stream::pending());
                    send.send_response(Response::new(body.boxed_unsync()));
                }
                Answer::Silent => held.push(send),
            }
            at += 1;
        }
    });
    let backend = KubeBackend::new(client, Handle::current());
    (backend.watch(&widgets(), Some("ns")), asked)
}

async fn next(stream: &mut BoxStream<'static, WatchUpdate>) -> WatchUpdate {
    let update = tokio::time::timeout(Duration::from_secs(400), stream.next()).await;
    update.expect("an update").expect("an open stream")
}

async fn rows(stream: &mut BoxStream<'static, WatchUpdate>) -> Vec<Row> {
    match next(stream).await {
        WatchUpdate::Snapshot(rows) => rows,
        other => panic!("{other:?}"),
    }
}

fn cells(row: &Row) -> Vec<(&str, &str)> {
    let cells = row.extra.iter();
    cells.map(|(c, text)| (c.title.as_str(), text)).collect()
}

fn listed() -> Answer {
    Answer::Json(
        200,
        table("5", definitions(), &[("a", json!("Opaque"), json!(3))]),
    )
}

#[tokio::test(start_paused = true)]
async fn a_row_has_the_columns_the_server_prints() {
    let odd = json!("first line\nsecond\u{7}");
    let body = table(
        "5",
        definitions(),
        &[
            ("a", json!("Opaque"), json!(3)),
            ("b", json!("<none>"), json!(null)),
            ("c", odd, json!({"x": 1})),
        ],
    );
    let (mut stream, asked) = script(vec![Answer::Json(200, body)]);
    let rows = rows(&mut stream).await;
    // Name and age are ours, and `kubectl get` hides the wide ones.
    assert_eq!(cells(&rows[0]), [("Type", "Opaque"), ("Data", "3")]);
    assert!(!rows[0].extra.columns[0].number && rows[0].extra.columns[1].number);
    assert_eq!(cells(&rows[1]), [("Type", ""), ("Data", "")]);
    assert_eq!(
        cells(&rows[2]),
        [("Type", "first line"), ("Data", "{\"x\":1}")]
    );
    assert_eq!(rows[0].uid, "ua");
    assert_eq!(rows[0].created, Some(1_700_000_000));
    tokio::time::sleep(Duration::from_millis(1)).await;
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 2, "the list and the watch");
    // No other form: a server must never send whole Secrets instead.
    for request in asked.iter() {
        assert_eq!(
            request.accept,
            "application/json;as=Table;v=v1;g=meta.k8s.io"
        );
    }
    assert!(asked[1].query.contains("resourceVersion=5"));
    // The columns come with the first event only, and a bookmark would lose them.
    assert!(!asked[1].query.contains("allowWatchBookmarks=true"));
}

#[tokio::test(start_paused = true)]
async fn a_long_list_comes_in_pages() {
    let mut first = table("5", definitions(), &[("a", json!("x"), json!(1))]);
    first["metadata"]["continue"] = json!("more");
    let second = table("5", json!([]), &[("b", json!("y"), json!(2))]);
    let (mut stream, asked) = script(vec![Answer::Json(200, first), Answer::Json(200, second)]);
    let rows = rows(&mut stream).await;
    assert_eq!(cells(&rows[1]), [("Type", "y"), ("Data", "2")]);
    assert!(asked.lock().unwrap()[1].query.contains("continue=more"));
}

/// The columns come only with the first event, if at all.
#[tokio::test(start_paused = true)]
async fn events_change_rows_and_an_ended_watch_goes_on_from_the_last() {
    let event = |kind: &str, version: &str, columns, row| json!({"type": kind, "object": table(version, columns, &[row])});
    let (mut stream, asked) = script(vec![
        listed(),
        Answer::Events(vec![
            event("ADDED", "6", definitions(), ("b", json!("x"), json!(1))),
            event("MODIFIED", "7", json!(null), ("a", json!("x"), json!(4))),
            json!({"type": "BOOKMARK", "object": table("8", json!(null), &[])}),
        ]),
        Answer::Events(vec![event(
            "DELETED",
            "9",
            definitions(),
            ("b", json!("x"), json!(1)),
        )]),
    ]);
    let mut last = rows(&mut stream).await;
    while !(last.len() == 1 && cells(&last[0])[1].1 == "4") {
        last = rows(&mut stream).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    let asked = asked.lock().unwrap();
    let from: Vec<_> = asked[1..]
        .iter()
        .map(|a| {
            a.query
                .rsplit_once("resourceVersion=")
                .unwrap()
                .1
                .to_string()
        })
        .collect();
    assert_eq!(from, ["5", "8", "9"], "never listed again");
}

/// Whether it is printed, or read as metadata only.
#[tokio::test(start_paused = true)]
async fn a_row_has_the_labels_of_its_object() {
    let of = |rows: &[Row]| rows[0].labels.as_ref()?.get("app").cloned();
    let printed = |version: &str, labels: Value| {
        let row = ("a", json!("Opaque"), json!(3));
        let mut table = table(version, definitions(), &[row]);
        table["rows"][0]["object"]["metadata"]["labels"] = labels;
        table
    };
    let changed =
        |version: &str, labels| json!({"type": "MODIFIED", "object": printed(version, labels)});
    let (mut stream, _) = script(vec![
        Answer::Json(200, printed("5", json!({"app": "web"}))),
        Answer::Events(vec![changed("6", json!({"app": "api"}))]),
        Answer::Events(vec![changed("7", json!(null))]),
    ]);
    assert_eq!(of(&rows(&mut stream).await).as_deref(), Some("web"));
    assert_eq!(of(&rows(&mut stream).await).as_deref(), Some("api"));
    assert_eq!(of(&rows(&mut stream).await), None);

    let list = json!({"kind": "PartialObjectMetadataList", "apiVersion": "meta.k8s.io/v1",
        "metadata": {"resourceVersion": "5"}, "items": [{"metadata":
            {"name": "a", "namespace": "ns", "uid": "ua", "labels": {"app": "web"}}}]});
    let (mut stream, _) = script(vec![
        Answer::Json(200, list.clone()),
        Answer::Json(200, list),
    ]);
    assert_eq!(of(&rows(&mut stream).await).as_deref(), Some("web"));
}

/// A changed custom resource definition would put cells under other titles.
#[tokio::test(start_paused = true)]
async fn other_columns_are_listed_afresh() {
    let mut other = definitions();
    other[1]["name"] = json!("Phase");
    let row = [("a", json!("Bound"), json!(3))];
    let changed = json!({"type": "MODIFIED", "object": table("6", other.clone(), &row)});
    let (mut stream, _) = script(vec![
        listed(),
        Answer::Events(vec![changed]),
        Answer::Json(200, table("6", other, &row)),
    ]);
    assert_eq!(cells(&rows(&mut stream).await[0])[0], ("Type", "Opaque"));
    assert_eq!(cells(&rows(&mut stream).await[0])[0], ("Phase", "Bound"));
}

/// "5m" is right only when it is printed.
#[tokio::test(start_paused = true)]
async fn a_column_that_tells_time_is_printed_again() {
    for (title, kind) in [
        ("Last Seen", "string"),
        ("Last Schedule", "string"),
        ("Duration", "string"),
        ("Renewed", "date"),
    ] {
        let mut seen = definitions();
        seen[1]["name"] = json!(title);
        seen[1]["type"] = json!(kind);
        let at = |text: &str| table("5", seen.clone(), &[("a", json!(text), json!(1))]);
        let (mut stream, _) = script(vec![
            Answer::Json(200, at("5m")),
            Answer::Quiet,
            Answer::Json(200, at("6m")),
            Answer::Quiet,
            Answer::Json(200, at("7m")),
        ]);
        for text in ["5m", "6m", "7m"] {
            let row = rows(&mut stream).await.remove(0);
            assert_eq!(cells(&row)[0].1, text, "{title}");
            assert!(!row.extra.columns[0].sortable, "{title} sorts as text");
        }
    }
}

/// Or a slow list would be read without end.
#[tokio::test(start_paused = true)]
async fn a_slow_list_is_shown_for_a_minute_too() {
    let mut seen = definitions();
    seen[1]["name"] = json!("Last Seen");
    let mut first = table("5", seen.clone(), &[("a", json!("5m"), json!(1))]);
    first["metadata"]["continue"] = json!("more");
    let more = table("5", seen, &[("b", json!("5m"), json!(1))]);
    let (mut stream, asked) = script(vec![Answer::Late(35, first), Answer::Late(35, more)]);
    rows(&mut stream).await;
    tokio::time::sleep(Duration::from_secs(55)).await;
    assert_eq!(asked.lock().unwrap().len(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_kind_without_such_a_column_is_not_listed_again() {
    let (mut stream, asked) = script(vec![listed()]);
    rows(&mut stream).await;
    tokio::time::sleep(Duration::from_secs(200)).await;
    assert_eq!(asked.lock().unwrap().len(), 2);
}

/// Some aggregated servers print nothing. Names and ages are better than none.
#[tokio::test(start_paused = true)]
async fn a_server_that_cannot_print_is_asked_for_metadata() {
    let list = json!({"kind": "PartialObjectMetadataList", "apiVersion": "meta.k8s.io/v1",
        "metadata": {"resourceVersion": "5"},
        "items": [{"metadata": {"name": "a", "namespace": "ns", "uid": "ua"}}]});
    let refusal = json!({"kind": "Status", "apiVersion": "v1", "metadata": {},
        "status": "Failure", "reason": "NotAcceptable", "code": 406});
    for unprinted in [Answer::Json(406, refusal), Answer::Json(200, list.clone())] {
        let (mut stream, asked) = script(vec![unprinted, Answer::Json(200, list.clone())]);
        let rows = rows(&mut stream).await;
        assert_eq!(rows[0].name, "a");
        assert_eq!(cells(&rows[0]), []);
        assert!(
            asked.lock().unwrap()[1]
                .accept
                .contains("PartialObjectMetadata")
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_page_or_watch_is_told_and_retried() {
    let error = |code: u16| {
        Answer::Json(
            code,
            json!({"kind": "Status", "apiVersion": "v1", "metadata": {}, "status": "Failure",
                "message": "SYNTHETIC", "reason": "InternalError", "code": code}),
        )
    };
    let gone = json!({"type": "ERROR", "object": {"kind": "Status", "apiVersion": "v1",
        "metadata": {}, "status": "Failure", "reason": "Expired", "code": 410}});
    let (mut stream, _) = script(vec![
        error(500),
        listed(),
        error(500),
        listed(),
        Answer::Events(vec![gone]),
        listed(),
    ]);
    let lost = WatchUpdate::Failed(Failure::Disconnected("HTTP 500 InternalError".into()));
    assert_eq!(next(&mut stream).await, lost);
    rows(&mut stream).await;
    assert_eq!(next(&mut stream).await, lost);
    rows(&mut stream).await;
    // A 410 says nothing.
    rows(&mut stream).await;
}

/// Printing may fail for one object, and then the server sends it whole.
#[tokio::test(start_paused = true)]
async fn an_event_that_is_no_table_is_not_lost() {
    let whole = json!({"kind": "Widget", "apiVersion": "a.example/v1",
        "metadata": {"name": "b", "namespace": "ns", "uid": "ub", "resourceVersion": "6"}});
    let two = [("a", json!("x"), json!(1)), ("b", json!("y"), json!(2))];
    let (mut stream, _) = script(vec![
        listed(),
        Answer::Events(vec![json!({"type": "ADDED", "object": whole})]),
        Answer::Json(200, table("6", definitions(), &two)),
    ]);
    assert_eq!(rows(&mut stream).await.len(), 1);
    assert_eq!(rows(&mut stream).await.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_page_that_is_no_table_does_not_shorten_the_list() {
    let mut first = table("5", definitions(), &[("a", json!("x"), json!(1))]);
    first["metadata"]["continue"] = json!("more");
    let whole = json!({"kind": "WidgetList", "metadata": {"resourceVersion": "5"}, "items": [{}]});
    let second = table("5", json!([]), &[("b", json!("y"), json!(2))]);
    let (mut stream, _) = script(vec![
        Answer::Json(200, first.clone()),
        Answer::Json(200, whole),
        Answer::Json(200, first),
        Answer::Json(200, second),
    ]);
    assert_eq!(rows(&mut stream).await.len(), 2);
}

/// A proxy may answer each watch and close it.
#[tokio::test(start_paused = true)]
async fn a_watch_that_ends_at_once_is_not_opened_without_pause() {
    let mut answers = vec![listed()];
    answers.extend((0..1_000).map(|_| Answer::Events(vec![])));
    let (mut stream, asked) = script(answers);
    rows(&mut stream).await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    let watches = asked.lock().unwrap().len() - 1;
    assert!((2..=11).contains(&watches), "{watches}");
}

#[tokio::test(start_paused = true)]
async fn a_watch_that_never_opens_is_told() {
    let (mut stream, _) = script(vec![listed(), Answer::Silent, listed()]);
    rows(&mut stream).await;
    let began = tokio::time::Instant::now();
    let late = Failure::Disconnected("network error (TimedOut)".into());
    assert_eq!(next(&mut stream).await, WatchUpdate::Failed(late));
    assert!(began.elapsed() < Duration::from_secs(60));
    rows(&mut stream).await;
}

/// The server would have ended it: the connection is dead.
#[tokio::test(start_paused = true)]
async fn a_watch_silent_for_too_long_is_opened_again() {
    let (mut stream, asked) = script(vec![listed()]);
    rows(&mut stream).await;
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert_eq!(asked.lock().unwrap().len(), 3);
}
