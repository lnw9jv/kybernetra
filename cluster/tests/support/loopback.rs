//! A server on the loopback interface that plays the API server and what runs
//! in the container, for the terminal tests and the two-process suite.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::channel::mpsc;
use futures::stream::BoxStream;
use futures::{SinkExt as _, StreamExt as _};
use kybernetra::catalog::Resource;
use kybernetra::cluster::{ClusterId, EndpointId, Revision};
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput, ExecRequest};
use kybernetra::topology::ObjectRef;
use kybernetra_cluster::Backend as _;
use kybernetra_cluster::kube::KubeBackend;
use kybernetra_cluster::settings::Store;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

use crate::support;

/// What the server says to an exec.
#[derive(Clone)]
pub enum Answer {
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
    /// Waits before completing the WebSocket handshake.
    Stalled(Arc<Notify>),
    /// Completes the handshake, then sends and reads nothing until notified.
    OpenStalled(Arc<Notify>),
}

/// One request or input frame the server saw. Never a body, a query or input.
pub struct Step {
    pub cluster: &'static str,
    pub method: String,
    pub path: String,
    pub dry_run: bool,
    pub channel: Option<u8>,
    pub bytes: usize,
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.channel {
            Some(_) => write!(f, "{} exec input {} bytes", self.cluster, self.bytes),
            None => write!(
                f,
                "{} {} {}{}",
                self.cluster,
                self.method,
                self.path,
                if self.dry_run { " dryRun" } else { "" }
            ),
        }
    }
}

#[derive(Default)]
pub struct Seen {
    /// The path and query of each exec.
    pub execs: Vec<String>,
    /// Frames received, channel first.
    pub frames: Vec<Vec<u8>>,
    pub pings: usize,
    /// How many exec connections are open.
    pub open: usize,
    /// How many exec connections are stalled before the handshake.
    pub stalled: usize,
}

pub struct Server {
    pub backend: KubeBackend,
    pub revision: Revision,
    pub seen: Arc<Mutex<Seen>>,
    pub store: Store,
    pub cluster: ClusterId,
    pub endpoint: EndpointId,
    pub address: std::net::SocketAddr,
    pub trace: Arc<Mutex<Vec<Step>>>,
}

#[derive(Clone)]
struct Shared {
    seen: Arc<Mutex<Seen>>,
    trace: Arc<Mutex<Vec<Step>>>,
    answer: Answer,
    name: &'static str,
}

struct Inner {
    pods: Vec<(u16, Value)>,
    reads: usize,
    configmaps: BTreeMap<String, Value>,
    version: u64,
}

/// A Pod whose container `app` is in `state`.
pub fn pod(uid: &str, state: Value) -> Value {
    json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": "one", "namespace": "ns", "uid": uid},
        "spec": {"nodeName": "node", "containers": [{"name": "app"}]},
        "status": {"containerStatuses": [
            {"name": "app", "ready": true, "restartCount": 0, "image": "", "imageID": "",
                "state": state}]}})
}

pub fn running(uid: &str) -> (u16, Value) {
    (200, pod(uid, json!({"running": {}})))
}

pub fn status(code: u16, reason: &str) -> (u16, Value) {
    let body = json!({"kind": "Status", "apiVersion": "v1", "metadata": {},
        "status": "Failure", "message": "SENTINEL", "reason": reason, "code": code});
    (code, body)
}

fn config_map(name: &str, value: &str) -> Value {
    json!({"apiVersion": "v1", "kind": "ConfigMap",
        "metadata": {"name": name, "namespace": "ns", "uid": format!("cm-{name}"),
            "resourceVersion": "1"},
        "data": {"a": value}})
}

/// A status on the connection, as the kubelet sends it.
pub fn ended(code: i32) -> Vec<u8> {
    let body = match code {
        0 => json!({"metadata": {}, "status": "Success"}),
        code => json!({"metadata": {}, "status": "Failure", "reason": "NonZeroExitCode",
            "message": format!("command terminated with non-zero exit code: {code}"),
            "details": {"causes": [{"reason": "ExitCode", "message": code.to_string()}]}}),
    };
    [vec![3], body.to_string().into_bytes()].concat()
}

/// Answers reads of the Pod with `pods` in turn, the last again and again.
pub async fn serve(pods: Vec<(u16, Value)>, answer: Answer) -> Server {
    let (store, cluster, endpoint, revision) = support::writable();
    serve_with(pods, answer, store, cluster, endpoint, revision, "shared").await
}

pub async fn serve_with(
    pods: Vec<(u16, Value)>,
    answer: Answer,
    store: Store,
    cluster: ClusterId,
    endpoint: EndpointId,
    revision: Revision,
    name: &'static str,
) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let trace: Arc<Mutex<Vec<Step>>> = Arc::default();
    let inner = Arc::new(Mutex::new(Inner {
        pods,
        reads: 0,
        configmaps: [("a", "one"), ("b", "one")]
            .into_iter()
            .map(|(name, value)| (name.to_owned(), config_map(name, value)))
            .collect(),
        version: 1,
    }));
    let shared = Shared {
        seen: seen.clone(),
        trace: trace.clone(),
        answer,
        name,
    };
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut head = [0; 4096];
            let Ok(read) = stream.peek(&mut head).await else {
                continue;
            };
            if String::from_utf8_lossy(&head[..read]).contains("/exec?") {
                tokio::spawn(exec(stream, shared.clone()));
                continue;
            }
            let inner = inner.clone();
            let shared = shared.clone();
            tokio::spawn(async move {
                let Some((method, path, dry_run, body)) = read_request(&mut stream).await else {
                    return;
                };
                shared.trace.lock().unwrap().push(Step {
                    cluster: shared.name,
                    method: method.clone(),
                    path: path.clone(),
                    dry_run,
                    channel: None,
                    bytes: body.len(),
                });
                let (code, response) = answer_http(&inner, &method, &path, dry_run, &body);
                respond(&mut stream, code, &response).await;
            });
        }
    });
    let config = kube::Config::new(format!("http://{address}").parse().unwrap());
    let client = kube::Client::try_from(config).unwrap();
    Server {
        backend: KubeBackend::with_identity(
            client,
            Handle::current(),
            cluster.clone(),
            endpoint.clone(),
            store.clone(),
            None,
        ),
        revision,
        seen,
        store,
        cluster,
        endpoint,
        address,
        trace,
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<(String, String, bool, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.lines();
    let mut request = lines.next()?.split_whitespace();
    let method = request.next()?.to_owned();
    let target = request.next()?;
    let path = target.split('?').next().unwrap_or("").to_owned();
    let dry_run = target
        .split('?')
        .nth(1)
        .is_some_and(|query| query.split('&').any(|part| part == "dryRun=All"));
    let length = lines
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    let mut body = buf[head_end..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    Some((method, path, dry_run, body))
}

fn answer_http(
    inner: &Mutex<Inner>,
    method: &str,
    path: &str,
    dry_run: bool,
    body: &[u8],
) -> (u16, Value) {
    let mut inner = inner.lock().unwrap();
    if path == "/api/v1/namespaces/ns/pods/one" && method == "GET" {
        let at = inner.reads.min(inner.pods.len() - 1);
        inner.reads += 1;
        return inner.pods[at].clone();
    }
    if let Some(name) = path.strip_prefix("/api/v1/namespaces/ns/configmaps/") {
        match method {
            "GET" => {
                if let Some(object) = inner.configmaps.get(name) {
                    return (200, object.clone());
                }
            }
            "PUT" => {
                let Ok(mut object) = serde_json::from_slice::<Value>(body) else {
                    return status(400, "BadRequest");
                };
                if !dry_run {
                    inner.version += 1;
                    object["metadata"]["resourceVersion"] =
                        Value::String(inner.version.to_string());
                    inner.configmaps.insert(name.to_owned(), object.clone());
                }
                return (200, object);
            }
            _ => {}
        }
    }
    status(404, "NotFound")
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

async fn exec(mut stream: TcpStream, shared: Shared) {
    if let Answer::Refuse(code, reason) = shared.answer {
        let mut head = [0; 2048];
        let Ok(read) = stream.read(&mut head).await else {
            return;
        };
        let line = String::from_utf8_lossy(&head[..read]).into_owned();
        let path = line.split(' ').nth(1).unwrap_or("").to_owned();
        shared.seen.lock().unwrap().execs.push(path);
        return respond(&mut stream, code, &status(code, reason).1).await;
    }
    if matches!(shared.answer, Answer::Silent) {
        return std::future::pending().await;
    }
    if let Answer::Stalled(notify) = &shared.answer {
        shared.seen.lock().unwrap().stalled += 1;
        notify.notified().await;
    }
    let seen = shared.seen.clone();
    let trace = shared.trace.clone();
    let name = shared.name;
    #[allow(clippy::result_large_err)] // the type is the callback's
    let accept = move |request: &Request, mut response: Response| {
        trace.lock().unwrap().push(Step {
            cluster: name,
            method: "GET".into(),
            path: request.uri().path().to_owned(),
            dry_run: false,
            channel: None,
            bytes: 0,
        });
        let path = request.uri().path_and_query().unwrap().to_string();
        seen.lock().unwrap().execs.push(path);
        let protocol = "v5.channel.k8s.io".parse().unwrap();
        response
            .headers_mut()
            .insert("sec-websocket-protocol", protocol);
        Ok(response)
    };
    let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, accept).await else {
        return;
    };
    shared.seen.lock().unwrap().open += 1;
    let _ = play(socket, shared.clone()).await;
    shared.seen.lock().unwrap().open -= 1;
}

async fn play(
    mut socket: WebSocketStream<TcpStream>,
    shared: Shared,
) -> Result<(), tokio_tungstenite::tungstenite::Error> {
    let mut hang_up = false;
    let mut echo = true;
    match &shared.answer {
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
        Answer::OpenStalled(notify) => {
            notify.notified().await;
            echo = false;
        }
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
                    shared.seen.lock().unwrap().pings += 1;
                }
                continue;
            }
        };
        shared.seen.lock().unwrap().frames.push(frame.to_vec());
        let (channel, bytes) = frame.split_first().unwrap_or((&0, &[]));
        shared.trace.lock().unwrap().push(Step {
            cluster: shared.name,
            method: String::new(),
            path: String::new(),
            dry_run: false,
            channel: Some(*channel),
            bytes: bytes.len(),
        });
        if *channel != 0 || !echo {
            continue;
        }
        let back = [&[1], bytes].concat();
        socket.send(Message::binary(back)).await?;
        line += &String::from_utf8_lossy(bytes);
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

pub type Session = (mpsc::Sender<ExecInput>, BoxStream<'static, ExecEvent>);

pub fn open(server: &Server) -> Session {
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

pub async fn next(events: &mut BoxStream<'static, ExecEvent>) -> Option<ExecEvent> {
    let limit = Duration::from_secs(5);
    let event = tokio::time::timeout(limit, events.next()).await;
    event.expect("an event in time")
}

/// Everything until the end.
pub async fn all(events: &mut BoxStream<'static, ExecEvent>) -> (bool, String, ExecEnd) {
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
pub async fn until(check: impl Fn() -> bool) {
    for _ in 0..500 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("not in time");
}

pub fn frame(channel: u8, text: &str) -> Vec<u8> {
    [&[channel], text.as_bytes()].concat()
}
