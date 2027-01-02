mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use futures::{StreamExt, stream};
use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::jiff::{SignedDuration, Timestamp};
use kube::Error;
use kube::api::DynamicObject;
use kube::config::Kubeconfig;
use kube::core::Status;
use kube::runtime::watcher::{self, Event};
use kybernetra::catalog::Resource;
use kybernetra::health::{Health, Level};
use kybernetra::logs::{LogEnd, LogEvent, LogRequest};
use kybernetra::session::{Failure, Row, Trouble, WatchUpdate, Why};
use kybernetra::topology::{ObjectRef, TopologyError};
use kybernetra_cluster::kube::{
    AbortOnDrop, Io, KubeBackend, KubeConnector, Rows, classify_watch, forward_latest, restarting,
    stamped, update_for,
};
use kybernetra_cluster::settings::Store;
use kybernetra_cluster::{Backend, Connector, ContextEntry, Source, Timed, Told, watch_together};
use serde_json::{Value, json};
use support::{client_and_handle, hang, json_response, serve, status};
use tokio::runtime::{Builder, Handle};
use tokio::sync::{mpsc, oneshot};

fn object(name: &str, uid: Option<&str>) -> DynamicObject {
    let mut metadata = json!({"name": name, "namespace": "ns"});
    if let Some(uid) = uid {
        metadata["uid"] = json!(uid);
    }
    serde_json::from_value(json!({"apiVersion": "v1", "kind": "ConfigMap", "metadata": metadata}))
        .unwrap()
}

fn names(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|r| r.name.as_str()).collect()
}

fn configmaps() -> Resource {
    Resource {
        group: String::new(),
        version: "v1".into(),
        kind: "ConfigMap".into(),
        singular: "configmap".into(),
        plural: "configmaps".into(),
        short_names: vec!["cm".into()],
        namespaced: true,
    }
}

fn row(name: &str) -> Row {
    Row {
        name: name.into(),
        namespace: Some("ns".into()),
        uid: format!("u{name}"),
        ..Default::default()
    }
}

// ---- Rows ----------------------------------------------------------------

#[test]
fn fold_replaces_on_init_done_and_tracks_changes() {
    let mut rows = Rows::default();
    let (a, b, c) = (
        object("a", Some("ua")),
        object("b", Some("ub")),
        object("c", Some("uc")),
    );

    assert_eq!(rows.fold(Event::<DynamicObject>::Init), None);
    assert_eq!(rows.fold(Event::InitApply(a.clone())), None);
    assert_eq!(rows.fold(Event::InitApply(b.clone())), None);
    assert_eq!(
        names(&rows.fold(Event::<DynamicObject>::InitDone).unwrap()),
        ["a", "b"]
    );

    assert_eq!(
        names(&rows.fold(Event::Apply(c.clone())).unwrap()),
        ["a", "b", "c"]
    );
    assert_eq!(names(&rows.fold(Event::Delete(a)).unwrap()), ["b", "c"]);

    assert_eq!(rows.fold(Event::<DynamicObject>::Init), None);
    assert_eq!(rows.fold(Event::InitApply(c)), None);
    assert_eq!(
        names(&rows.fold(Event::<DynamicObject>::InitDone).unwrap()),
        ["c"]
    );
}

#[test]
fn an_apply_that_leaves_the_row_unchanged_sends_no_snapshot() {
    let mut rows = Rows::default();
    let a = object("a", Some("ua"));
    rows.fold(Event::<DynamicObject>::Init);
    rows.fold(Event::InitApply(a.clone()));
    rows.fold(Event::<DynamicObject>::InitDone);

    assert_eq!(rows.fold(Event::Apply(a)), None, "a status-only update");
    // A rename under the same uid is a visible change.
    let renamed = rows.fold(Event::Apply(object("a2", Some("ua")))).unwrap();
    assert_eq!(names(&renamed), ["a2"]);
}

/// A label may be all that changed, and the table can be narrowed by it.
#[test]
fn a_row_follows_the_labels_of_its_object() {
    let labelled = |labels: Value| {
        let pod: Pod = serde_json::from_value(json!({"metadata": {
            "name": "a", "namespace": "ns", "uid": "ua", "labels": labels,
            "annotations": {"note": "x"}}}))
        .unwrap();
        pod
    };
    let label = |rows: Option<Vec<Row>>, key: &str| {
        let labels = rows.expect("a snapshot")[0].labels.clone();
        labels.and_then(|labels| labels.get(key).cloned())
    };
    let mut rows = Rows::default();
    rows.fold(Event::<Pod>::Init);
    rows.fold(Event::InitApply(labelled(
        json!({"app": "web", "empty": ""}),
    )));
    let first = rows.fold(Event::<Pod>::InitDone);
    assert_eq!(label(first.clone(), "app").as_deref(), Some("web"));
    assert_eq!(label(first.clone(), "empty").as_deref(), Some(""));
    assert_eq!(label(first.clone(), "note"), None, "not an annotation");

    let other = object("b", Some("ub"));
    let next = rows.fold(Event::Apply(other)).unwrap();
    let shared = |rows: &[Row]| rows[0].labels.clone().unwrap();
    assert!(Arc::ptr_eq(&shared(&next), &shared(&first.unwrap())));

    let changed = rows.fold(Event::Apply(labelled(json!({"app": "api"}))));
    assert_eq!(label(changed, "app").as_deref(), Some("api"));
    let bare = rows.fold(Event::Apply(labelled(json!({}))));
    assert_eq!(bare.unwrap()[0].labels, None);
}

#[test]
fn an_empty_list_is_an_empty_snapshot() {
    let mut rows = Rows::default();
    rows.fold(Event::<DynamicObject>::Init);
    assert_eq!(rows.fold(Event::<DynamicObject>::InitDone), Some(vec![]));
}

#[test]
fn rows_are_keyed_by_uid_then_namespace_and_name_and_sorted() {
    let mut rows = Rows::default();
    rows.fold(Event::<DynamicObject>::Init);
    rows.fold(Event::InitApply(object("b", Some("same"))));
    rows.fold(Event::InitApply(object("a", Some("same")))); // same uid: replaces
    rows.fold(Event::InitApply(object("z", None)));
    rows.fold(Event::InitApply(object("m", None)));
    let snapshot = rows.fold(Event::<DynamicObject>::InitDone).unwrap();

    assert_eq!(names(&snapshot), ["a", "m", "z"]);
    assert_eq!(snapshot[0].uid, "same");
    assert!(snapshot[1].uid.is_empty());
    assert_eq!(snapshot[1].key(), "ns/m");
    assert_eq!(snapshot[0].namespace.as_deref(), Some("ns"));
}

// ---- classify_watch --------------------------------------------------------

fn api(code: u16, reason: &str) -> Error {
    Error::Api(
        Status::failure("Bearer secret-token", reason)
            .with_code(code)
            .boxed(),
    )
}

#[test]
fn classify_watch_uses_the_same_allow_list() {
    let action = "list configmaps in ns";
    assert_eq!(
        classify_watch(
            &watcher::Error::InitialListFailed(api(403, "Forbidden")),
            action
        ),
        Failure::Forbidden("cannot list configmaps in ns".into())
    );
    assert!(matches!(
        classify_watch(&watcher::Error::WatchStartFailed(api(401, "")), action),
        Failure::Unauthorized(_)
    ));
    let refused = Error::Service(Box::new(std::io::Error::from(
        std::io::ErrorKind::ConnectionRefused,
    )));
    assert_eq!(
        classify_watch(&watcher::Error::WatchFailed(refused), action),
        Failure::Disconnected("network error (ConnectionRefused)".into())
    );
    let status = Status::failure("token=abc", "x token=abc")
        .with_code(500)
        .boxed();
    assert_eq!(
        classify_watch(&watcher::Error::WatchError(status), action),
        Failure::Disconnected("HTTP 500".into())
    );
    assert!(matches!(
        classify_watch(&watcher::Error::NoResourceVersion, action),
        Failure::Disconnected(_)
    ));
}

#[test]
fn a_410_is_a_silent_resync_not_a_disconnect() {
    let gone = watcher::Error::WatchError(Status::failure("", "Expired").with_code(410).boxed());
    assert_eq!(update_for(&gone, "list"), None);

    let reset = watcher::Error::WatchError(Status::failure("", "Oops").with_code(500).boxed());
    assert!(matches!(
        update_for(&reset, "list"),
        Some(WatchUpdate::Failed(Failure::Disconnected(_)))
    ));
}

#[test]
fn a_404_on_the_list_or_watch_means_the_kind_is_gone() {
    let unavailable = |err: watcher::Error| classify_watch(&err, "list widgets");
    for err in [
        watcher::Error::InitialListFailed(api(404, "NotFound")),
        watcher::Error::WatchStartFailed(api(404, "NotFound")),
        watcher::Error::WatchFailed(api(404, "NotFound")),
        watcher::Error::WatchError(Status::failure("", "NotFound").with_code(404).boxed()),
    ] {
        assert!(matches!(unavailable(err), Failure::Unavailable(_)));
    }
}

#[test]
fn a_failed_credential_refresh_is_retried_but_a_401_is_not() {
    let refresh = Error::Auth(kube::client::AuthError::UnrefreshableTokenResponse);
    let failure = classify_watch(&watcher::Error::WatchFailed(refresh), "list");
    assert!(matches!(failure, Failure::Disconnected(_)), "{failure:?}");

    let rejected = classify_watch(
        &watcher::Error::WatchFailed(api(401, "Unauthorized")),
        "list",
    );
    assert!(matches!(rejected, Failure::Unauthorized(_)));
}

#[tokio::test]
async fn an_unavailable_kind_ends_the_watch() {
    let input = untimed(vec![
        WatchUpdate::Failed(Failure::Unavailable("gone".into())),
        snapshots(1).remove(0),
    ]);
    let (tx, rx) = mpsc::channel(1);
    let got = drain(forward_latest(input, tx), rx).await;
    assert_eq!(got.len(), 1, "{got:?}");
}

#[test]
fn a_client_error_no_retry_can_fix_ends_the_watch() {
    for code in [400, 405, 406, 422] {
        for err in [
            watcher::Error::InitialListFailed(api(code, "NotAcceptable")),
            watcher::Error::WatchStartFailed(api(code, "NotAcceptable")),
            watcher::Error::WatchFailed(api(code, "NotAcceptable")),
            watcher::Error::WatchError(
                Status::failure("", "NotAcceptable").with_code(code).boxed(),
            ),
        ] {
            let failure = classify_watch(&err, "list pods in payments");
            assert!(
                matches!(&failure, Failure::Unavailable(t) if t.contains(&code.to_string())),
                "{code}: {failure:?}"
            );
        }
    }
}

#[test]
fn errors_a_retry_can_fix_keep_the_watch_going() {
    for code in [408, 429, 500, 502, 503, 504] {
        let failure = classify_watch(
            &watcher::Error::WatchStartFailed(api(code, "Retry")),
            "list pods in payments",
        );
        assert!(matches!(failure, Failure::Disconnected(_)), "{code}");
    }
}

#[test]
fn a_refused_watch_is_called_a_watch_not_a_list() {
    let forbidden = |err| classify_watch(&err, "list pods in payments");
    assert_eq!(
        forbidden(watcher::Error::InitialListFailed(api(403, "Forbidden"))),
        Failure::Forbidden("cannot list pods in payments".into())
    );
    for err in [
        watcher::Error::WatchStartFailed(api(403, "Forbidden")),
        watcher::Error::WatchFailed(api(403, "Forbidden")),
        watcher::Error::WatchError(Status::failure("", "Forbidden").with_code(403).boxed()),
    ] {
        assert_eq!(
            forbidden(err),
            Failure::Forbidden("cannot watch pods in payments".into())
        );
    }
}

// ---- restarting -----------------------------------------------------------------

type Item = Result<Event<DynamicObject>, watcher::Error>;

/// A list of `names`, as one watcher run delivers it.
fn listed(names: &[&str]) -> Vec<Item> {
    let mut items = vec![Ok(Event::Init)];
    items.extend(
        names
            .iter()
            .map(|n| Ok(Event::InitApply(object(n, Some(&format!("u{n}")))))),
    );
    items.push(Ok(Event::InitDone));
    items
}

/// A run whose list request fails: the watcher says `Init` before it asks.
fn failing(item: Item) -> Vec<Item> {
    vec![Ok(Event::Init), item]
}

/// Hands out one scripted run per start; the number of starts is `starts`.
fn scripted(
    runs: Vec<Vec<Item>>,
) -> (
    impl Fn() -> stream::BoxStream<'static, Item> + Send + Sync,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    let runs = std::sync::Mutex::new(runs.into_iter());
    let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = starts.clone();
    let make = move || {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let run = runs.lock().unwrap().next().unwrap_or_default();
        // A run that ends is a watcher that stopped; this one then hangs.
        stream::iter(run).chain(stream::pending()).boxed()
    };
    (make, starts)
}

#[tokio::test]
async fn a_watch_that_failed_lists_again_so_the_banner_can_clear() {
    let mut first = listed(&["a"]);
    first.push(Err(watcher::Error::WatchFailed(api(500, "InternalError"))));
    let (make, starts) = scripted(vec![first, listed(&["a"])]);

    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_millis(1)));
    let mut got = Vec::new();
    for _ in 0..3 {
        got.push(
            tokio::time::timeout(Duration::from_secs(2), updates.next())
                .await
                .unwrap()
                .unwrap(),
        );
    }
    assert!(matches!(&got[0], WatchUpdate::Snapshot(rows) if names(rows) == ["a"]));
    assert!(matches!(
        &got[1],
        WatchUpdate::Failed(Failure::Disconnected(_))
    ));
    // Nothing changed on the server, yet a snapshot follows: the list is the proof.
    assert!(matches!(&got[2], WatchUpdate::Snapshot(rows) if names(rows) == ["a"]));
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_410_restarts_at_once_and_says_nothing() {
    let gone = Err(watcher::Error::WatchError(
        Status::failure("", "Expired").with_code(410).boxed(),
    ));
    let mut first = listed(&["a"]);
    first.push(gone);
    let (make, starts) = scripted(vec![first, listed(&["a", "b"])]);

    // A long delay would time the test out if a 410 waited for it.
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(60)));
    let first = updates.next().await.unwrap();
    assert!(matches!(first, WatchUpdate::Snapshot(_)));
    let second = tokio::time::timeout(Duration::from_secs(2), updates.next())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(&second, WatchUpdate::Snapshot(rows) if names(rows) == ["a", "b"]));
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// A run whose list request cannot get a token.
fn refresh_failure() -> Vec<Item> {
    failing(Err(watcher::Error::InitialListFailed(Error::Auth(
        kube::client::AuthError::UnrefreshableTokenResponse,
    ))))
}

async fn expect_disconnected(
    updates: &mut (impl futures::Stream<Item = WatchUpdate> + Unpin),
    times: usize,
) {
    for n in 0..times {
        let update = updates.next().await;
        assert!(
            matches!(update, Some(WatchUpdate::Failed(Failure::Disconnected(_)))),
            "update {n}: {update:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn credential_refresh_that_keeps_failing_ends_as_unauthorized() {
    let (make, starts) = scripted((0..12).map(|_| refresh_failure()).collect());
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));
    let begin = tokio::time::Instant::now();
    expect_disconnected(&mut updates, 11).await;
    assert!(matches!(
        updates.next().await,
        Some(WatchUpdate::Failed(Failure::Unauthorized(_)))
    ));
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 12);
    // Long enough for a woken laptop to find its network again.
    assert!(begin.elapsed() > Duration::from_secs(180));
}

#[tokio::test(start_paused = true)]
async fn a_watch_outlasts_an_outage_that_breaks_the_refresh() {
    let mut runs: Vec<_> = (0..6).map(|_| refresh_failure()).collect();
    runs.push(listed(&["a"]));
    let (make, _) = scripted(runs);
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));
    expect_disconnected(&mut updates, 6).await;
    assert!(matches!(
        updates.next().await,
        Some(WatchUpdate::Snapshot(rows)) if names(&rows) == ["a"]
    ));
}

#[tokio::test(start_paused = true)]
async fn a_refresh_failure_count_starts_over_after_a_good_list() {
    let mut runs: Vec<_> = (0..11).map(|_| refresh_failure()).collect();
    let mut good = listed(&["a"]);
    good.extend(refresh_failure().split_off(1));
    runs.push(good);
    let (make, _) = scripted(runs);
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));
    expect_disconnected(&mut updates, 11).await;
    assert!(matches!(
        updates.next().await,
        Some(WatchUpdate::Snapshot(_))
    ));
    expect_disconnected(&mut updates, 1).await;
}

fn gone() -> Item {
    Err(watcher::Error::WatchError(
        Status::failure("", "Expired").with_code(410).boxed(),
    ))
}

#[tokio::test(start_paused = true)]
async fn a_410_after_a_quiet_but_healthy_watch_restarts_at_once() {
    // Nothing changes in the namespace, so no event arrives before the 410.
    let make = || {
        stream::iter(listed(&["a"]))
            .chain(stream::once(async {
                tokio::time::sleep(Duration::from_secs(20)).await;
                gone()
            }))
            .boxed()
    };
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));

    let begin = tokio::time::Instant::now();
    for _ in 0..3 {
        assert!(matches!(
            updates.next().await,
            Some(WatchUpdate::Snapshot(_))
        ));
    }
    // 20 s of watching per run and no wait added by the 410s.
    assert_eq!(begin.elapsed(), Duration::from_secs(40));
}

#[tokio::test(start_paused = true)]
async fn a_410_that_repeats_with_no_watch_event_backs_off() {
    let run = || {
        let mut run = listed(&["a"]);
        run.push(gone());
        run
    };
    let (make, starts) = scripted(vec![run(), run(), run()]);
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));

    let begin = tokio::time::Instant::now();
    for _ in 0..3 {
        assert!(matches!(
            updates.next().await,
            Some(WatchUpdate::Snapshot(_))
        ));
    }
    // The first 410 relisted at once; the second waited 1 s.
    assert_eq!(begin.elapsed(), Duration::from_secs(1));
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn a_410_after_a_watch_event_restarts_at_once_again() {
    let run = || {
        let mut run = listed(&["a"]);
        run.push(Ok(Event::Apply(object("b", Some("ub")))));
        run.push(gone());
        run
    };
    let (make, _) = scripted(vec![run(), run(), listed(&["a"])]);
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(60)));

    let begin = tokio::time::Instant::now();
    for _ in 0..5 {
        assert!(matches!(
            updates.next().await,
            Some(WatchUpdate::Snapshot(_))
        ));
    }
    assert_eq!(begin.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn a_410_on_the_watch_request_itself_relists_at_once() {
    let mut first = listed(&["a"]);
    first.push(Err(watcher::Error::WatchStartFailed(api(410, "Expired"))));
    let (make, _) = scripted(vec![first, listed(&["a", "b"])]);
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(60)));

    let begin = tokio::time::Instant::now();
    assert!(matches!(
        updates.next().await,
        Some(WatchUpdate::Snapshot(_))
    ));
    // No disconnect in between, and no wait.
    assert!(matches!(
        updates.next().await,
        Some(WatchUpdate::Snapshot(rows)) if names(&rows) == ["a", "b"]
    ));
    assert_eq!(begin.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn a_slow_list_does_not_count_as_healthy_watching() {
    // The list takes 12 s, then the watch request is refused at once.
    let make = || {
        stream::once(tokio::time::sleep(Duration::from_secs(12)))
            .flat_map(|()| {
                let mut run = listed(&["a"]);
                run.push(Err(watcher::Error::WatchStartFailed(api(410, "Expired"))));
                stream::iter(run)
            })
            .boxed()
    };
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));

    let begin = tokio::time::Instant::now();
    for _ in 0..3 {
        assert!(matches!(
            updates.next().await,
            Some(WatchUpdate::Snapshot(_))
        ));
    }
    // Three lists, and a 1 s wait before the third: the second 410 backs off.
    assert_eq!(begin.elapsed(), Duration::from_secs(37));
}

#[tokio::test(start_paused = true)]
async fn a_list_that_keeps_answering_410_is_shown() {
    let expired = || failing(Err(watcher::Error::InitialListFailed(api(410, "Expired"))));
    let (make, _) = scripted(vec![expired(), expired(), listed(&["a"])]);
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));

    assert!(matches!(
        updates.next().await,
        Some(WatchUpdate::Failed(Failure::Disconnected(_)))
    ));
    assert!(matches!(
        updates.next().await,
        Some(WatchUpdate::Snapshot(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn refresh_failures_must_be_consecutive_to_end_the_watch() {
    let other = || Err(watcher::Error::WatchFailed(api(503, "Unavailable")));
    let mut runs = Vec::new();
    for _ in 0..2 {
        runs.extend((0..11).map(|_| refresh_failure()));
        runs.push(failing(other()));
        runs.extend((0..11).map(|_| refresh_failure()));
        runs.push(failing(gone()));
    }
    let (make, _) = scripted(runs);
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));
    // Each 410 says nothing; every other start is a disconnect, never more.
    expect_disconnected(&mut updates, 2 * (11 + 1 + 11)).await;
}

#[tokio::test(start_paused = true)]
async fn repeated_failures_wait_longer_each_time() {
    let fail = || Err(watcher::Error::WatchFailed(api(503, "Unavailable")));
    let (make, starts) = scripted(vec![vec![fail()], vec![fail()], vec![fail()]]);
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));

    let begin = tokio::time::Instant::now();
    for _ in 0..3 {
        assert!(matches!(updates.next().await, Some(WatchUpdate::Failed(_))));
    }
    // Waits before the 2nd and 3rd start: 1 s, then 2 s.
    assert_eq!(begin.elapsed(), Duration::from_secs(3));
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn the_wait_stops_growing_at_thirty_seconds() {
    // Both ways a start can fail: an error answer, and a list that hangs.
    let error = || {
        stream::iter([Err(watcher::Error::WatchFailed(api(503, "Unavailable")))])
            .chain(stream::pending())
            .boxed()
    };
    let hang = || stream::pending::<Item>().boxed();
    for (make, per_start) in [
        (Box::new(error) as Box<dyn Fn() -> _ + Send + Sync>, 0),
        (Box::new(hang), 40),
    ] {
        let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));
        let begin = tokio::time::Instant::now();
        for _ in 0..8 {
            assert!(matches!(updates.next().await, Some(WatchUpdate::Failed(_))));
        }
        let waits = 1 + 2 + 4 + 8 + 16 + 30 + 30;
        assert_eq!(begin.elapsed(), Duration::from_secs(8 * per_start + waits));
    }
}

#[tokio::test(start_paused = true)]
async fn a_watch_that_worked_waits_the_first_delay_again() {
    let fail = || Err(watcher::Error::WatchFailed(api(503, "Unavailable")));
    let mut worked = listed(&["a"]);
    worked.push(Ok(Event::Apply(object("b", Some("ub")))));
    worked.push(fail());
    let (make, _) = scripted(vec![vec![fail()], vec![fail()], worked, listed(&["a"])]);
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));

    let begin = tokio::time::Instant::now();
    // Two failures, the run that worked and then failed, and the next list.
    for _ in 0..6 {
        updates.next().await.unwrap();
    }
    assert_eq!(begin.elapsed(), Duration::from_secs(1 + 2 + 1));
}

// ---- forward_latest ----------------------------------------------------------

fn snapshots(count: usize) -> Vec<WatchUpdate> {
    (1..=count)
        .map(|n| WatchUpdate::Snapshot((0..n).map(|i| row(&i.to_string())).collect()))
        .collect()
}

fn untimed(updates: Vec<WatchUpdate>) -> impl futures::Stream<Item = Timed> + Unpin {
    stream::iter(updates).map(Timed::from)
}

/// Runs `forward` while reading everything it sends, so a full channel
/// never stalls the test.
async fn drain(
    forward: impl std::future::Future<Output = ()>,
    mut rx: mpsc::Receiver<Timed>,
) -> Vec<WatchUpdate> {
    let collect = async {
        let mut got = Vec::new();
        while let Some(told) = rx.recv().await {
            got.push(told.update);
        }
        got
    };
    tokio::join!(forward, collect).1
}

#[tokio::test]
async fn slow_consumer_gets_latest_snapshot() {
    let (tx, mut rx) = mpsc::channel(1);
    let mut forward = Box::pin(forward_latest(untimed(snapshots(50)), tx));
    // One poll reads the whole input, then waits for room in the channel.
    assert!(futures::poll!(forward.as_mut()).is_pending());

    let first = rx.recv().await.unwrap();
    forward.await;
    let mut got = vec![first.update];
    while let Some(told) = rx.recv().await {
        got.push(told.update);
    }

    assert!(got.len() <= 2, "{} items", got.len());
    match got.last().unwrap() {
        WatchUpdate::Snapshot(rows) => assert_eq!(rows.len(), 50),
        other => panic!("expected the latest snapshot, got {other:?}"),
    }
}

#[tokio::test]
async fn terminal_failure_is_not_coalesced_away() {
    let forbidden = WatchUpdate::Failed(Failure::Forbidden("cannot list".into()));
    let input = vec![
        snapshots(1).remove(0),
        snapshots(2).remove(1),
        forbidden.clone(),
    ];
    let (tx, rx) = mpsc::channel(1);
    let mut forward = Box::pin(forward_latest(untimed(input), tx));
    assert!(futures::poll!(forward.as_mut()).is_pending());

    let got = drain(forward, rx).await;
    assert_eq!(got.last(), Some(&forbidden));
}

#[tokio::test]
async fn forwarding_stops_reading_after_a_terminal_failure() {
    let input = untimed(vec![
        WatchUpdate::Failed(Failure::Unauthorized("no".into())),
        snapshots(1).remove(0),
    ]);
    let (tx, mut rx) = mpsc::channel(1);
    forward_latest(input, tx).await;

    assert!(matches!(
        rx.recv().await.map(|told| told.update),
        Some(WatchUpdate::Failed(Failure::Unauthorized(_)))
    ));
    assert!(
        rx.recv().await.is_none(),
        "nothing follows a terminal failure"
    );
}

#[tokio::test]
async fn forwarding_stops_when_the_receiver_closes() {
    let (tx, rx) = mpsc::channel(1);
    drop(rx);
    let never = stream::pending::<Timed>();
    tokio::time::timeout(Duration::from_secs(1), forward_latest(never, tx))
        .await
        .expect("forward_latest must return when the receiver is gone");
}

#[tokio::test]
async fn a_disconnect_is_replaced_by_a_newer_snapshot() {
    let input = vec![
        snapshots(1).remove(0),
        WatchUpdate::Failed(Failure::Disconnected("eof".into())),
        snapshots(3).remove(2),
    ];
    let (tx, mut rx) = mpsc::channel(1);
    let mut forward = Box::pin(forward_latest(untimed(input), tx));
    assert!(futures::poll!(forward.as_mut()).is_pending());

    let first = rx.recv().await.unwrap();
    forward.await;
    let mut got = vec![first.update];
    while let Some(told) = rx.recv().await {
        got.push(told.update);
    }
    assert!(
        !got.iter().any(|u| matches!(u, WatchUpdate::Failed(_))),
        "{got:?}"
    );
}

#[tokio::test]
async fn a_disconnect_does_not_overwrite_an_unread_snapshot() {
    let disconnect = WatchUpdate::Failed(Failure::Disconnected("eof".into()));
    let input = vec![
        snapshots(1).remove(0),
        snapshots(2).remove(1),
        disconnect.clone(),
    ];
    let (tx, rx) = mpsc::channel(1);
    let mut forward = Box::pin(forward_latest(untimed(input), tx));
    assert!(futures::poll!(forward.as_mut()).is_pending());

    let got = drain(forward, rx).await;
    // The newest snapshot is delivered before the failure, never replaced by it.
    assert_eq!(got.last(), Some(&disconnect), "{got:?}");
    match &got[got.len() - 2] {
        WatchUpdate::Snapshot(rows) => assert_eq!(rows.len(), 2),
        other => panic!("expected the newest snapshot before the failure, got {other:?}"),
    }
}

// ---- when data arrived --------------------------------------------------------

#[tokio::test]
async fn a_time_is_of_the_arrival_not_of_the_reading() {
    let clock = Arc::new(AtomicI64::new(100));
    let now = clock.clone();
    let updates = stamped(stream::iter(snapshots(2)), move || {
        now.load(Ordering::SeqCst)
    });
    let (tx, mut rx) = mpsc::channel(1);
    let mut forward = Box::pin(forward_latest(Box::pin(updates), tx));
    // One waits in the channel now, the other for room in it.
    assert!(futures::poll!(forward.as_mut()).is_pending());
    clock.store(300, Ordering::SeqCst);

    let first = rx.recv().await.unwrap();
    forward.await;
    let second = rx.recv().await.unwrap();
    assert_eq!((first.at, second.at), (Some(100), Some(100)));
}

/// Three snapshots with nobody reading, so that the third replaces the second.
async fn last_of_three(second: Option<i64>, third: Option<i64>) -> Timed {
    let times = [Some(1), second, third];
    let updates = snapshots(3).into_iter().zip(times);
    let updates = updates.map(|(update, at)| Timed { update, at });
    let (tx, mut rx) = mpsc::channel(1);
    let mut forward = Box::pin(forward_latest(stream::iter(updates), tx));
    assert!(futures::poll!(forward.as_mut()).is_pending());
    assert_eq!(rx.recv().await.unwrap().at, Some(1));
    forward.await;
    let last = rx.recv().await.unwrap();
    assert!(matches!(&last.update, WatchUpdate::Snapshot(rows) if rows.len() == 3));
    assert_eq!(rx.recv().await, None);
    last
}

#[tokio::test]
async fn a_count_does_not_make_a_waiting_list_newer() {
    assert_eq!(last_of_three(Some(100), None).await.at, Some(100));
}

#[tokio::test]
async fn a_newer_list_brings_its_own_time() {
    assert_eq!(last_of_three(Some(100), Some(200)).await.at, Some(200));
}

#[tokio::test]
async fn only_a_list_has_a_time() {
    let updates = vec![
        WatchUpdate::Snapshot(vec![]),
        WatchUpdate::Failed(Failure::Disconnected("eof".into())),
        WatchUpdate::WatchDenied("no".into()),
    ];
    let told: Vec<_> = stamped(stream::iter(updates.clone()), || 100)
        .collect()
        .await;
    let expected = updates.into_iter().zip([Some(100), None, None]);
    let expected: Vec<_> = expected.map(|(update, at)| Timed { update, at }).collect();
    assert_eq!(told, expected);
}

/// Whole objects, Nodes with their Pods counted, and tables. That the time is taken
/// before anything waits is held by the types: what may wait takes `Timed`.
#[tokio::test]
async fn each_way_through_a_backend_has_a_time() {
    let kind = |kind: &str, plural: &str, namespaced| Resource {
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: plural.into(),
        namespaced,
        ..configmaps()
    };
    for (resource, path, list) in [
        (
            kind("Pod", "pods", true),
            "/api/v1/namespaces/ns/pods",
            "PodList",
        ),
        (kind("Node", "nodes", false), "/api/v1/nodes", "NodeList"),
        (configmaps(), LIST_PATH, "ConfigMapList"),
    ] {
        let body = json!({"apiVersion": "v1", "kind": list,
            "metadata": {"resourceVersion": "5"}, "items": []});
        let client = serve(vec![support::ok(path, body)]);
        let told = next(&mut backend(client).watch_timed(&resource, Some("ns"))).await;
        let told = told.unwrap();
        assert_eq!(told.update, WatchUpdate::Snapshot(vec![]), "{list}");
        assert!(told.at.is_some(), "{list}");
    }
}

// ---- the watch against a scripted API ----------------------------------------

const LIST_PATH: &str = "/api/v1/namespaces/ns/configmaps";

fn list_body(names: &[&str]) -> Value {
    let items: Vec<_> = names
        .iter()
        .map(|n| {
            json!({"apiVersion": "v1", "kind": "ConfigMap",
            "metadata": {"name": n, "namespace": "ns", "uid": format!("u{n}")}})
        })
        .collect();
    json!({"apiVersion": "v1", "kind": "ConfigMapList", "metadata": {"resourceVersion": "5"}, "items": items})
}

/// Answers the list at once. The first watch request waits for `release`,
/// then gets one ADDED event; later watch requests are held and never answered.
fn script_watch(
    mut handle: support::MockHandle,
    list: Value,
    release: Option<(oneshot::Receiver<()>, Value)>,
) {
    tokio::spawn(async move {
        let mut release = release;
        let mut held = Vec::new();
        while let Some((request, send)) = handle.next_request().await {
            let is_watch = request
                .uri()
                .query()
                .is_some_and(|q| q.contains("watch=true"));
            if !is_watch {
                send.send_response(json_response(200, &list));
            } else if let Some((signal, object)) = release.take() {
                let _ = signal.await;
                let line = format!("{}\n", json!({"type": "ADDED", "object": object}));
                let response = http::Response::builder()
                    .status(200)
                    .body(kube::client::Body::from(line.into_bytes()))
                    .unwrap();
                send.send_response(response);
            } else {
                held.push(send);
            }
        }
    });
}

fn backend(client: kube::Client) -> Arc<KubeBackend> {
    Arc::new(KubeBackend::new(client, Handle::current()))
}

async fn next<S: futures::Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("watch item")
}

#[tokio::test]
async fn watch_lists_then_streams_snapshot() {
    let (client, handle) = client_and_handle();
    let (release, signal) = oneshot::channel();
    let z = json!({"apiVersion": "v1", "kind": "ConfigMap",
        "metadata": {"name": "z", "namespace": "ns", "uid": "uz", "resourceVersion": "6"}});
    script_watch(handle, list_body(&["x", "y"]), Some((signal, z)));
    let mut stream = backend(client).watch(&configmaps(), Some("ns"));

    let Some(WatchUpdate::Snapshot(first)) = next(&mut stream).await else {
        panic!("expected the listed rows first");
    };
    assert_eq!(names(&first), ["x", "y"]);

    // Only now can the event arrive, so the two snapshots cannot be merged.
    release.send(()).unwrap();
    let Some(WatchUpdate::Snapshot(second)) = next(&mut stream).await else {
        panic!("expected a snapshot after the event");
    };
    assert_eq!(names(&second), ["x", "y", "z"]);
}

/// Lists `body` for `resource` and says whether each request, the list and then
/// the watch, asked for less than whole objects. Also the query of the list.
async fn watched(
    resource: &Resource,
    body: Value,
    expected: usize,
) -> (Vec<Row>, Vec<bool>, String) {
    let (client, mut handle) = client_and_handle();
    let accepts = Arc::new(std::sync::Mutex::new(Vec::<bool>::new()));
    let listed = Arc::new(std::sync::Mutex::new(String::new()));
    let query = listed.clone();
    let seen = accepts.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Some((request, send)) = handle.next_request().await {
            let is_watch = request
                .uri()
                .query()
                .is_some_and(|q| q.contains("watch=true"));
            let accept = request
                .headers()
                .get(http::header::ACCEPT)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            seen.lock()
                .unwrap()
                .push(accept.contains("PartialObjectMetadata") || accept.contains("as=Table"));
            if is_watch {
                held.push(send);
            } else {
                *query.lock().unwrap() = request.uri().query().unwrap_or_default().into();
                send.send_response(json_response(200, &body));
            }
        }
    });
    let mut stream = backend(client).watch(resource, Some("ns"));
    let Some(WatchUpdate::Snapshot(rows)) = next(&mut stream).await else {
        panic!("expected the listed rows");
    };
    tokio::time::timeout(Duration::from_secs(2), async {
        while accepts.lock().unwrap().len() < expected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the list and the watch were both requested");
    let accepts = accepts.lock().unwrap().clone();
    let listed = listed.lock().unwrap().clone();
    (rows, accepts, listed)
}

fn pods() -> Resource {
    Resource {
        kind: "Pod".into(),
        singular: "pod".into(),
        plural: "pods".into(),
        short_names: vec!["po".into()],
        ..configmaps()
    }
}

fn ready_pod() -> Value {
    json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": "a", "namespace": "ns", "uid": "ua", "resourceVersion": "1",
            "creationTimestamp": "2023-11-14T22:13:20Z"},
        "spec": {"containers": [
            {"name": "app", "env": [{"name": "TOKEN", "value": "SYNTHETIC-SECRET"}]}]},
        "status": {"phase": "Running", "message": "SYNTHETIC-MESSAGE", "containerStatuses": [
            {"name": "app", "ready": true, "restartCount": 0, "image": "", "imageID": "",
                "state": {"running": {}}}]}})
}

/// A Secrets or custom resources table must not download every value, but how a
/// Pod is doing is only in the whole object.
#[tokio::test]
async fn pods_are_watched_whole_and_other_kinds_are_not() {
    let list = json!({"apiVersion": "v1", "kind": "PodList",
        "metadata": {"resourceVersion": "5"}, "items": [ready_pod()]});
    let (rows, partial, query) = watched(&pods(), list, 2).await;
    assert!(query.contains("limit=100"), "{query}");
    assert_eq!(partial, [false, false]);
    assert_eq!(rows[0].created, Some(1_700_000_000));
    assert_eq!(
        rows[0].health,
        Some(Health {
            ready: 1,
            desired: 1,
            status: "Running".into(),
            level: Level::Good
        })
    );
    assert!(!format!("{rows:?}").contains("SYNTHETIC"));
    assert!(
        rows[0]
            .extra
            .cells
            .iter()
            .all(|cell| !cell.contains("SYNTHETIC"))
    );

    let secrets = Resource {
        kind: "Secret".into(),
        singular: "secret".into(),
        plural: "secrets".into(),
        ..configmaps()
    };
    let (rows, partial, query) = watched(&secrets, list_body(&["x"]), 3).await;
    // This server cannot print a table, so it is asked again.
    assert_eq!(partial, [true, true, true]);
    assert!(query.contains("limit=500"), "{query}");
    assert_eq!(rows[0].health, None);
}

#[tokio::test]
async fn an_object_without_spec_or_status_does_not_break_the_list() {
    let bare = json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": "bare", "namespace": "ns", "uid": "ub"}});
    let list = json!({"apiVersion": "v1", "kind": "PodList",
        "metadata": {"resourceVersion": "5"}, "items": [ready_pod(), bare]});
    let (rows, _, _) = watched(&pods(), list, 2).await;
    assert_eq!(names(&rows), ["a", "bare"]);
}

#[test]
fn only_a_change_that_shows_sends_a_snapshot() {
    let pod = |edit: &dyn Fn(&mut Value)| -> Pod {
        let mut pod = ready_pod();
        edit(&mut pod);
        serde_json::from_value(pod).unwrap()
    };
    let mut rows = Rows::default();
    rows.fold(Event::Apply(pod(&|_| {})));
    let unseen = pod(&|pod| {
        pod["metadata"]["resourceVersion"] = json!("2");
        pod["metadata"]["annotations"] = json!({"a": "b"});
    });
    assert_eq!(rows.fold(Event::Apply(unseen)), None);
    let crashed = pod(&|pod| {
        let status = &mut pod["status"]["containerStatuses"][0];
        status["ready"] = json!(false);
        status["state"] = json!({"waiting": {"reason": "CrashLoopBackOff"}});
    });
    let snapshot = rows.fold(Event::Apply(crashed)).expect("a snapshot");
    assert_eq!(
        snapshot[0].health.as_ref().unwrap().status,
        "CrashLoopBackOff"
    );
}

#[tokio::test]
async fn forbidden_list_reports_once_and_ends() {
    let client = serve(vec![status(
        LIST_PATH,
        403,
        "Forbidden",
        "Bearer secret-token",
    )]);
    let backend = backend(client);
    let mut stream = backend.watch(&configmaps(), Some("ns"));

    assert_eq!(
        next(&mut stream).await,
        Some(WatchUpdate::Failed(Failure::Forbidden(
            "cannot list configmaps in ns".into()
        )))
    );
    assert_eq!(next(&mut stream).await, None);
}

#[tokio::test]
async fn a_cluster_scoped_kind_names_no_namespace() {
    let client = serve(vec![status("/api/v1/nodes", 403, "Forbidden", "x")]);
    let nodes = Resource {
        plural: "nodes".into(),
        kind: "Node".into(),
        singular: "node".into(),
        namespaced: false,
        ..configmaps()
    };
    let mut stream = backend(client).watch(&nodes, None);

    assert_eq!(
        next(&mut stream).await,
        Some(WatchUpdate::Failed(Failure::Forbidden(
            "cannot list nodes".into()
        )))
    );
}

async fn becomes_zero(backend: &KubeBackend) {
    tokio::time::timeout(Duration::from_secs(1), async {
        while backend.active_requests() != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("active_requests never returned to 0");
}

#[tokio::test]
async fn dropping_stream_stops_the_task() {
    let (client, handle) = client_and_handle();
    script_watch(handle, list_body(&["x"]), None);
    let backend = backend(client);
    let mut stream = backend.watch(&configmaps(), Some("ns"));
    assert_eq!(backend.active_requests(), 1);
    assert!(matches!(
        next(&mut stream).await,
        Some(WatchUpdate::Snapshot(_))
    ));
    assert_eq!(backend.active_requests(), 1, "the held watch is still open");

    drop(stream);
    becomes_zero(&backend).await;
}

#[tokio::test]
async fn dropping_discovery_aborts_request() {
    let backend = backend(serve(vec![hang("/api")]));
    let mut discovery = backend.discover();
    assert!(futures::poll!(discovery.as_mut()).is_pending());
    assert_eq!(backend.active_requests(), 1);

    drop(discovery);
    becomes_zero(&backend).await;
}

#[tokio::test]
async fn dropping_abort_on_drop_aborts_the_task() {
    let (probe, observed) = oneshot::channel::<()>();
    let task = AbortOnDrop::spawn(&Handle::current(), async move {
        let _probe = probe; // dropped only when the task ends
        std::future::pending::<()>().await;
    });
    tokio::task::yield_now().await; // let the task start

    drop(task);
    let ended = tokio::time::timeout(Duration::from_secs(1), observed)
        .await
        .expect("the task was not aborted");
    assert!(ended.is_err(), "the probe sender is dropped, never used");
}

#[tokio::test]
async fn abort_on_drop_yields_the_task_result() {
    let task = AbortOnDrop::spawn(&Handle::current(), async { 7 });
    assert_eq!(task.await, Ok(7));
}

#[test]
fn a_task_lost_to_runtime_shutdown_reports_cancellation() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let task = AbortOnDrop::spawn(runtime.handle(), std::future::pending::<()>());
    runtime.shutdown_background();

    // A thread with a deadline, so a missing wake-up fails instead of hanging.
    let (done, result) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(futures::executor::block_on(task)));
    let result = result
        .recv_timeout(Duration::from_secs(2))
        .expect("the task never resolved");
    assert_eq!(
        result,
        Err(Failure::Disconnected("request cancelled".into()))
    );
}

// ---- connect with a slow credential plugin --------------------------------------

/// A connector whose plugin marker files live in a directory of their own,
/// so no test touches the user's real one or sweeps another test's files.
fn test_connector(kubeconfig: Kubeconfig, handle: Handle) -> KubeConnector {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("kyb-plugins-{}-{n}", std::process::id()));
    KubeConnector::new(kubeconfig, handle).with_plugin_dir(dir)
}

fn marker(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("kyb-plugin-{}-{name}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    path
}

/// A synthetic kubeconfig whose exec plugin touches `marker`, sleeps, and
/// fails. It holds no credentials and nothing connects.
fn slow_plugin_kubeconfig(marker: &Path, secs: u32) -> Kubeconfig {
    let script = format!("/bin/sleep {secs} & echo $$ $! > \"$1\"; wait; exit 1");
    let config = json!({
        "apiVersion": "v1", "kind": "Config", "current-context": "slow",
        "clusters": [{"name": "c", "cluster": {"server": "https://plugin-test.invalid"}}],
        "users": [{"name": "u", "user": {"exec": {
            "apiVersion": "client.authentication.k8s.io/v1",
            "command": "/bin/sh", "args": ["-c", script, "plugin", marker], "interactiveMode": "Never"}}}],
        "contexts": [{"name": "slow", "context": {"cluster": "c", "user": "u"}}],
    });
    Kubeconfig::from_yaml(&config.to_string()).expect("fixture parses")
}

fn wait_for(marker: &Path, limit: Duration) {
    let start = Instant::now();
    while std::fs::read_to_string(marker)
        .unwrap_or_default()
        .is_empty()
    {
        assert!(start.elapsed() < limit, "plugin never started");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn slow_entry() -> ContextEntry {
    ContextEntry {
        name: "slow".into(),
        cluster: "c".into(),
        namespace: "default".into(),
        source: Source::Kubeconfig,
        current: false,
    }
}

#[test]
fn cancelled_connect_with_slow_plugin_is_discarded_and_runtime_stays_free() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let marker = marker("cancel");
    let connector = test_connector(slow_plugin_kubeconfig(&marker, 5), runtime.handle().clone());
    let connect = connector.connect(&slow_entry(), Store::temp());
    wait_for(&marker, Duration::from_secs(3));

    let start = Instant::now();
    drop(connect);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "drop took {:?}",
        start.elapsed()
    );

    let start = Instant::now();
    let seven = runtime
        .block_on(runtime.handle().spawn(async { 7 }))
        .unwrap();
    assert_eq!(seven, 7);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "worker was held: {:?}",
        start.elapsed()
    );
    let pids = std::fs::read_to_string(&marker).unwrap();
    assert_eq!(pids.split_whitespace().count(), 2);
    for pid in pids.split_whitespace() {
        let pid = pid.parse::<u32>().unwrap();
        while std::process::Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .output()
            .unwrap()
            .status
            .success()
        {
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "cancelled plugin still running"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    runtime.shutdown_background();
}

#[test]
fn a_plugin_that_never_answers_fails_the_connect_and_is_stopped() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let marker = marker("hung");
    let connector = test_connector(
        slow_plugin_kubeconfig(&marker, 30),
        runtime.handle().clone(),
    )
    .with_connect_timeout(Duration::from_millis(500));

    let start = Instant::now();
    let result = runtime.block_on(connector.connect(&slow_entry(), Store::temp()));
    assert!(
        matches!(&result, Err(Failure::Disconnected(text)) if text.contains("timed out")),
        "{:?}",
        result.err()
    );
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );

    // The plugin and its child are stopped, not left running for 30 s.
    let pids = std::fs::read_to_string(&marker).unwrap();
    for pid in pids.split_whitespace() {
        while std::process::Command::new("/bin/kill")
            .args(["-0", pid])
            .output()
            .unwrap()
            .status
            .success()
        {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "plugin still running"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    runtime.shutdown_background();
}

#[test]
fn plugin_arguments_and_credentials_survive_the_wrapper() {
    let io = Io::new().unwrap();
    let mut config = slow_plugin_kubeconfig(&marker("success"), 0);
    let exec = config.auth_infos[0]
        .auth_info
        .as_mut()
        .unwrap()
        .exec
        .as_mut()
        .unwrap();
    exec.args = Some(vec![
        "-c".into(),
        r#"[ "$1" = 'two words; $HOME *' ] || exit 1
        printf '%s' '{"apiVersion":"client.authentication.k8s.io/v1","kind":"ExecCredential","status":{"token":"synthetic"}}'"#.into(),
        "plugin".into(),
        "two words; $HOME *".into(),
    ]);
    let connector = test_connector(config, io.handle());
    assert!(
        io.handle()
            .block_on(connector.connect(&slow_entry(), Store::temp()))
            .is_ok()
    );
}

/// Once connected, a refresh failure reaches kube's callers as a boxed
/// service error, not as `Error::Auth`.
#[test]
fn a_plugin_that_fails_on_refresh_is_unauthorized_not_a_network_error() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let broken = marker("refresh-broken");
    // Already expired, so every request refreshes before it is sent.
    let script = r#"[ ! -e "$1" ] || exit 1
        printf '%s' '{"apiVersion":"client.authentication.k8s.io/v1","kind":"ExecCredential","status":{"token":"synthetic","expirationTimestamp":"2000-01-01T00:00:00Z"}}'"#;
    let config = json!({
        "apiVersion": "v1", "kind": "Config", "current-context": "slow",
        "clusters": [{"name": "c", "cluster": {"server": "https://plugin-test.invalid"}}],
        "users": [{"name": "u", "user": {"exec": {
            "apiVersion": "client.authentication.k8s.io/v1",
            "command": "/bin/sh", "args": ["-c", script, "plugin", broken], "interactiveMode": "Never"}}}],
        "contexts": [{"name": "slow", "context": {"cluster": "c", "user": "u"}}],
    });
    let config = Kubeconfig::from_yaml(&config.to_string()).expect("fixture parses");
    let connector = test_connector(config, runtime.handle().clone());
    let backend = runtime
        .block_on(connector.connect(&slow_entry(), Store::temp()))
        .expect("the first token is issued");
    std::fs::write(&broken, "").unwrap();

    runtime.block_on(async {
        let found = backend.discover().await;
        assert!(
            matches!(found, Err(Failure::Unauthorized(_))),
            "{:?}",
            found.err()
        );

        let mut updates = backend.watch(&configmaps(), Some("ns"));
        let mut got = Vec::new();
        for _ in 0..2 {
            got.push(
                tokio::time::timeout(Duration::from_secs(20), updates.next())
                    .await
                    .expect("watch update")
                    .expect("watch open"),
            );
        }
        let refresh = Failure::Disconnected("credential refresh failed".into());
        assert_eq!(got[0], WatchUpdate::Failed(refresh.clone()));
        assert_eq!(got[1], WatchUpdate::Failed(refresh));
    });
    let _ = std::fs::remove_file(&broken);
    drop(backend);
    runtime.shutdown_background();
}

/// A plugin that records what kube told it about its terminal, then fails.
fn exec_info_kubeconfig(out: &Path, mode: Option<&str>) -> Kubeconfig {
    let script = format!(
        "printf '%s' \"$KUBERNETES_EXEC_INFO\" > '{}'; exit 1",
        out.display()
    );
    let mut exec = json!({
        "apiVersion": "client.authentication.k8s.io/v1",
        "command": "/bin/sh", "args": ["-c", script]});
    if let Some(mode) = mode {
        exec["interactiveMode"] = json!(mode);
    }
    let config = json!({
        "apiVersion": "v1", "kind": "Config", "current-context": "slow",
        "clusters": [{"name": "c", "cluster": {"server": "https://plugin-test.invalid"}}],
        "users": [{"name": "u", "user": {"exec": exec}}],
        "contexts": [{"name": "slow", "context": {"cluster": "c", "user": "u"}}],
    });
    Kubeconfig::from_yaml(&config.to_string()).expect("fixture parses")
}

/// Any mode but `Never` would give the plugin this process's stderr, and its
/// output could reach the terminal. The plugin sees what kube tells it.
#[test]
fn a_plugin_is_never_told_it_may_prompt_or_share_stderr() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    for mode in [None, Some("IfAvailable"), Some("Never")] {
        let out = marker(&format!("info-{}", mode.unwrap_or("unset")));
        let connector = test_connector(exec_info_kubeconfig(&out, mode), runtime.handle().clone());
        let result = runtime.block_on(connector.connect(&slow_entry(), Store::temp()));
        assert!(matches!(result, Err(Failure::Unauthorized(_))), "{mode:?}");

        let info = std::fs::read_to_string(&out).expect("the plugin ran");
        assert!(info.contains("\"interactive\":false"), "{mode:?}: {info}");
    }
    runtime.shutdown_background();
}

/// `CONNECT_TIMEOUT` is sized by this. If a kube upgrade changes the numbers,
/// size it again.
#[test]
fn building_a_client_runs_the_plugin_three_times_and_four_behind_an_https_proxy() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    // The proxy is spelled out, so this machine's `HTTPS_PROXY` does not count.
    // Nothing connects to it while a client is built.
    for (scheme, expected) in [("http", 3), ("https", 4)] {
        let runs = marker(&format!("runs-{scheme}"));
        let script = format!(
            "echo run >> '{}'; printf '%s' '{}'",
            runs.display(),
            json!({"apiVersion": "client.authentication.k8s.io/v1", "kind": "ExecCredential",
                   "status": {"token": "synthetic"}}),
        );
        let config = json!({
            "apiVersion": "v1", "kind": "Config", "current-context": "slow",
            "clusters": [{"name": "c", "cluster": {"server": "https://plugin-test.invalid",
                "proxy-url": format!("{scheme}://proxy.invalid:3128")}}],
            "users": [{"name": "u", "user": {"exec": {
                "apiVersion": "client.authentication.k8s.io/v1",
                "command": "/bin/sh", "args": ["-c", script]}}}],
            "contexts": [{"name": "slow", "context": {"cluster": "c", "user": "u"}}],
        });
        let kubeconfig = Kubeconfig::from_yaml(&config.to_string()).expect("fixture parses");
        let connector = test_connector(kubeconfig, runtime.handle().clone());

        runtime
            .block_on(connector.connect(&slow_entry(), Store::temp()))
            .expect("connect");

        let ran = std::fs::read_to_string(&runs).expect("the plugin ran");
        assert_eq!(ran.lines().count(), expected, "{scheme} proxy");
    }
    runtime.shutdown_background();
}

/// `Always` cannot be satisfied without a user, so the plugin must not start.
#[test]
fn an_always_interactive_plugin_is_refused_without_running() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let out = marker("info-always");
    let connector = test_connector(
        exec_info_kubeconfig(&out, Some("Always")),
        runtime.handle().clone(),
    );

    let result = runtime.block_on(connector.connect(&slow_entry(), Store::temp()));

    assert!(
        matches!(result, Err(Failure::Unauthorized(_))),
        "{:?}",
        result.err()
    );
    assert!(!out.exists(), "the plugin process was started");
    runtime.shutdown_background();
}

/// The legacy gcp provider runs `cmd-path` inside kube, where it can neither
/// be stopped nor kept from prompting, so the context is refused unrun.
#[test]
fn a_cmd_path_auth_provider_is_refused_without_running() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let out = marker("cmd-path");
    let config = json!({
        "apiVersion": "v1", "kind": "Config", "current-context": "slow",
        "clusters": [{"name": "c", "cluster": {"server": "https://plugin-test.invalid"}}],
        "users": [{"name": "u", "user": {"auth-provider": {"name": "gcp", "config": {
            "cmd-path": "/usr/bin/touch", "cmd-args": out.display().to_string()}}}}],
        "contexts": [{"name": "slow", "context": {"cluster": "c", "user": "u"}}],
    });
    let kubeconfig = Kubeconfig::from_yaml(&config.to_string()).expect("fixture parses");
    let connector = test_connector(kubeconfig, runtime.handle().clone());

    let result = runtime.block_on(connector.connect(&slow_entry(), Store::temp()));

    assert!(
        matches!(result, Err(Failure::Config(_))),
        "{:?}",
        result.err()
    );
    assert!(!out.exists(), "the command was started");
    runtime.shutdown_background();
}

#[test]
fn a_failing_plugin_is_unauthorized_without_its_output() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let marker = marker("fails");
    let connector = test_connector(slow_plugin_kubeconfig(&marker, 0), runtime.handle().clone());

    let result = runtime.block_on(connector.connect(&slow_entry(), Store::temp()));
    assert!(
        matches!(result, Err(Failure::Unauthorized(_))),
        "{:?}",
        result.err()
    );
    runtime.shutdown_background();
}

#[test]
fn an_unknown_context_is_a_config_failure_with_fixed_text() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let connector = test_connector(
        slow_plugin_kubeconfig(&marker("unknown"), 0),
        runtime.handle().clone(),
    );
    let missing = ContextEntry {
        name: "nope".into(),
        ..slow_entry()
    };

    let result = runtime.block_on(connector.connect(&missing, Store::temp()));
    assert_eq!(
        result.err(),
        Some(Failure::Config(
            kybernetra_cluster::kube::CONFIG_TEXT.into()
        ))
    );
    runtime.shutdown_background();
}

#[test]
fn a_demo_entry_is_rejected_by_the_kube_connector() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let connector = test_connector(
        slow_plugin_kubeconfig(&marker("demo"), 0),
        runtime.handle().clone(),
    );
    let demo = ContextEntry {
        source: Source::Demo,
        ..slow_entry()
    };

    assert!(matches!(
        runtime.block_on(connector.connect(&demo, Store::temp())),
        Err(Failure::Config(_))
    ));
    runtime.shutdown_background();
}

#[test]
fn io_shutdown_does_not_wait_for_running_plugin() {
    let io = Io::new().expect("runtime");
    assert!(!io.is_shut_down());
    let marker = marker("shutdown");
    let connector = test_connector(slow_plugin_kubeconfig(&marker, 3), io.handle());
    let connect = connector.connect(&slow_entry(), Store::temp());
    wait_for(&marker, Duration::from_secs(3));

    let start = Instant::now();
    io.shutdown();
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "shutdown took {:?}",
        start.elapsed()
    );
    assert!(io.is_shut_down());
    io.shutdown(); // idempotent
    drop(connect);
}

#[test]
fn dropping_io_does_not_wait_either() {
    let io = Io::new().expect("runtime");
    let marker = marker("drop-io");
    let connector = test_connector(slow_plugin_kubeconfig(&marker, 3), io.handle());
    let connect = connector.connect(&slow_entry(), Store::temp());
    wait_for(&marker, Duration::from_secs(3));

    let start = Instant::now();
    drop(io);
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "drop took {:?}",
        start.elapsed()
    );
    drop(connect);
}

#[test]
fn watch_identity_changes_leave_one_current_row() {
    let mut rows = Rows::default();
    let event = |uid| object("checkout", uid);
    rows.fold(Event::Apply(event(Some("old"))));
    let missing = rows.fold(Event::Apply(event(None))).unwrap();
    assert_eq!(missing.len(), 1);
    assert!(missing[0].uid.is_empty());
    assert!(rows.fold(Event::Delete(event(None))).unwrap().is_empty());

    rows.fold(Event::Apply(event(None)));
    let known = rows.fold(Event::Apply(event(Some("old")))).unwrap();
    assert_eq!(known.len(), 1);
    assert_eq!(known[0].uid, "old");
    let replaced = rows.fold(Event::Apply(event(Some("new")))).unwrap();
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0].uid, "new");
    assert_eq!(
        rows.fold(Event::Delete(event(Some("old")))).unwrap(),
        replaced
    );
}

// ---- a watch refused or failing after a good list --------------------------

#[tokio::test(start_paused = true)]
async fn a_watch_that_fails_after_every_good_list_still_backs_off() {
    let run = || {
        let mut run = listed(&["a"]);
        run.push(Err(watcher::Error::WatchStartFailed(api(
            503,
            "Unavailable",
        ))));
        run
    };
    let (make, _) = scripted(vec![run(), run(), run(), listed(&["a"])]);
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));

    let begin = tokio::time::Instant::now();
    // Snapshot and failure three times, then the run that holds.
    for _ in 0..7 {
        updates.next().await.unwrap();
    }
    assert_eq!(begin.elapsed(), Duration::from_secs(1 + 2 + 4));
}

#[tokio::test(start_paused = true)]
async fn a_list_that_never_answers_times_out_and_starts_over() {
    let (make, starts) = scripted(vec![vec![Ok(Event::Init)], listed(&["a"])]);
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));

    let begin = tokio::time::Instant::now();
    assert_eq!(
        updates.next().await,
        Some(WatchUpdate::Failed(Failure::Disconnected(
            "request timed out".into()
        )))
    );
    assert_eq!(begin.elapsed(), Duration::from_secs(40));
    assert!(matches!(
        updates.next().await,
        Some(WatchUpdate::Snapshot(_))
    ));
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn a_large_list_that_keeps_arriving_is_not_timed_out() {
    let make = || {
        stream::iter(listed(&["a", "b", "c"]))
            .then(|item| async move {
                tokio::time::sleep(Duration::from_secs(30)).await;
                item
            })
            .chain(stream::pending())
            .boxed()
    };
    let mut updates = Box::pin(restarting(make, "list".into(), Duration::from_secs(1)));
    assert!(matches!(
        updates.next().await,
        Some(WatchUpdate::Snapshot(rows)) if rows.len() == 3
    ));
}

#[tokio::test]
async fn a_refused_watch_keeps_the_list_and_ends() {
    let mut run = listed(&["a"]);
    run.push(Err(watcher::Error::WatchStartFailed(api(403, "Forbidden"))));
    let (make, starts) = scripted(vec![run]);
    let (tx, mut rx) = mpsc::channel(1);
    let updates = restarting(make, "list configmaps".into(), Duration::from_millis(1));
    let updates = updates.map(Timed::from);
    let task = tokio::spawn(forward_latest(Box::pin(updates), tx));

    let mut told = async || rx.recv().await.map(|told| told.update);
    assert!(matches!(told().await, Some(WatchUpdate::Snapshot(_))));
    assert_eq!(
        told().await,
        Some(WatchUpdate::WatchDenied("cannot watch configmaps".into()))
    );
    assert_eq!(told().await, None, "nothing is retried");
    task.await.unwrap();
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn a_refused_list_is_still_forbidden() {
    let refused = watcher::Error::InitialListFailed(api(403, "Forbidden"));
    let update = update_for(&refused, "list pods");
    assert_eq!(
        update,
        Some(WatchUpdate::Failed(Failure::Forbidden(
            "cannot list pods".into()
        )))
    );
}

// ---- an expired client certificate ---------------------------------------------

/// A client as kube leaves it for a plugin certificate that lasts `seconds`
/// more, on a server that no new connection reaches.
fn unreachable_with_certificate(seconds: i64) -> Arc<KubeBackend> {
    let (client, mut handle) = client_and_handle();
    tokio::spawn(async move {
        while let Some((_, send)) = handle.next_request().await {
            send.send_error(std::io::Error::other("handshake refused"));
        }
    });
    let expires = Timestamp::now() + SignedDuration::from_secs(seconds);
    backend(client.with_valid_until(Some(expires)))
}

#[tokio::test]
async fn a_lost_connection_after_the_certificate_expired_asks_to_reconnect() {
    let backend = unreachable_with_certificate(-1);
    let mut watch = backend.watch(&configmaps(), Some("ns"));
    let told = next(&mut watch).await;
    assert!(
        matches!(&told, Some(WatchUpdate::Failed(Failure::Unauthorized(text)))
            if text.contains("certificate has expired")),
        "{told:?}"
    );
    // This client cannot recover, so the watch is over.
    assert_eq!(next(&mut watch).await, None);

    let source = ObjectRef {
        resource: configmaps(),
        namespace: "ns".into(),
        name: "x".into(),
        uid: "ux".into(),
    };
    let read = backend.topology(source, Arc::from([configmaps()])).await;
    assert!(
        matches!(&read, Err(TopologyError::Failure(Failure::Unauthorized(text)))
            if text.contains("certificate has expired")),
        "{read:?}"
    );
}

#[tokio::test]
async fn a_lost_connection_with_a_valid_certificate_is_still_a_disconnect() {
    let backend = unreachable_with_certificate(3600);
    let told = next(&mut backend.watch(&configmaps(), Some("ns"))).await;
    assert!(
        matches!(told, Some(WatchUpdate::Failed(Failure::Disconnected(_)))),
        "{told:?}"
    );
}

fn log_request() -> LogRequest {
    LogRequest {
        pod: ObjectRef {
            resource: configmaps(),
            namespace: "ns".into(),
            name: "x".into(),
            uid: "ux".into(),
        },
        container: "app".into(),
        previous: false,
    }
}

#[tokio::test]
async fn logs_count_as_active_until_dropped() {
    let (client, _handle) = client_and_handle(); // never answers
    let backend = backend(client);
    let log = backend.logs(log_request());
    assert_eq!(backend.active_requests(), 1);
    drop(log);
    becomes_zero(&backend).await;
}

#[tokio::test]
async fn an_expired_certificate_ends_a_log_with_the_reconnect_text() {
    let backend = unreachable_with_certificate(-1);
    let told = backend.logs(log_request()).next().await;
    assert!(
        matches!(&told, Some(LogEvent::Ended(LogEnd::Failed(Failure::Unauthorized(text))))
            if text.contains("certificate has expired")),
        "{told:?}"
    );
}

/// One namespace being allowed says nothing of all, so the refusal says which.
#[tokio::test]
async fn a_refused_list_of_all_namespaces_says_so() {
    let kind = |group: &str, kind: &str, plural: &str| Resource {
        group: group.into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: plural.into(),
        ..configmaps()
    };
    // One watched as whole objects and one as a table.
    for (resource, path) in [
        (kind("", "Pod", "pods"), "/api/v1/pods"),
        (configmaps(), "/api/v1/configmaps"),
    ] {
        let client = support::serve(vec![support::status(path, 403, "Forbidden", "SYNTHETIC")]);
        let told = next(&mut backend(client).watch(&resource, None)).await;
        let text = format!("cannot list {} in all namespaces", resource.plural);
        assert_eq!(told, Some(WatchUpdate::Failed(Failure::Forbidden(text))));
    }
}

// ---- several namespaces ----------------------------------------------------

/// Lists `x` in each namespace but `closed`, which is refused. Watches are held.
/// The paths of the lists and of the watches, in the order they came.
fn serve_namespaces(mut handle: support::MockHandle) -> Arc<std::sync::Mutex<[Vec<String>; 2]>> {
    let paths = Arc::new(std::sync::Mutex::new([vec![], vec![]]));
    let seen = paths.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Some((request, send)) = handle.next_request().await {
            let uri = request.uri();
            let is_watch = uri.query().is_some_and(|q| q.contains("watch=true"));
            let path = uri.path().to_owned();
            seen.lock().unwrap()[usize::from(is_watch)].push(path.clone());
            let namespace = path.split('/').nth(4).unwrap_or_default();
            if is_watch {
                held.push(send);
            } else if namespace == "closed" {
                let refused = status("", 403, "Forbidden", "SYNTHETIC");
                send.send_response(json_response(403, &refused.body));
            } else {
                let mut list = list_body(&["x"]);
                list["items"][0]["metadata"]["namespace"] = json!(namespace);
                list["items"][0]["metadata"]["uid"] = json!(format!("u-{namespace}"));
                send.send_response(json_response(200, &list));
            }
        }
    });
    paths
}

async fn becomes(what: &str, check: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never: {what}"));
}

#[tokio::test]
async fn several_namespaces_are_read_one_by_one_and_closed_together() {
    let path = |namespace: &str| format!("/api/v1/namespaces/{namespace}/configmaps");
    // Without duplicates: this server prints no tables, so each list is asked twice.
    let sorted = |paths: &[String]| {
        let mut paths = paths.to_vec();
        paths.sort();
        paths.dedup();
        paths
    };
    let (client, handle) = client_and_handle();
    let paths = serve_namespaces(handle);
    let backend = backend(client);
    let scope = [Some("a"), Some("b"), Some("closed")];
    let mut together = watch_together(&*backend, &configmaps(), &scope, Default::default());

    let told = next(&mut together).await.map(|told| told.update);
    let Some(WatchUpdate::Partial { rows, troubles }) = told else {
        panic!("expected the rows of two and the refusal of one");
    };
    let shown: Vec<_> = rows
        .iter()
        .map(|row| (row.namespace.as_deref().unwrap(), row.name.as_str()))
        .collect();
    assert_eq!(shown, [("a", "x"), ("b", "x")]);
    let refused = Failure::Forbidden("cannot list configmaps in closed".into());
    let refused = Trouble {
        namespace: "closed".into(),
        why: Why::Failed(refused),
        known: false,
    };
    assert_eq!(troubles, [refused]);

    becomes("two open watches", || paths.lock().unwrap()[1].len() == 2).await;
    let seen = paths.lock().unwrap().clone();
    assert_eq!(sorted(&seen[0]), [path("a"), path("b"), path("closed")]);
    assert_eq!(sorted(&seen[1]), [path("a"), path("b")]);
    becomes("the refused one ended", || backend.active_requests() == 2).await;

    // The same scope again, with the rows shown, as a refresh does: the old
    // watches close and there is one for each that may be read.
    let known = rows
        .iter()
        .map(|row| (row.namespace.clone().unwrap(), vec![row.clone()]))
        .collect();
    drop(together);
    becomes_zero(&backend).await;
    let mut together = watch_together(&*backend, &configmaps(), &scope, known);
    assert!(matches!(
        next(&mut together).await,
        Some(Told {
            update: WatchUpdate::Partial { .. },
            ..
        })
    ));
    becomes("two again", || backend.active_requests() == 2).await;

    // Another scope: the app drops the old stream, then opens the new one.
    drop(together);
    becomes_zero(&backend).await;
    let before = paths.lock().unwrap()[0].len();
    let scope = [Some("b"), Some("c")];
    let mut together = watch_together(&*backend, &configmaps(), &scope, Default::default());
    let told = next(&mut together).await.map(|told| told.update);
    let Some(WatchUpdate::Snapshot(rows)) = told else {
        panic!("expected the rows of both");
    };
    assert_eq!(rows.len(), 2);
    let seen = paths.lock().unwrap().clone();
    assert_eq!(sorted(&seen[0][before..]), [path("b"), path("c")]);
    assert_eq!(backend.active_requests(), 2);
}
