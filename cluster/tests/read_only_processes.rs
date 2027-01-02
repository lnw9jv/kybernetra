//! Read-only across two real processes.
//!
//! These tests start two child processes of this test binary, each with its
//! own `Store` over one temporary settings folder, and two loopback servers.
//! They prove that turning read-only on in either process ends both processes'
//! terminals on that cluster, refuses their dry runs and applies, and stops
//! input that waits; another cluster keeps working.
//!
//! Run with:
//!
//! ```sh
//! cargo test -p kybernetra-cluster --test read_only_processes -- --nocapture
//! ```
//!
//! Each test prints its trace at the end. A line is one request or input frame
//! the server saw, such as `shared PUT /api/v1/namespaces/ns/configmaps/a
//! dryRun` or `shared exec input 32768 bytes`. The trace never has a body, a
//! query or input text, only the method, path, channel and length. #153 uses
//! this suite for the check by hand on real clusters; #132 adds fixtures here.

#[path = "support/loopback.rs"]
mod loopback;
mod support;

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child as Process, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::mpsc as input;
use kybernetra::catalog::Resource;
use kybernetra::cluster::{Access, ClusterId, EndpointId, Identity, Revision};
use kybernetra::exec::{ExecEvent, ExecInput, ExecRequest};
use kybernetra::manifest::{Manifest, Reviewed};
use kybernetra::topology::ObjectRef;
use kybernetra_cluster::Backend as _;
use kybernetra_cluster::kube::KubeBackend;
use kybernetra_cluster::settings::Store;
use loopback::{Answer, Server, Step};
use serde::{Deserialize, Serialize};

const CHILD_ENV: &str = "KYBERNETRA_TEST_CHILD";
const WAIT: Duration = Duration::from_secs(10);
const PASTE: usize = 32 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct ChildConfig {
    dir: PathBuf,
    shared: String,
    control: String,
    process: String,
}

struct Child {
    stdin: std::process::ChildStdin,
    lines: Receiver<String>,
    process: Process,
}

impl Child {
    fn spawn(config: &ChildConfig) -> Self {
        let exe = std::env::current_exe().expect("current test binary");
        let raw = serde_json::to_string(config).expect("child config");
        let mut child = Command::new(exe)
            .arg("--exact")
            .arg("child")
            .arg("--nocapture")
            .env(CHILD_ENV, raw)
            .env_remove("KUBECONFIG")
            .env_remove("HTTP_PROXY")
            .env_remove("http_proxy")
            .env_remove("HTTPS_PROXY")
            .env_remove("https_proxy")
            .env_remove("ALL_PROXY")
            .env_remove("all_proxy")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn child");
        let stdin = child.stdin.take().expect("child stdin");
        let stderr = child.stderr.take().expect("child stderr");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Some(answer) = line.strip_prefix('@')
                    && tx.send(answer.to_owned()).is_err()
                {
                    return;
                }
            }
        });
        Child {
            stdin,
            lines,
            process: child,
        }
    }

    fn send(&mut self, command: &str) -> String {
        writeln!(self.stdin, "{command}").expect("send command");
        self.stdin.flush().expect("flush command");
        self.lines
            .recv_timeout(WAIT)
            .unwrap_or_else(|_| panic!("no answer to {command:?} in time"))
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn writable(dir: &Path, name: &str) -> (ClusterId, EndpointId, Revision) {
    let store = Store::new(dir);
    let cluster = ClusterId::new(format!("uid-{name}"));
    let endpoint = EndpointId::new(format!("sha256:{name}"));
    let identity = Identity::Known {
        cluster: cluster.clone(),
        endpoint: endpoint.clone(),
    };
    let seen = match store.access(None, &identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("expected read-only before opening, got {other:?}"),
    };
    let revision = match store.turn_read_only_off(None, seen.as_ref(), &identity) {
        Ok(Access::Writable(revision)) => revision,
        other => panic!("expected writable, got {other:?}"),
    };
    (cluster, endpoint, revision)
}

fn print_trace(name: &str, trace: &[Step]) {
    println!("trace {name}:");
    for step in trace {
        println!("  {step}");
    }
}

fn is_exec(step: &Step) -> bool {
    step.channel.is_none() && step.path.ends_with("/exec")
}

async fn servers(dir: &Path, shared_answer: Answer) -> (Server, Server) {
    let (shared_cluster, shared_endpoint, shared_revision) = writable(dir, "shared");
    let (control_cluster, control_endpoint, control_revision) = writable(dir, "control");
    let store = Store::new(dir);
    let shared = loopback::serve_with(
        vec![loopback::running("u1")],
        shared_answer,
        store.clone(),
        shared_cluster,
        shared_endpoint,
        shared_revision,
        "shared",
    )
    .await;
    let control = loopback::serve_with(
        vec![loopback::running("u1")],
        Answer::Echo,
        store,
        control_cluster,
        control_endpoint,
        control_revision,
        "control",
    )
    .await;
    (shared, control)
}

fn config(dir: &Path, shared: &Server, control: &Server, process: &str) -> ChildConfig {
    ChildConfig {
        dir: dir.to_path_buf(),
        shared: shared.address.to_string(),
        control: control.address.to_string(),
        process: process.into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn turning_on_in_either_process_stops_both() {
    for turns_on in ["a", "b"] {
        let dir = tempfile::tempdir().expect("scratch dir");
        let (shared, control) = servers(dir.path(), Answer::Echo).await;
        let mut a = Child::spawn(&config(dir.path(), &shared, &control, "a"));
        let mut b = Child::spawn(&config(dir.path(), &shared, &control, "b"));
        let mut children = [&mut a, &mut b];

        for child in children.iter_mut() {
            assert_eq!(child.send("open shared"), "ok");
            assert_eq!(child.send("open control"), "ok");
            assert_eq!(child.send("opened shared"), "yes");
            assert_eq!(child.send("opened control"), "yes");
            assert_eq!(child.send("review shared"), "ok");
            assert_eq!(child.send("review control"), "ok");
        }
        let mark = shared.trace.lock().unwrap().len();
        let on = if turns_on == "a" { 0 } else { 1 };
        assert_eq!(children[on].send("on shared"), "ok");
        for (ix, child) in children.iter_mut().enumerate() {
            assert_eq!(child.send("ended shared"), "ok", "child {ix} ends");
            assert_eq!(child.send("apply shared"), "refused", "child {ix} apply");
            assert_eq!(child.send("review shared"), "refused", "child {ix} review");
            assert_eq!(child.send("open shared"), "ok");
            assert_eq!(child.send("opened shared"), "no", "child {ix} never opens");
        }
        assert_eq!(children[on].send("off shared"), "ok");
        for (ix, child) in children.iter_mut().enumerate() {
            assert_eq!(
                child.send("apply shared"),
                "refused",
                "the old review stays dead in child {ix}"
            );
        }
        for (ix, child) in children.iter_mut().enumerate() {
            assert_eq!(child.send("type control 3"), "ok", "control input {ix}");
            assert_eq!(child.send("apply control"), "ok", "control apply {ix}");
        }

        let trace = shared.trace.lock().unwrap();
        print_trace(&format!("shared, turned on in {turns_on}"), &trace);
        let tail = &trace[mark..];
        assert!(
            !tail.iter().any(|step| step.channel.is_some()),
            "no shared input after turning on"
        );
        assert!(
            !tail.iter().any(|step| step.method == "PUT"),
            "no shared PUT after turning on"
        );
        assert!(!tail.iter().any(is_exec), "no shared exec after turning on");
        drop(trace);
        let control_trace = control.trace.lock().unwrap();
        print_trace("control", &control_trace);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn input_queued_while_connecting_is_not_sent_once_another_process_turned_it_on() {
    let dir = tempfile::tempdir().expect("scratch dir");
    let notify = Arc::new(tokio::sync::Notify::new());
    let (shared, control) = servers(dir.path(), Answer::Stalled(notify.clone())).await;
    let mut a = Child::spawn(&config(dir.path(), &shared, &control, "a"));
    let mut b = Child::spawn(&config(dir.path(), &shared, &control, "b"));

    assert_eq!(b.send("open shared"), "ok");
    assert_eq!(b.send("type shared 5"), "ok");
    assert_eq!(b.send("type shared 7"), "ok");
    assert_eq!(a.send("on shared"), "ok");
    assert_eq!(b.send("ended shared"), "ok");
    notify.notify_one();
    assert_eq!(b.send("opened shared"), "no");

    let trace = shared.trace.lock().unwrap();
    print_trace("shared", &trace);
    assert!(
        !trace.iter().any(|step| step.channel.is_some()),
        "no input sent"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn input_that_waits_is_not_sent_once_another_process_turned_it_on() {
    let dir = tempfile::tempdir().expect("scratch dir");
    let notify = Arc::new(tokio::sync::Notify::new());
    let (shared, control) = servers(dir.path(), Answer::OpenStalled(notify.clone())).await;
    let mut a = Child::spawn(&config(dir.path(), &shared, &control, "a"));
    let mut b = Child::spawn(&config(dir.path(), &shared, &control, "b"));

    assert_eq!(b.send("open shared"), "ok");
    assert_eq!(b.send("opened shared"), "yes");
    assert_eq!(b.send("type shared 33554432"), "ok");
    assert_eq!(b.send("type shared 5"), "ok");
    assert_eq!(a.send("on shared"), "ok");
    notify.notify_one();
    assert_eq!(b.send("ended shared"), "ok");
    // Let the server read what the socket still held.
    let mut last = shared.trace.lock().unwrap().len();
    loop {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let now = shared.trace.lock().unwrap().len();
        if now == last {
            break;
        }
        last = now;
    }

    let trace = shared.trace.lock().unwrap();
    print_trace("shared", &trace);
    let sent: Vec<&Step> = trace.iter().filter(|step| step.channel.is_some()).collect();
    assert!(
        !sent.iter().any(|step| step.bytes == 5),
        "the waiting 5 bytes were not sent"
    );
    let total: usize = sent.iter().map(|step| step.bytes).sum();
    assert!(total < PASTE, "the paste did not complete: {total}");
    assert!(
        sent.iter().all(|step| step.bytes == 32768),
        "every input step is one 32 KiB part"
    );
}

// --- the child process ---

struct Live {
    input: input::Sender<ExecInput>,
    state: Arc<Mutex<LiveState>>,
}

#[derive(Default)]
struct LiveState {
    opened: bool,
    ended: bool,
}

struct Kept {
    base: Manifest,
    draft: String,
    revision: Revision,
}

struct Cluster {
    backend: KubeBackend,
    revision: Option<Revision>,
    live: Option<Live>,
    kept: Option<Kept>,
}

impl Cluster {
    fn new(address: &str, name: &str, store: Store) -> Self {
        let config = kube::Config::new(format!("http://{address}").parse().expect("address"));
        let client = kube::Client::try_from(config).expect("client");
        let cluster = ClusterId::new(format!("uid-{name}"));
        let endpoint = EndpointId::new(format!("sha256:{name}"));
        let backend = KubeBackend::with_identity(
            client,
            tokio::runtime::Handle::current(),
            cluster,
            endpoint,
            store,
            None,
        );
        Cluster {
            backend,
            revision: None,
            live: None,
            kept: None,
        }
    }

    async fn learn_revision(&mut self) {
        if self.revision.is_some() {
            return;
        }
        if let Access::Writable(revision) = self.backend.access().await {
            self.revision = Some(revision);
        }
    }

    fn open(&mut self, revision: Revision) {
        let (input, receiver) = input::channel(256);
        let events = self.backend.exec(exec_request(), revision, receiver);
        let state = Arc::new(Mutex::new(LiveState::default()));
        let watched = state.clone();
        tokio::spawn(async move {
            let mut events = events;
            while let Some(event) = events.next().await {
                match event {
                    ExecEvent::Opened => watched.lock().unwrap().opened = true,
                    ExecEvent::Ended(_) => {
                        watched.lock().unwrap().ended = true;
                        return;
                    }
                    ExecEvent::Output(_) => {}
                }
            }
            watched.lock().unwrap().ended = true;
        });
        self.live = Some(Live { input, state });
    }

    fn type_bytes(&mut self, n: usize) -> bool {
        let Some(live) = &mut self.live else {
            return false;
        };
        if live.state.lock().unwrap().ended {
            return false;
        }
        live.input.try_send(ExecInput::Bytes(vec![b'x'; n])).is_ok()
    }
}

struct State {
    process: String,
    shared: Cluster,
    control: Cluster,
}

impl State {
    async fn start(config: &ChildConfig) -> Self {
        let store = Store::new(&config.dir);
        let mut shared = Cluster::new(&config.shared, "shared", store.clone());
        let mut control = Cluster::new(&config.control, "control", store);
        shared.learn_revision().await;
        control.learn_revision().await;
        State {
            process: config.process.clone(),
            shared,
            control,
        }
    }

    fn cluster_mut(&mut self, name: &str) -> &mut Cluster {
        match name {
            "shared" => &mut self.shared,
            "control" => &mut self.control,
            other => panic!("unknown cluster {other}"),
        }
    }

    async fn run(&mut self, line: &str) -> &'static str {
        let mut parts = line.split_whitespace();
        let command = parts.next().unwrap_or("");
        match command {
            "open" => {
                let name = parts.next().unwrap_or("");
                let cluster = self.cluster_mut(name);
                cluster.learn_revision().await;
                let Some(revision) = cluster.revision.clone() else {
                    return "refused";
                };
                cluster.open(revision);
                "ok"
            }
            "type" => {
                let name = parts.next().unwrap_or("");
                let n: usize = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
                if self.cluster_mut(name).type_bytes(n) {
                    "ok"
                } else {
                    "refused"
                }
            }
            "opened" => {
                let name = parts.next().unwrap_or("");
                let cluster = self.cluster_mut(name);
                let Some(live) = &cluster.live else {
                    return "no";
                };
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    {
                        let state = live.state.lock().unwrap();
                        if state.opened {
                            return "yes";
                        }
                        if state.ended {
                            return "no";
                        }
                    }
                    if Instant::now() >= deadline {
                        return "late";
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
            "ended" => {
                let name = parts.next().unwrap_or("");
                let cluster = self.cluster_mut(name);
                let Some(live) = &cluster.live else {
                    return "ok";
                };
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    if live.state.lock().unwrap().ended {
                        return "ok";
                    }
                    if Instant::now() >= deadline {
                        return "late";
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
            "review" => {
                let name = parts.next().unwrap_or("");
                let process = self.process.clone();
                let cluster = self.cluster_mut(name);
                let object = object_for(&process);
                let Ok(base) = cluster.backend.manifest(object.clone()).await else {
                    return "refused";
                };
                let draft = base.text.replace("a: one", "a: two");
                match cluster
                    .backend
                    .dry_run(object, base.clone(), draft.clone())
                    .await
                {
                    Ok(Reviewed { revision, .. }) => {
                        cluster.kept = Some(Kept {
                            base,
                            draft,
                            revision,
                        });
                        "ok"
                    }
                    Err(_) => "refused",
                }
            }
            "apply" => {
                let name = parts.next().unwrap_or("");
                let process = self.process.clone();
                let cluster = self.cluster_mut(name);
                let Some(kept) = cluster.kept.as_ref() else {
                    return "refused";
                };
                let base = kept.base.clone();
                let draft = kept.draft.clone();
                let revision = kept.revision.clone();
                let object = object_for(&process);
                match cluster.backend.apply(object, base, draft, revision).await {
                    Ok(_) => "ok",
                    Err(_) => "refused",
                }
            }
            "on" => {
                let name = parts.next().unwrap_or("");
                let cluster = self.cluster_mut(name);
                if !cluster.backend.hold_read_only() {
                    return "refused";
                }
                match cluster.backend.save_read_only().await {
                    Ok(()) => "ok",
                    Err(_) => "refused",
                }
            }
            "off" => {
                let name = parts.next().unwrap_or("");
                let cluster = self.cluster_mut(name);
                let Access::ReadOnly(seen) = cluster.backend.access().await else {
                    return "refused";
                };
                match cluster.backend.turn_read_only_off(seen).await {
                    Ok(Access::Writable(_)) => "ok",
                    _ => "refused",
                }
            }
            _ => "refused",
        }
    }
}

fn object_for(process: &str) -> ObjectRef {
    let name = if process == "a" { "a" } else { "b" };
    ObjectRef {
        resource: Resource {
            group: String::new(),
            version: "v1".into(),
            kind: "ConfigMap".into(),
            singular: "configmap".into(),
            plural: "configmaps".into(),
            short_names: vec![],
            namespaced: true,
        },
        namespace: "ns".into(),
        name: name.into(),
        uid: format!("cm-{name}"),
    }
}

fn exec_request() -> ExecRequest {
    ExecRequest {
        pod: ObjectRef {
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
            name: "one".into(),
            uid: "u1".into(),
        },
        container: "app".into(),
    }
}

#[test]
fn child() {
    let Ok(raw) = std::env::var(CHILD_ENV) else {
        return;
    };
    let config: ChildConfig = serde_json::from_str(&raw).expect("child config");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let mut state = runtime.block_on(State::start(&config));
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.expect("command line");
        let answer = runtime.block_on(state.run(line.trim()));
        eprintln!("@{answer}");
        let _ = std::io::stderr().flush();
    }
}
