//! A watch that is asked for, or answers, very often.

mod support;

use std::time::Duration;

use futures::{StreamExt, stream};
use kube::api::DynamicObject;
use kube::core::Status;
use kube::runtime::watcher::{Error, Event};
use kybernetra::catalog::Resource;
use kybernetra::session::{Failure, WatchUpdate};
use kybernetra_cluster::Backend;
use kybernetra_cluster::kube::{KubeBackend, RESTART_DELAY, SHOW_EVERY, restarting};
use serde_json::{Value, json};
use support::{client_and_handle, json_response};
use tokio::runtime::Handle;
use tokio::time::Instant;

fn resource(group: &str, kind: &str) -> Resource {
    let lower = kind.to_lowercase();
    Resource {
        group: group.into(),
        version: "v1".into(),
        kind: kind.into(),
        plural: format!("{lower}s"),
        singular: lower,
        short_names: vec![],
        namespaced: kind != "Node",
    }
}

/// Every kind that is watched in a way of its own, and one whose server cannot
/// print it.
#[tokio::test(start_paused = true)]
async fn a_watch_that_ends_at_once_is_opened_once_a_second() {
    for kind in [
        resource("", "Pod"),
        resource("", "Node"),
        resource("apps", "Deployment"),
        resource("apps", "ReplicaSet"),
        resource("a.example", "Widget"),
    ] {
        let (client, mut handle) = client_and_handle();
        let (opened, mut times) = tokio::sync::mpsc::channel(1);
        tokio::spawn(async move {
            while let Some((request, send)) = handle.next_request().await {
                let query = request.uri().query().unwrap_or_default();
                if query.contains("watch=true") {
                    if opened.send(Instant::now()).await.is_err() {
                        return;
                    }
                    send.send_response(json_response(200, &json!(null)).map(|_| Vec::new().into()));
                    continue;
                }
                let list: Value = json!({"kind": "List", "apiVersion": "v1",
                    "metadata": {"resourceVersion": "5"}, "items": []});
                send.send_response(json_response(200, &list));
            }
        });
        let mut stream = KubeBackend::new(client, Handle::current()).watch(&kind, Some("ns"));
        let first = stream.next().await;
        assert_eq!(first, Some(WatchUpdate::Snapshot(vec![])), "{}", kind.kind);
        let mut previous = None;
        for _ in 0..=10 {
            let Ok(Some(at)) = tokio::time::timeout(Duration::from_secs(2), times.recv()).await
            else {
                panic!("{}: watch did not open", kind.kind);
            };
            if let Some(last) = previous {
                let gap = at.duration_since(last);
                assert!(
                    (Duration::from_secs(1)..=Duration::from_millis(1001)).contains(&gap),
                    "{}: {gap:?}",
                    kind.kind
                );
            }
            previous = Some(at);
        }
    }
}

type Item = Result<Event<DynamicObject>, Error>;

fn object(name: &str) -> DynamicObject {
    let metadata = json!({"name": name, "namespace": "ns", "uid": name});
    serde_json::from_value(json!({"apiVersion": "v1", "kind": "Pod", "metadata": metadata}))
        .unwrap()
}

/// The updates of a list of `listed`, then of each event after its delay.
fn updates(events: Vec<(Duration, Item)>) -> impl stream::Stream<Item = WatchUpdate> + Unpin {
    let events = std::sync::Mutex::new(Some(events));
    let make = move || {
        let list = [
            Event::Init,
            Event::InitApply(object("listed")),
            Event::InitDone,
        ];
        let events = events.lock().unwrap().take().unwrap_or_default();
        let events = stream::iter(events).then(|(wait, event)| async move {
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
            event
        });
        let list = stream::iter(list.map(Ok));
        list.chain(events).chain(stream::pending()).boxed()
    };
    Box::pin(restarting(make, "list pods".into(), RESTART_DELAY))
}

async fn count(updates: &mut (impl stream::Stream<Item = WatchUpdate> + Unpin)) -> usize {
    match updates.next().await {
        Some(WatchUpdate::Snapshot(rows)) => rows.len(),
        other => panic!("{other:?}"),
    }
}

fn added(name: usize) -> Item {
    Ok(Event::Apply(object(&name.to_string())))
}

/// Each snapshot copies every row, so a busy table of thousands would take all
/// the time there is.
#[tokio::test(start_paused = true)]
async fn changes_that_come_together_are_shown_together() {
    let burst = (0..500).map(|n| (Duration::ZERO, added(n))).collect();
    let mut updates = updates(burst);
    let began = Instant::now();
    assert_eq!(count(&mut updates).await, 1);
    assert_eq!(began.elapsed(), Duration::ZERO, "a list is shown at once");
    assert_eq!(count(&mut updates).await, 501);
    assert!(began.elapsed() <= SHOW_EVERY * 2);
}

#[tokio::test(start_paused = true)]
async fn a_change_after_a_quiet_while_is_shown_at_once() {
    let wait = SHOW_EVERY * 5;
    let mut updates = updates(vec![(wait, added(0)), (wait, added(1))]);
    count(&mut updates).await;
    for rows in [2, 3] {
        let began = Instant::now();
        assert_eq!(count(&mut updates).await, rows);
        assert!(began.elapsed() <= wait + Duration::from_millis(1));
    }
}

/// Without a pause between them, changes must still be shown as they come.
#[tokio::test(start_paused = true)]
async fn a_steady_stream_of_changes_does_not_hold_the_table_back() {
    let wait = SHOW_EVERY / 20;
    let mut updates = updates((0..200).map(|n| (wait, added(n))).collect());
    count(&mut updates).await;
    let (began, mut shown, mut rows) = (Instant::now(), 0, 1);
    while rows < 201 {
        let last = Instant::now();
        rows = count(&mut updates).await;
        assert!(
            last.elapsed() <= SHOW_EVERY + wait * 2,
            "{:?}",
            last.elapsed()
        );
        shown += 1;
    }
    let most = began.elapsed().as_millis() / SHOW_EVERY.as_millis() + 1;
    assert!((5..=most).contains(&shown), "{shown} of at most {most}");
}

/// What a watch told before it failed is the last that is known.
#[tokio::test(start_paused = true)]
async fn a_failure_does_not_swallow_the_change_before_it() {
    let refused = |code: u16| {
        let status = Status::failure("", "InternalError").with_code(code);
        Err(Error::WatchError(status.boxed()))
    };
    let mut lost = updates(vec![
        (Duration::ZERO, added(0)),
        (Duration::ZERO, refused(500)),
    ]);
    count(&mut lost).await;
    assert_eq!(count(&mut lost).await, 2);
    let failure = Failure::Disconnected("HTTP 500 InternalError".into());
    assert_eq!(lost.next().await, Some(WatchUpdate::Failed(failure)));

    // A 410 says nothing itself, and the list after it is shown.
    let mut gone = updates(vec![
        (Duration::ZERO, added(0)),
        (Duration::ZERO, refused(410)),
    ]);
    count(&mut gone).await;
    assert_eq!(count(&mut gone).await, 2);
    assert_eq!(count(&mut gone).await, 1);
}

#[tokio::test(start_paused = true)]
async fn a_watcher_that_stops_does_not_swallow_the_change_before_it() {
    let make = || {
        let run = [Event::Init, Event::InitDone, Event::Apply(object("a"))];
        stream::iter(run.map(Ok)).boxed()
    };
    let mut updates = Box::pin(restarting(make, "list pods".into(), RESTART_DELAY));
    for rows in [0, 1, 0, 1] {
        assert_eq!(count(&mut updates).await, rows);
    }
}
