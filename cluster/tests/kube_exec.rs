//! A shell over a real WebSocket, against a server on the loopback interface
//! that plays the API server and what runs in the container.

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::channel::mpsc;
use futures::stream::BoxStream;
use futures::{SinkExt as _, StreamExt as _};
use kybernetra::catalog::Resource;
use kybernetra::cluster::Revision;
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput, ExecRequest};
use kybernetra::session::Failure;
use kybernetra::topology::ObjectRef;
use kybernetra_cluster::Backend as _;
use kybernetra_cluster::kube::KubeBackend;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

/// What the server says to an exec.
#[derive(Clone)]
enum Answer {
    /// Frames to send at once, and whether to hang up after them.
    Frames(Vec<Vec<u8>>, bool),
    /// Sends typed bytes back; `exit N` and Enter end it.
    Echo,
    /// Prints without end, and never reads.
    Flood,
    Refuse(u16, &'static str),
    /// Never answers.
    Silent,
    /// Opens, then neither reads nor says anything, as when a network dies.
    Dead,
}

#[derive(Default)]
struct Seen {
    /// The path and query of each exec.
    execs: Vec<String>,
    /// Frames received, channel first.
    frames: Vec<Vec<u8>>,
    pings: usize,
    /// How many exec connections are open.
    open: usize,
}

struct Server {
    backend: KubeBackend,
    revision: Revision,
    seen: Arc<Mutex<Seen>>,
}

/// A Pod whose container `app` is in `state`.
fn pod(uid: &str, state: Value) -> Value {
    json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": "one", "namespace": "ns", "uid": uid},
        "spec": {"nodeName": "node", "containers": [{"name": "app"}]},
        "status": {"containerStatuses": [
            {"name": "app", "ready": true, "restartCount": 0, "image": "", "imageID": "",
                "state": state}]}})
}

fn running(uid: &str) -> (u16, Value) {
    (200, pod(uid, json!({"running": {}})))
}

fn status(code: u16, reason: &str) -> (u16, Value) {
    let body = json!({"kind": "Status", "apiVersion": "v1", "metadata": {},
        "status": "Failure", "message": "SENTINEL", "reason": reason, "code": code});
    (code, body)
}

/// A status on the connection, as the kubelet sends it.
fn ended(code: i32) -> Vec<u8> {
    let body = match code {
        0 => json!({"metadata": {}, "status": "Success"}),
        code => json!({"metadata": {}, "status": "Failure", "reason": "NonZeroExitCode",
            "message": format!("command terminated with non-zero exit code: {code}"),
            "details": {"causes": [{"reason": "ExitCode", "message": code.to_string()}]}}),
    };
    [vec![3], body.to_string().into_bytes()].concat()
}

/// Answers reads of the Pod with `pods` in turn, the last again and again.
async fn serve(pods: Vec<(u16, Value)>, answer: Answer) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let shared = seen.clone();
    tokio::spawn(async move {
        let mut reads = 0;
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut head = [0; 2048];
            let read = stream.peek(&mut head).await.unwrap();
            if String::from_utf8_lossy(&head[..read]).contains("/exec?") {
                tokio::spawn(exec(stream, answer.clone(), shared.clone()));
                continue;
            }
            let (code, body) = &pods[reads.min(pods.len() - 1)];
            reads += 1;
            let _ = stream.read(&mut head).await;
            respond(&mut stream, *code, body).await;
        }
    });
    let config = kube::Config::new(format!("http://{address}").parse().unwrap());
    let client = kube::Client::try_from(config).unwrap();
    let (store, cluster, endpoint, revision) = support::writable();
    Server {
        backend: KubeBackend::with_identity(
            client,
            Handle::current(),
            cluster,
            endpoint,
            store,
            None,
        ),
        revision,
        seen,
    }
}

async fn respond(stream: &mut TcpStream, code: u16, body: &Value) {
    let body = body.to_string();
    let head = format!(
        "HTTP/1.1 {code} X\r\ncontent-type: application/json\r\nconnection: close\r\n\
         content-length: {}\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all((head + &body).as_bytes()).await;
}

async fn exec(mut stream: TcpStream, answer: Answer, seen: Arc<Mutex<Seen>>) {
    if let Answer::Refuse(code, reason) = answer {
        let mut head = [0; 2048];
        let read = stream.read(&mut head).await.unwrap();
        let line = String::from_utf8_lossy(&head[..read]).into_owned();
        let path = line.split(' ').nth(1).unwrap().to_owned();
        seen.lock().unwrap().execs.push(path);
        return respond(&mut stream, code, &status(code, reason).1).await;
    }
    if matches!(answer, Answer::Silent) {
        return std::future::pending().await;
    }
    let record = seen.clone();
    #[allow(clippy::result_large_err)] // the type is the callback's
    let accept = move |request: &Request, mut response: Response| {
        let path = request.uri().path_and_query().unwrap().to_string();
        record.lock().unwrap().execs.push(path);
        let protocol = "v5.channel.k8s.io".parse().unwrap();
        response
            .headers_mut()
            .insert("sec-websocket-protocol", protocol);
        Ok(response)
    };
    let socket = tokio_tungstenite::accept_hdr_async(stream, accept).await;
    seen.lock().unwrap().open += 1;
    let _ = play(socket.unwrap(), answer, &seen).await;
    seen.lock().unwrap().open -= 1;
}

async fn play(
    mut socket: WebSocketStream<TcpStream>,
    answer: Answer,
    seen: &Mutex<Seen>,
) -> Result<(), tokio_tungstenite::tungstenite::Error> {
    let mut hang_up = false;
    match &answer {
        Answer::Frames(frames, then) => {
            for frame in frames {
                socket.send(Message::binary(frame.clone())).await?;
            }
            hang_up = *then;
        }
        Answer::Dead => std::future::pending().await,
        Answer::Flood => loop {
            let frame = [vec![1], vec![b'y'; 32 * 1024]].concat();
            socket.send(Message::binary(frame)).await?;
        },
        _ => {}
    }
    if hang_up {
        return Ok(());
    }
    let mut line = String::new();
    while let Some(message) = socket.next().await {
        let frame = match message? {
            Message::Binary(frame) => frame,
            other => {
                if other.is_ping() {
                    socket.flush().await?;
                    seen.lock().unwrap().pings += 1;
                }
                continue;
            }
        };
        seen.lock().unwrap().frames.push(frame.to_vec());
        if frame[0] != 0 {
            continue;
        }
        let back = [&[1], &frame[1..]].concat();
        socket.send(Message::binary(back)).await?;
        line += &String::from_utf8_lossy(&frame[1..]);
        if let Some(code) = line
            .strip_suffix('\r')
            .and_then(|l| l.strip_prefix("exit "))
        {
            let code = code.parse().unwrap();
            return socket.send(Message::binary(ended(code))).await;
        }
    }
    Ok(())
}

type Session = (mpsc::Sender<ExecInput>, BoxStream<'static, ExecEvent>);

fn open(server: &Server) -> Session {
    let pods = Resource {
        group: String::new(),
        version: "v1".into(),
        kind: "Pod".into(),
        singular: "pod".into(),
        plural: "pods".into(),
        short_names: vec![],
        namespaced: true,
    };
    let request = ExecRequest {
        pod: ObjectRef {
            resource: pods,
            namespace: "ns".into(),
            name: "one".into(),
            uid: "u1".into(),
        },
        container: "app".into(),
    };
    let (keys, input) = mpsc::channel(256);
    (
        keys,
        server.backend.exec(request, server.revision.clone(), input),
    )
}

async fn next(events: &mut BoxStream<'static, ExecEvent>) -> Option<ExecEvent> {
    let limit = Duration::from_secs(5);
    let event = tokio::time::timeout(limit, events.next()).await;
    event.expect("an event in time")
}

/// Everything until the end.
async fn all(events: &mut BoxStream<'static, ExecEvent>) -> (bool, String, ExecEnd) {
    let (mut opened, mut text) = (false, Vec::new());
    loop {
        match next(events).await.expect("an end") {
            ExecEvent::Opened => opened = true,
            ExecEvent::Output(bytes) => text.extend(bytes),
            ExecEvent::Ended(end) => {
                assert_eq!(next(events).await, None, "nothing after the end");
                return (opened, String::from_utf8(text).unwrap(), end);
            }
        }
    }
}

/// Waits until `check` holds.
async fn until(check: impl Fn() -> bool) {
    for _ in 0..500 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("not in time");
}

fn frame(channel: u8, text: &str) -> Vec<u8> {
    [&[channel], text.as_bytes()].concat()
}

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
