mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::Response;
use kube::client::Body;
use kube::{Client, Config};
use kybernetra::catalog::Resource;
use kybernetra::logs::{Container, LogEnd, LogEvent, LogRequest, MAX_LINE_BYTES};
use kybernetra::session::Failure;
use kybernetra::topology::{ContainerKind, ObjectRef};
use kybernetra_cluster::kube::{containers, follow};
use serde_json::{Value, json};
use support::{client_and_handle, json_response, status};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{mpsc, oneshot};

fn pod(uid: &str, restarts: u32) -> Value {
    json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": "web-0", "namespace": "ns", "uid": uid},
        "spec": {"nodeName": "node-1", "containers": [{"name": "app", "image": "i"}],
                 "initContainers": [{"name": "setup", "image": "i"}]},
        "status": {"containerStatuses": [{"name": "app", "restartCount": restarts, "image": "i",
            "imageID": "", "ready": false, "state": {"waiting": {"reason": "CrashLoopBackOff"}}}]}})
}

fn source(uid: &str) -> ObjectRef {
    ObjectRef {
        resource: Resource {
            group: String::new(),
            version: "v1".into(),
            kind: "Pod".into(),
            singular: "pod".into(),
            plural: "pods".into(),
            short_names: vec![],
            namespaced: true,
        },
        namespace: "ns".into(),
        name: "web-0".into(),
        uid: uid.into(),
    }
}

fn request(previous: bool) -> LogRequest {
    LogRequest {
        pod: source("u1"),
        container: "app".into(),
        previous,
    }
}

type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// Answers `/log` with `log`, and each Pod get with the next of `pods`, the
/// last one again and again.
fn script(pods: Vec<Value>, log: (u16, Vec<u8>)) -> (Client, Seen) {
    let (client, mut handle) = client_and_handle();
    let seen: Seen = Arc::default();
    let record = seen.clone();
    tokio::spawn(async move {
        let mut gets = 0;
        while let Some((request, send)) = handle.next_request().await {
            record
                .lock()
                .unwrap()
                .push((request.method().to_string(), request.uri().to_string()));
            if request.uri().path().ends_with("/log") {
                let response = Response::builder()
                    .status(log.0)
                    .body(Body::from(log.1.clone()))
                    .unwrap();
                send.send_response(response);
            } else {
                let pod = &pods[gets.min(pods.len() - 1)];
                gets += 1;
                // A `Status` in the list answers that get with its code.
                let code = pod["code"].as_u64().unwrap_or(200) as u16;
                send.send_response(json_response(code, pod));
            }
        }
    });
    (client, seen)
}

async fn events(client: Client, request: LogRequest) -> Vec<LogEvent> {
    let (tx, mut rx) = mpsc::channel(1);
    let task = tokio::spawn(follow(client, request, tx));
    let mut all = Vec::new();
    // Longer than the wait for a Pod's status, which paused time runs through.
    while let Some(event) = tokio::time::timeout(Duration::from_secs(60), rx.recv())
        .await
        .expect("an event")
    {
        all.push(event);
    }
    task.await.unwrap();
    all
}

fn lines(items: &[&str]) -> LogEvent {
    LogEvent::Lines(items.iter().map(|s| s.to_string()).collect())
}

fn ok(log: &str) -> (u16, Vec<u8>) {
    (200, log.as_bytes().to_vec())
}

fn log_uri(seen: &Seen) -> Option<String> {
    let seen = seen.lock().unwrap();
    seen.iter()
        .map(|(_, uri)| uri.clone())
        .find(|uri| uri.contains("/log"))
}

#[tokio::test]
async fn containers_lists_them_with_restarts_and_waiting_reason() {
    let (client, _) = script(vec![pod("u1", 2)], ok(""));
    let found = containers(&client, &source("u1")).await.unwrap();
    assert_eq!(
        found,
        [
            Container {
                name: "app".into(),
                kind: ContainerKind::Regular,
                restarts: 2,
                waiting: Some("CrashLoopBackOff".into()),
            },
            Container {
                name: "setup".into(),
                kind: ContainerKind::Init,
                restarts: 0,
                waiting: None,
            },
        ]
    );
}

#[tokio::test]
async fn containers_refuses_another_uid() {
    let (client, _) = script(vec![pod("u2", 0)], ok(""));
    assert_eq!(
        containers(&client, &source("u1")).await,
        Err(LogEnd::Replaced)
    );
}

#[tokio::test]
async fn lines_arrive_then_finished() {
    let (client, seen) = script(vec![pod("u1", 0)], ok("one\ntwo\n"));
    assert_eq!(
        events(client, request(false)).await,
        [lines(&["one", "two"]), LogEvent::Ended(LogEnd::Stopped)]
    );
    let uri = log_uri(&seen).unwrap();
    for part in ["follow=true", "tailLines=1000", "container=app"] {
        assert!(uri.contains(part), "{uri}");
    }
}

#[tokio::test]
async fn a_pod_replaced_before_the_open_sends_no_lines() {
    let (client, seen) = script(vec![pod("u2", 0)], ok("secret\n"));
    assert_eq!(
        events(client, request(false)).await,
        [LogEvent::Ended(LogEnd::Replaced)]
    );
    assert_eq!(log_uri(&seen), None);
}

#[tokio::test]
async fn a_pod_replaced_during_the_open_sends_no_lines() {
    let (client, _) = script(vec![pod("u1", 0), pod("u2", 0)], ok("secret\n"));
    assert_eq!(
        events(client, request(false)).await,
        [LogEvent::Ended(LogEnd::Replaced)]
    );
}

#[tokio::test]
async fn a_restart_is_named() {
    let pods = vec![pod("u1", 0), pod("u1", 0), pod("u1", 1)];
    let (client, _) = script(pods, ok("x\n"));
    assert_eq!(
        events(client, request(false)).await.last(),
        Some(&LogEvent::Ended(LogEnd::Restarted))
    );
}

#[tokio::test]
async fn previous_asks_for_the_previous_run_without_following() {
    let (client, seen) = script(vec![pod("u1", 1)], ok("old\n"));
    events(client, request(true)).await;
    let uri = log_uri(&seen).unwrap();
    assert!(uri.contains("previous=true"), "{uri}");
    assert!(uri.contains("tailLines=1000"), "{uri}");
    assert!(!uri.contains("follow"), "{uri}");
}

#[tokio::test]
async fn a_refused_log_names_the_namespace() {
    let body = status("", 403, "Forbidden", "SECRET").body.to_string();
    let (client, _) = script(vec![pod("u1", 0)], (403, body.into_bytes()));
    assert_eq!(
        events(client, request(false)).await,
        [LogEvent::Ended(LogEnd::Failed(Failure::Forbidden(
            "cannot read logs in ns".into()
        )))]
    );
}

#[tokio::test]
async fn a_waiting_container_shows_its_reason_only() {
    let body = status("", 400, "BadRequest", "SECRET").body.to_string();
    let (client, _) = script(vec![pod("u1", 0)], (400, body.into_bytes()));
    let got = format!("{:?}", events(client, request(false)).await);
    assert!(got.contains("CrashLoopBackOff"), "{got}");
    assert!(!got.contains("SECRET"), "{got}");
}

#[tokio::test]
async fn a_huge_line_without_newline_stays_bounded() {
    let mut log = vec![b'a'; 5 * 1024 * 1024];
    log.extend_from_slice(b"\nend\n");
    let (client, _) = script(vec![pod("u1", 0)], (200, log));
    let got: Vec<String> = events(client, request(false))
        .await
        .into_iter()
        .flat_map(|event| match event {
            LogEvent::Lines(lines) => lines,
            LogEvent::Ended(_) => vec![],
        })
        .collect();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].len(), MAX_LINE_BYTES + 1);
    assert_eq!(got[1], "end");
}

#[tokio::test]
async fn bytes_that_are_not_utf8_do_not_end_the_stream() {
    let (client, _) = script(vec![pod("u1", 0)], (200, b"\xff\nok\n".to_vec()));
    assert_eq!(
        events(client, request(false)).await,
        [lines(&["\u{fffd}", "ok"]), LogEvent::Ended(LogEnd::Stopped)]
    );
}

#[tokio::test]
async fn only_get_requests_are_sent() {
    let (client, seen) = script(vec![pod("u1", 0)], ok("x\n"));
    events(client, request(false)).await;
    let seen = seen.lock().unwrap();
    assert!(seen.len() >= 3);
    assert!(seen.iter().all(|(method, _)| method == "GET"), "{seen:?}");
}

/// A client of a real socket server: the Pod is `u1`, and `/log` sends the
/// headers and `first`, then nothing. The receivers fire when the log request
/// arrives and when the client closes it. A real socket, because only there is
/// a stream left open, and only there can the server see it close.
async fn open_ended(
    first: &'static [u8],
) -> (Client, oneshot::Receiver<()>, oneshot::Receiver<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (opened, open) = oneshot::channel();
    let (ended, end) = oneshot::channel();
    tokio::spawn(async move {
        let mut signals = Some((opened, ended));
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            let mut byte = [0];
            while !head.ends_with(b"\r\n\r\n") && socket.read(&mut byte).await.unwrap_or(0) == 1 {
                head.push(byte[0]);
            }
            if String::from_utf8_lossy(&head).contains("/log?") {
                let (opened, ended) = signals.take().expect("one log request");
                tokio::spawn(async move {
                    let headers = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
                    socket.write_all(headers.as_bytes()).await.unwrap();
                    if !first.is_empty() {
                        let size = format!("{:x}\r\n", first.len());
                        socket.write_all(size.as_bytes()).await.unwrap();
                        socket.write_all(first).await.unwrap();
                        socket.write_all(b"\r\n").await.unwrap();
                    }
                    opened.send(()).unwrap();
                    // Nothing more is written; a read returns once the client closes.
                    while socket.read(&mut [0; 64]).await.unwrap_or(0) > 0 {}
                    ended.send(()).unwrap();
                });
            } else {
                let body = pod("u1", 0).to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        }
    });
    let client = Client::try_from(Config::new(url.parse().unwrap())).unwrap();
    (client, open, end)
}

#[tokio::test]
async fn dropping_the_receiver_closes_a_silent_stream() {
    let (client, open, end) = open_ended(b"").await;
    let (tx, rx) = mpsc::channel(1);
    let task = tokio::spawn(follow(client, request(false), tx));
    let limit = Duration::from_secs(2);
    tokio::time::timeout(limit, open).await.unwrap().unwrap();
    // Let the second identity check finish, so the stream is being read.
    tokio::time::sleep(Duration::from_millis(100)).await;

    drop(rx);

    tokio::time::timeout(limit, task).await.unwrap().unwrap();
    tokio::time::timeout(limit, end).await.unwrap().unwrap();
}

/// Output without a newline must not wait for one that may never come.
#[tokio::test]
async fn a_line_over_the_limit_is_sent_while_the_stream_stays_open() {
    static FLOOD: [u8; 3 * MAX_LINE_BYTES] = [b'a'; 3 * MAX_LINE_BYTES];
    let (client, _open, _end) = open_ended(&FLOOD).await;
    let (tx, mut rx) = mpsc::channel(1);
    let _task = tokio::spawn(follow(client, request(false), tx));
    let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("a line while the stream is open");
    assert!(
        matches!(&event, Some(LogEvent::Lines(lines))
            if lines.len() == 1 && lines[0].len() == MAX_LINE_BYTES + 1),
        "not one cut line"
    );
}

/// The server sends no headers until the container prints, however long that
/// takes. A previous run is all there already, so it keeps a limit.
#[tokio::test(start_paused = true)]
async fn a_quiet_container_is_waited_for() {
    let quiet = |previous| async move {
        let (client, mut handle) = client_and_handle();
        tokio::spawn(async move {
            while let Some((request, send)) = handle.next_request().await {
                if request.uri().path().ends_with("/log") {
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(300)).await;
                        let body = Body::from(b"late\n".to_vec());
                        send.send_response(Response::builder().body(body).unwrap());
                    });
                } else {
                    send.send_response(json_response(200, &pod("u1", 0)));
                }
            }
        });
        let (tx, mut rx) = mpsc::channel(1);
        tokio::spawn(follow(client, request(previous), tx));
        rx.recv().await
    };
    assert_eq!(quiet(false).await, Some(lines(&["late"])));
    assert_eq!(
        quiet(true).await,
        Some(LogEvent::Ended(LogEnd::Failed(Failure::Disconnected(
            "request timed out".into()
        ))))
    );
}

/// What a get answers once the Pod is deleted.
fn no_pod() -> Value {
    json!({"apiVersion": "v1", "kind": "Status", "status": "Failure",
        "code": 404, "reason": "NotFound", "message": "SECRET"})
}

#[tokio::test]
async fn a_pod_that_went_during_the_open_is_named() {
    let ended = |after| async move {
        let refused = (404, no_pod().to_string().into_bytes());
        let (client, _) = script(vec![pod("u1", 0), after], refused);
        events(client, request(false)).await
    };
    assert_eq!(ended(no_pod()).await, [LogEvent::Ended(LogEnd::Gone)]);
    assert_eq!(
        ended(pod("u2", 0)).await,
        [LogEvent::Ended(LogEnd::Replaced)]
    );
}

#[tokio::test]
async fn a_previous_run_no_longer_kept_is_not_a_network_failure() {
    let body = status("", 400, "BadRequest", "SECRET").body;
    let (client, _) = script(vec![pod("u1", 1)], (400, body.to_string().into_bytes()));
    assert_eq!(
        events(client, request(true)).await,
        [LogEvent::Ended(LogEnd::Failed(Failure::Unavailable(
            "the previous run's log is no longer kept".into()
        )))]
    );
}

/// The server answers an unscheduled Pod's log with nothing, which would read
/// as a container that ran and ended.
#[tokio::test]
async fn an_unscheduled_pod_says_so() {
    let mut pending = pod("u1", 0);
    pending["spec"]["nodeName"] = Value::Null;
    let (client, seen) = script(vec![pending], ok(""));
    assert_eq!(
        events(client, request(false)).await,
        [LogEvent::Ended(LogEnd::Failed(Failure::Unavailable(
            "the Pod has not been scheduled to a node yet".into()
        )))]
    );
    assert_eq!(log_uri(&seen), None);
}

/// `pod` with its container running.
fn running(uid: &str, restarts: u32) -> Value {
    let mut running = pod(uid, restarts);
    running["status"]["containerStatuses"][0]["state"] = json!({"running": {}});
    running
}

/// How a followed log ends when the Pod reads answer `pods` in turn: two
/// before any line, the rest after the stream ends.
async fn ending(pods: Vec<Value>) -> LogEvent {
    let (client, _) = script(pods, ok("x\n"));
    events(client, request(false)).await.pop().unwrap()
}

/// The kubelet ends the stream before it reports what happened.
#[tokio::test(start_paused = true)]
async fn the_end_waits_for_the_status_to_catch_up() {
    let stale = || running("u1", 0);
    let ended = |end| LogEvent::Ended(end);
    assert_eq!(
        ending(vec![stale(), stale(), stale(), stale(), pod("u1", 0)]).await,
        ended(LogEnd::Stopped)
    );
    assert_eq!(
        ending(vec![stale(), stale(), stale(), running("u1", 1)]).await,
        ended(LogEnd::Restarted)
    );
    assert_eq!(
        ending(vec![stale(), stale(), stale(), running("u2", 0)]).await,
        ended(LogEnd::Replaced)
    );
    assert_eq!(ending(vec![stale()]).await, ended(LogEnd::Interrupted));
}

#[tokio::test]
async fn a_container_without_a_status_is_only_said_to_have_ended() {
    let mut unknown = pod("u1", 0);
    unknown["status"] = json!({});
    assert_eq!(
        ending(vec![unknown]).await,
        LogEvent::Ended(LogEnd::Finished)
    );
}

/// What a kubelet answers, successfully and with no newline, once it has
/// removed the run.
const REMOVED: &str = "unable to retrieve container logs for containerd://0a1b2c";

#[tokio::test]
async fn a_run_the_node_removed_is_not_shown_as_its_log() {
    for (previous, text) in [
        (true, "the previous run's log is no longer kept"),
        (false, "the log is no longer kept"),
    ] {
        let (client, _) = script(vec![pod("u1", 1)], ok(REMOVED));
        assert_eq!(
            events(client, request(previous)).await,
            [LogEvent::Ended(LogEnd::Failed(Failure::Unavailable(
                text.into()
            )))]
        );
    }
}

/// A container may print the same words; its lines end with a newline.
#[tokio::test]
async fn a_container_printing_those_words_is_shown() {
    let (client, _) = script(vec![pod("u1", 1)], ok(&format!("{REMOVED}\n")));
    assert_eq!(events(client, request(true)).await[0], lines(&[REMOVED]));
}

/// Nor are they the kubelet's after other lines.
#[tokio::test]
async fn those_words_after_other_lines_are_shown() {
    let (client, _) = script(vec![pod("u1", 1)], ok(&format!("x\n{REMOVED}")));
    assert_eq!(
        events(client, request(true)).await,
        [
            lines(&["x"]),
            lines(&[REMOVED]),
            LogEvent::Ended(LogEnd::Finished)
        ]
    );
}

/// Each kind of container has its status in a list of its own.
#[tokio::test]
async fn init_and_ephemeral_containers_have_their_status_read() {
    let status = |name: &str, restarts: u32, reason: &str| {
        json!([{"name": name, "restartCount": restarts, "image": "i", "imageID": "",
            "ready": false, "state": {"waiting": {"reason": reason}}}])
    };
    let mut pod = pod("u1", 1);
    pod["spec"]["ephemeralContainers"] = json!([{"name": "debug", "image": "i"}]);
    pod["status"]["initContainerStatuses"] = status("setup", 2, "CrashLoopBackOff");
    pod["status"]["ephemeralContainerStatuses"] = status("debug", 3, "ErrImagePull");
    let (client, _) = script(vec![pod], ok(""));
    let container = |name: &str, kind, restarts, waiting: &str| Container {
        name: name.into(),
        kind,
        restarts,
        waiting: Some(waiting.into()),
    };
    assert_eq!(
        containers(&client, &source("u1")).await.unwrap(),
        [
            container("app", ContainerKind::Regular, 1, "CrashLoopBackOff"),
            container("setup", ContainerKind::Init, 2, "CrashLoopBackOff"),
            container("debug", ContainerKind::Ephemeral, 3, "ErrImagePull"),
        ]
    );
}

/// A previous run is all there already, so silence in the middle of it is a
/// broken connection. A followed container may be quiet for as long as it likes.
#[tokio::test]
async fn a_previous_run_that_stalls_ends_and_keeps_what_came() {
    let next = |previous| async move {
        let (client, _open, _end) = open_ended(b"first\npart").await;
        let (tx, mut rx) = mpsc::channel(1);
        let _task = tokio::spawn(follow(client, request(previous), tx));
        assert_eq!(rx.recv().await, Some(lines(&["first"])));
        tokio::time::pause();
        let mut rest = Vec::new();
        while let Ok(Some(event)) = tokio::time::timeout(Duration::from_secs(90), rx.recv()).await {
            rest.push(event);
        }
        tokio::time::resume();
        rest
    };
    assert_eq!(
        next(true).await,
        [
            lines(&["part"]),
            LogEvent::Ended(LogEnd::Failed(Failure::Disconnected(
                "request timed out".into()
            )))
        ]
    );
    assert_eq!(next(false).await, []);
}

/// The kubelet names a container ID and nothing else.
#[tokio::test]
async fn a_container_line_that_only_starts_with_those_words_is_shown() {
    for text in [
        "unable to retrieve container logs for job 17: disk full",
        "unable to retrieve container logs for containerd://0a1b2c: disk full",
        "unable to retrieve container logs for job at s3://abc",
        "unable to retrieve container logs for https://logs.example/a",
        "unable to retrieve container logs for containerd://",
        "unable to retrieve container logs for ",
    ] {
        let (client, _) = script(vec![pod("u1", 1)], ok(text));
        assert_eq!(
            events(client, request(true)).await,
            [lines(&[text]), LogEvent::Ended(LogEnd::Finished)]
        );
    }
}
