//! A shell over a real WebSocket, against a server on the loopback interface
//! that plays the API server and what runs in the container.

#[path = "support/loopback.rs"]
mod loopback;
mod support;

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use futures::stream::BoxStream;
use futures::{SinkExt as _, StreamExt as _};
use kybernetra::cluster::{Access, ClusterId, EndpointId, Identity, Restriction};
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput};
use kybernetra::session::Failure;
use kybernetra_cluster::Backend as _;
use kybernetra_cluster::policy::ended as end_text;
use kybernetra_cluster::settings::{DAMAGED_TEXT, Store};
use loopback::*;
use serde_json::{Value, json};
use tokio::sync::Notify;

#[tokio::test]
async fn keys_sizes_and_output_pass_through() {
    let server = serve(vec![running("u1")], Answer::Echo).await;
    let (mut keys, mut events) = open(&server);
    assert_eq!(next(&mut events).await, Some(ExecEvent::Opened));
    assert_eq!(server.backend.active_requests(), 1);
    let size = ExecInput::Resize {
        columns: 120,
        rows: 40,
    };
    keys.send(size).await.unwrap();
    until(|| !server.seen.lock().unwrap().frames.is_empty()).await;
    for text in ["\u{1b}", "สวัสดี", "\r"] {
        keys.send(ExecInput::Bytes(text.into())).await.unwrap();
    }
    let mut back = Vec::new();
    while back.len() < "\u{1b}สวัสดี\r".len() {
        match next(&mut events).await {
            Some(ExecEvent::Output(bytes)) => back.extend(bytes),
            event => panic!("{event:?}"),
        }
    }
    assert_eq!(back, "\u{1b}สวัสดี\r".as_bytes());
    let seen = server.seen.lock().unwrap();
    let (channel, size) = seen.frames[0].split_first().unwrap();
    let size: Value = serde_json::from_slice(size).unwrap();
    assert_eq!((*channel, size), (4, json!({"Width": 120, "Height": 40})));
    assert_eq!(seen.execs.len(), 1);
    let path = &seen.execs[0];
    assert!(path.starts_with("/api/v1/namespaces/ns/pods/one/exec?"));
    for part in ["container=app", "stdin=true", "stdout=true", "tty=true"] {
        assert!(path.contains(part), "{path}");
    }
    assert!(path.contains("command=sh&command=-c") && !path.contains("stderr=true"));
}

#[tokio::test]
async fn the_shells_exit_code_is_told() {
    for code in [0, 1, 127, 130, 137] {
        let server = serve(vec![running("u1")], Answer::Echo).await;
        let (mut keys, mut events) = open(&server);
        let line = format!("exit {code}\r");
        keys.send(ExecInput::Bytes(line.into())).await.unwrap();
        let (opened, _, end) = all(&mut events).await;
        assert!(opened);
        assert_eq!(end, ExecEnd::Exited(code));
        assert_eq!(server.backend.active_requests(), 0);
    }
}

#[tokio::test]
async fn output_right_before_the_end_is_not_lost() {
    let words = "x".repeat(200_000);
    let frames = vec![frame(1, &words), frame(1, "last words"), ended(0)];
    let server = serve(vec![running("u1")], Answer::Frames(frames, true)).await;
    let (_, text, end) = all(&mut open(&server).1).await;
    assert!(text.len() == 200_010 && text.ends_with("last words"));
    assert_eq!(end, ExecEnd::Exited(0));
}

/// Zero exec requests, whatever is wrong with the Pod.
#[tokio::test]
async fn nothing_is_opened_in_the_wrong_pod() {
    let waiting = json!({"waiting": {"reason": "CrashLoopBackOff"}});
    let over = json!({"terminated": {"exitCode": 0}});
    let missing = {
        let (code, mut body) = running("u1");
        body["status"] = json!({});
        (code, body)
    };
    let denied = Failure::Forbidden("cannot read pods in ns".into());
    for (answer, expected) in [
        (running("u2"), ExecEnd::Replaced),
        (status(404, "NotFound"), ExecEnd::Gone),
        ((200, pod("u1", waiting)), ExecEnd::NotRunning),
        ((200, pod("u1", over)), ExecEnd::NotRunning),
        (missing, ExecEnd::NotRunning),
        (status(403, "Forbidden"), ExecEnd::Failed(denied)),
    ] {
        let server = serve(vec![answer], Answer::Echo).await;
        let (opened, text, end) = all(&mut open(&server).1).await;
        assert_eq!((opened, text, end), (false, String::new(), expected));
        assert!(server.seen.lock().unwrap().execs.is_empty());
        assert_eq!(server.backend.active_requests(), 0);
    }
}

/// The name may come to mean another Pod while the shell opens.
#[tokio::test]
async fn a_pod_replaced_while_opening_gets_no_key_and_shows_nothing() {
    for (after, expected) in [
        (running("u2"), ExecEnd::Replaced),
        (status(404, "NotFound"), ExecEnd::Gone),
    ] {
        let answer = Answer::Frames(vec![frame(1, "from another Pod")], false);
        let server = serve(vec![running("u1"), after], answer).await;
        let (mut keys, mut events) = open(&server);
        keys.send(ExecInput::Bytes(b"rm".into())).await.unwrap();
        let (opened, text, end) = all(&mut events).await;
        assert_eq!((opened, text, end), (false, String::new(), expected));
        until(|| {
            let seen = server.seen.lock().unwrap();
            seen.execs.len() == 1 && seen.open == 0
        })
        .await;
        assert!(server.seen.lock().unwrap().frames.is_empty());
    }
}

#[tokio::test]
async fn a_refused_exec_is_explained_and_not_repeated() {
    let denied = Failure::Forbidden(
        "cannot open a terminal in ns. Check get and create permissions on pods/exec".into(),
    );
    let broken = Failure::Disconnected("HTTP 500 InternalError".into());
    let stopped = (200, pod("u1", json!({"terminated": {"exitCode": 1}})));
    for (code, reason, after, expected) in [
        (403, "Forbidden", running("u1"), ExecEnd::Failed(denied)),
        (500, "InternalError", running("u1"), ExecEnd::Failed(broken)),
        // The kubelet answers 500 for a container that just stopped.
        (500, "InternalError", stopped, ExecEnd::NotRunning),
        (404, "NotFound", status(404, "NotFound"), ExecEnd::Gone),
        (404, "NotFound", running("u2"), ExecEnd::Replaced),
    ] {
        let server = serve(vec![running("u1"), after], Answer::Refuse(code, reason)).await;
        let (opened, _, end) = all(&mut open(&server).1).await;
        assert_eq!((opened, end), (false, expected));
        assert_eq!(server.seen.lock().unwrap().execs.len(), 1);
    }
    // A proxy that knows no WebSocket.
    let server = serve(vec![running("u1")], Answer::Refuse(200, "")).await;
    let (_, _, end) = all(&mut open(&server).1).await;
    assert!(matches!(&end, ExecEnd::Failed(Failure::Unavailable(text)) if text.contains("proxy")));
}

#[tokio::test]
async fn an_image_without_a_shell_is_told_as_that() {
    let message = "error executing command in container: exec: \"sh\": executable file not \
                   found in $PATH: unknown";
    let internal = json!({"metadata": {}, "status": "Failure", "reason": "InternalError",
        "message": message, "code": 500});
    let internal = frame(3, &internal.to_string());
    for last in [internal, ended(127), ended(126)] {
        let server = serve(vec![running("u1")], Answer::Frames(vec![last], true)).await;
        assert_eq!(all(&mut open(&server).1).await.2, ExecEnd::NoShell);
    }
}

#[tokio::test]
async fn a_connection_that_breaks_asks_the_pod_why() {
    let stopped = (200, pod("u1", json!({"terminated": {"exitCode": 137}})));
    for (after, expected) in [
        (running("u1"), ExecEnd::Lost),
        (running("u2"), ExecEnd::Replaced),
        (status(404, "NotFound"), ExecEnd::Gone),
        (stopped, ExecEnd::NotRunning),
    ] {
        let answer = Answer::Frames(vec![frame(1, "half a li")], true);
        let server = serve(vec![running("u1"), running("u1"), after], answer).await;
        let (opened, text, end) = all(&mut open(&server).1).await;
        assert_eq!((opened, text.as_str(), end), (true, "half a li", expected));
    }
}

/// At once, whatever it is waiting for.
#[tokio::test]
async fn dropping_a_session_closes_its_connection() {
    for answer in [Answer::Echo, Answer::Flood, Answer::Silent] {
        let silent = matches!(answer, Answer::Silent);
        let server = serve(vec![running("u1")], answer).await;
        let (keys, mut events) = open(&server);
        if silent {
            tokio::time::sleep(Duration::from_millis(100)).await;
        } else {
            assert_eq!(next(&mut events).await, Some(ExecEvent::Opened));
        }
        assert_eq!(server.backend.active_requests(), 1);
        drop((keys, events));
        until(|| server.backend.active_requests() == 0).await;
        until(|| server.seen.lock().unwrap().open == 0).await;
    }
}

/// Output nobody takes stays on the server, and keys nobody reads do not keep
/// output from coming.
#[tokio::test]
async fn a_flood_waits_and_does_not_block_what_is_shown() {
    let server = serve(vec![running("u1")], Answer::Flood).await;
    let (mut keys, mut events) = open(&server);
    assert_eq!(next(&mut events).await, Some(ExecEvent::Opened));
    let paste = ExecInput::Bytes(vec![b'x'; 4 * 1024 * 1024]);
    keys.send(paste).await.unwrap();
    let mut read = 0;
    while read < 50_000_000 {
        match next(&mut events).await {
            Some(ExecEvent::Output(bytes)) => {
                assert!(bytes.len() <= 64 * 1024);
                read += bytes.len();
            }
            event => panic!("{event:?}"),
        }
    }
}

/// Load balancers cut connections that are quiet for as little as 50 seconds.
#[tokio::test]
async fn a_quiet_terminal_stays_open() {
    let server = serve(vec![running("u1")], Answer::Echo).await;
    let (keys, mut events) = open(&server);
    assert_eq!(next(&mut events).await, Some(ExecEvent::Opened));
    // Virtual time can outrun loopback I/O. Wait for a flushed pong each step.
    tokio::time::pause();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    for _ in 0..60 {
        let before = server.seen.lock().unwrap().pings;
        tokio::time::advance(Duration::from_secs(10)).await;
        while server.seen.lock().unwrap().pings == before {
            assert!(
                std::time::Instant::now() < deadline,
                "no ping after {before}"
            );
            tokio::task::yield_now().await;
        }
    }
    assert!(futures::poll!(events.next()).is_pending());
    drop(keys);
}

/// Or the user would go on typing to nobody.
#[tokio::test]
async fn a_dead_network_is_noticed() {
    let server = serve(vec![running("u1")], Answer::Dead).await;
    let (keys, mut events) = open(&server);
    assert_eq!(next(&mut events).await, Some(ExecEvent::Opened));
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    let end = tokio::time::timeout(Duration::from_secs(600), events.next()).await;
    assert_eq!(end, Ok(Some(ExecEvent::Ended(ExecEnd::Lost))));
    let took = start.elapsed().as_secs();
    assert!((55..=65).contains(&took), "{took} s");
    drop(keys);
}

#[tokio::test]
async fn holding_a_cluster_read_only_ends_an_idle_terminal_at_once() {
    let server = serve(vec![running("u1")], Answer::Echo).await;
    let (mut keys, mut events) = open(&server);
    assert_eq!(next(&mut events).await, Some(ExecEvent::Opened));

    server.store.hold_read_only(&server.cluster);
    let end = tokio::time::timeout(Duration::from_millis(500), events.next())
        .await
        .expect("ended in time");
    assert_eq!(
        end,
        Some(ExecEvent::Ended(ExecEnd::ReadOnly(Access::Restricted(
            Restriction::Unsaved
        ))))
    );
    let _ = keys.send(ExecInput::Bytes(b"x".into())).await;
    assert_eq!(next(&mut events).await, None);
    until(|| server.seen.lock().unwrap().open == 0).await;
    assert!(server.seen.lock().unwrap().frames.is_empty());
}

#[tokio::test]
async fn a_busy_settings_lock_does_not_delay_the_end() {
    let server = serve(vec![running("u1")], Answer::Echo).await;
    let (keys, mut events) = open(&server);
    assert_eq!(next(&mut events).await, Some(ExecEvent::Opened));
    let dir = server.store.path().unwrap().parent().unwrap().to_path_buf();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("clusters.lock"))
        .unwrap();
    lock.lock().expect("hold lock");

    assert!(server.backend.hold_read_only());
    let save = tokio::spawn(server.backend.save_read_only());
    let end = tokio::time::timeout(Duration::from_millis(500), events.next())
        .await
        .expect("ended in time");
    assert_eq!(
        end,
        Some(ExecEvent::Ended(ExecEnd::ReadOnly(Access::Restricted(
            Restriction::Unsaved
        ))))
    );
    assert!(!save.is_finished());
    drop(lock);
    assert_eq!(save.await.unwrap(), Ok(()));
    drop(keys);
}

#[tokio::test]
async fn a_key_after_another_window_turned_read_only_on_is_not_sent() {
    let server = serve(vec![running("u1")], Answer::Echo).await;
    let (mut keys, mut events) = open(&server);
    assert_eq!(next(&mut events).await, Some(ExecEvent::Opened));
    let other = Store::new(server.store.path().unwrap().parent().unwrap());
    other.turn_read_only_on(&server.cluster).unwrap();
    keys.send(ExecInput::Bytes(b"x".into())).await.unwrap();
    let end = next(&mut events).await;
    assert!(
        matches!(
            end,
            Some(ExecEvent::Ended(ExecEnd::ReadOnly(Access::ReadOnly(Some(
                _
            )))))
        ),
        "{end:?}"
    );
    until(|| server.seen.lock().unwrap().open == 0).await;
    assert!(server.seen.lock().unwrap().frames.is_empty());
}

#[tokio::test]
async fn an_idle_terminal_ends_soon_after_another_window_turned_read_only_on() {
    let server = serve(vec![running("u1")], Answer::Echo).await;
    let (_keys, mut events) = open(&server);
    assert_eq!(next(&mut events).await, Some(ExecEvent::Opened));
    let other = Store::new(server.store.path().unwrap().parent().unwrap());
    other.turn_read_only_on(&server.cluster).unwrap();
    let end = tokio::time::timeout(Duration::from_secs(3), events.next())
        .await
        .expect("ended in time");
    assert!(
        matches!(
            end,
            Some(ExecEvent::Ended(ExecEnd::ReadOnly(Access::ReadOnly(Some(
                _
            )))))
        ),
        "{end:?}"
    );
    until(|| server.seen.lock().unwrap().open == 0).await;
}

#[tokio::test]
async fn an_idle_terminal_ends_after_on_and_off_before_the_next_look() {
    let server = serve(vec![running("u1")], Answer::Echo).await;
    let (_keys, mut events) = open(&server);
    assert_eq!(next(&mut events).await, Some(ExecEvent::Opened));
    let other = Store::new(server.store.path().unwrap().parent().unwrap());
    let identity = Identity::Known {
        cluster: server.cluster.clone(),
        endpoint: server.endpoint.clone(),
    };
    other.turn_read_only_on(&server.cluster).unwrap();
    let seen = match other.access(None, &identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("expected read-only, got {other:?}"),
    };
    let new = match other.turn_read_only_off(None, seen.as_ref(), &identity) {
        Ok(Access::Writable(new)) => new,
        other => panic!("expected writable, got {other:?}"),
    };
    assert_ne!(new, server.revision);
    let end = tokio::time::timeout(Duration::from_secs(3), events.next())
        .await
        .expect("ended in time");
    assert_eq!(
        end,
        Some(ExecEvent::Ended(ExecEnd::ReadOnly(Access::Writable(new))))
    );
    until(|| server.seen.lock().unwrap().open == 0).await;
    assert!(server.seen.lock().unwrap().frames.is_empty());
}

#[tokio::test]
async fn damaged_settings_end_a_terminal_with_that_reason() {
    let server = serve(vec![running("u1")], Answer::Silent).await;
    let (_keys, mut events) = open(&server);
    fs::write(server.store.path().unwrap(), b"{").unwrap();
    let end = tokio::time::timeout(Duration::from_secs(3), events.next())
        .await
        .expect("ended in time");
    let Some(ExecEvent::Ended(ExecEnd::ReadOnly(access))) = end else {
        panic!("{end:?}");
    };
    assert_eq!(
        access,
        Access::Restricted(Restriction::Settings(DAMAGED_TEXT))
    );
    let text = end_text(&access);
    assert!(text.contains("damaged"), "{text}");
    assert!(!text.contains("Read-only was turned on"), "{text}");
}

#[tokio::test]
async fn a_blocked_or_flooded_terminal_ends_too() {
    let server = serve(vec![running("u1")], Answer::Dead).await;
    let (mut keys, mut events) = open(&server);
    assert_eq!(next(&mut events).await, Some(ExecEvent::Opened));
    keys.send(ExecInput::Bytes(vec![b'x'; 16 * 1024 * 1024]))
        .await
        .unwrap();
    keys.send(ExecInput::Bytes(b"y".into())).await.unwrap();
    server.store.hold_read_only(&server.cluster);
    let end = tokio::time::timeout(Duration::from_millis(500), events.next())
        .await
        .expect("ended in time");
    assert!(
        matches!(end, Some(ExecEvent::Ended(ExecEnd::ReadOnly(_)))),
        "{end:?}"
    );

    let server = serve(vec![running("u1")], Answer::Flood).await;
    let (_keys, mut events) = open(&server);
    assert_eq_opened(&mut events).await;
    server.store.hold_read_only(&server.cluster);
    let end = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            match events.next().await {
                Some(ExecEvent::Ended(end)) => return end,
                Some(_) => continue,
                None => panic!("ended without a reason"),
            }
        }
    })
    .await
    .expect("ended in time");
    assert!(matches!(end, ExecEnd::ReadOnly(_)), "{end:?}");
}

async fn assert_eq_opened(events: &mut BoxStream<'static, ExecEvent>) {
    assert_eq!(next(events).await, Some(ExecEvent::Opened));
}

#[tokio::test]
async fn a_terminal_still_connecting_is_cancelled() {
    let server = serve(vec![running("u1")], Answer::Silent).await;
    let (_keys, mut events) = open(&server);
    assert!(server.backend.hold_read_only());
    let end = tokio::time::timeout(Duration::from_millis(500), events.next())
        .await
        .expect("ended in time");
    assert_eq!(
        end,
        Some(ExecEvent::Ended(ExecEnd::ReadOnly(Access::Restricted(
            Restriction::Unsaved
        ))))
    );
    assert_eq!(events.next().await, None);
}

#[tokio::test]
async fn another_process_turning_read_only_on_cancels_a_connecting_terminal() {
    let server = serve(vec![running("u1")], Answer::Silent).await;
    let (_keys, mut events) = open(&server);
    let other = Store::new(server.store.path().unwrap().parent().unwrap());
    other.turn_read_only_on(&server.cluster).unwrap();
    let end = tokio::time::timeout(Duration::from_secs(3), events.next())
        .await
        .expect("ended in time");
    assert!(
        matches!(
            end,
            Some(ExecEvent::Ended(ExecEnd::ReadOnly(Access::ReadOnly(Some(
                _
            )))))
        ),
        "{end:?}"
    );
    assert_eq!(events.next().await, None);
    assert!(server.seen.lock().unwrap().frames.is_empty());
}

#[tokio::test]
async fn a_connecting_terminal_that_finishes_after_another_process_turned_it_on_is_not_opened() {
    let notify = Arc::new(Notify::new());
    let server = serve(
        vec![running("u1"), running("u1")],
        Answer::Stalled(notify.clone()),
    )
    .await;
    let (_keys, mut events) = open(&server);
    until(|| server.seen.lock().unwrap().stalled == 1).await;
    let other = Store::new(server.store.path().unwrap().parent().unwrap());
    other.turn_read_only_on(&server.cluster).unwrap();
    notify.notify_one();
    let end = next(&mut events).await;
    assert!(
        matches!(
            end,
            Some(ExecEvent::Ended(ExecEnd::ReadOnly(Access::ReadOnly(Some(
                _
            )))))
        ),
        "{end:?}"
    );
    assert_eq!(events.next().await, None);
    until(|| server.seen.lock().unwrap().open == 0).await;
    assert!(server.seen.lock().unwrap().frames.is_empty());
}

#[tokio::test]
async fn another_cluster_keeps_its_terminal() {
    let store = Store::temp();
    let endpoint = EndpointId::new("sha256:synthetic");
    let a = ClusterId::new("uid-a");
    let b = ClusterId::new("uid-b");
    let identity = |cluster: &ClusterId| Identity::Known {
        cluster: cluster.clone(),
        endpoint: endpoint.clone(),
    };
    let mut revisions = Vec::new();
    for cluster in [&a, &b] {
        let seen = match store.access(None, &identity(cluster)) {
            Access::ReadOnly(seen) => seen,
            other => panic!("expected read-only before opening, got {other:?}"),
        };
        let revision = match store.turn_read_only_off(None, seen.as_ref(), &identity(cluster)) {
            Ok(Access::Writable(revision)) => revision,
            other => panic!("expected writable, got {other:?}"),
        };
        revisions.push(revision);
    }
    let server_a = serve_with(
        vec![running("u1")],
        Answer::Echo,
        store.clone(),
        a.clone(),
        endpoint.clone(),
        revisions[0].clone(),
        "a",
    )
    .await;
    let server_b = serve_with(
        vec![running("u1")],
        Answer::Echo,
        store.clone(),
        b.clone(),
        endpoint.clone(),
        revisions[1].clone(),
        "b",
    )
    .await;
    let (_keys_a, mut events_a) = open(&server_a);
    let (mut keys_b, mut events_b) = open(&server_b);
    assert_eq!(next(&mut events_a).await, Some(ExecEvent::Opened));
    assert_eq!(next(&mut events_b).await, Some(ExecEvent::Opened));

    store.turn_read_only_on(&a).unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        matches!(
            next(&mut events_a).await,
            Some(ExecEvent::Ended(ExecEnd::ReadOnly(Access::ReadOnly(Some(
                _
            )))))
        ),
        "the cluster that was turned read-only ends"
    );
    keys_b
        .send(ExecInput::Bytes(b"echo hi\r".into()))
        .await
        .unwrap();
    let mut back = Vec::new();
    while !String::from_utf8_lossy(&back).contains("hi") {
        match next(&mut events_b).await {
            Some(ExecEvent::Output(bytes)) => back.extend(bytes),
            event => panic!("{event:?}"),
        }
    }
}
