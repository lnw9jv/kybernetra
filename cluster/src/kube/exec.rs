//! A shell in a container, over a WebSocket. Kubernetes finds the Pod by name,
//! so its UID is checked before the shell opens and again after: a Pod recreated
//! under the same name is never typed into.

use std::convert::Infallible;
use std::time::Duration;

use ::kube::api::{Api, AttachParams, Request, Resource as _};
use ::kube::client::Connection;
use ::kube::{Client, Error};
use futures::channel::mpsc as input;
use futures::{SinkExt as _, StreamExt as _};
use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Status;
use k8s_openapi::serde_json::{self, json};
use kybernetra::cluster::Revision;
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput, ExecRequest};
use kybernetra::logs::LogEnd;
use kybernetra::session::Failure;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::classify;
use super::logs::{LIMIT, get, status_of};
use crate::policy::Policy;

/// `bash` where there is one.
const SHELL: [&str; 3] = [
    "sh",
    "-c",
    "command -v bash >/dev/null 2>&1 && exec bash; exec sh",
];
/// What the first byte of a frame says it is about, as the server defines it.
const INPUT: u8 = 0;
const OUTPUT: u8 = 1;
const STATUS: u8 = 3;
const RESIZE: u8 = 4;
/// A paste goes in parts, as kubectl sends it.
const MAX_FRAME: usize = 32 * 1024;
/// How often the connection shows a sign of life, and for how long there may be
/// none from the other side. As kubectl does it: some load balancers cut a
/// connection that was quiet for 50 seconds, and a network may die unnoticed.
const PING: Duration = Duration::from_secs(5);
const SILENCE: Duration = Duration::from_secs(60);
/// How often a terminal that is idle looks at the settings file, for a change
/// another process made.
const LOOK: Duration = Duration::from_secs(1);
const UPGRADE_TEXT: &str =
    "the server did not open a terminal connection; a proxy may be in the way";

/// Sends `Opened` and output, then exactly one `Ended`. Returns as soon as `tx`
/// closes, whatever it is waiting for, and closes the connection.
pub async fn run(
    client: Client,
    request: ExecRequest,
    revision: Revision,
    input: input::Receiver<ExecInput>,
    tx: mpsc::Sender<ExecEvent>,
    policy: Policy,
) {
    let end = tokio::select! {
        biased;
        _ = tx.closed() => return,
        access = policy.revoked(&revision, || tokio::time::sleep(LOOK)) => {
            ExecEnd::ReadOnly(access)
        }
        end = session(&client, &request, &revision, input, &tx, &policy) => end.unwrap_or_else(|end| end),
    };
    let _ = tx.send(ExecEvent::Ended(end)).await;
}

async fn session(
    client: &Client,
    request: &ExecRequest,
    revision: &Revision,
    input: input::Receiver<ExecInput>,
    tx: &mpsc::Sender<ExecEvent>,
    policy: &Policy,
) -> Result<ExecEnd, ExecEnd> {
    if let Err(access) = policy.still(revision) {
        return Err(ExecEnd::ReadOnly(access));
    }
    let ExecRequest { pod, container } = request;
    let api = Api::<Pod>::namespaced(client.clone(), &pod.namespace);
    let running = async || {
        let found = get(&api, pod).await.map_err(end_of)?;
        let state = status_of(&found, container).and_then(|status| status.state.as_ref());
        match state.and_then(|state| state.running.as_ref()) {
            Some(_) => Ok(()),
            None => Err(ExecEnd::NotRunning),
        }
    };
    running().await?;
    let params = AttachParams {
        container: Some(container.clone()),
        stdin: true,
        stdout: true,
        stderr: false, // a terminal has only one output
        tty: true,
        ..AttachParams::default()
    };
    let exec = Request::new(Pod::url_path(&(), Some(&pod.namespace)))
        .exec(&pod.name, SHELL, &params)
        .map_err(|_| {
            let text = "the terminal could not be asked for";
            ExecEnd::Failed(Failure::Unavailable(text.into()))
        })?;
    if let Err(access) = policy.still(revision) {
        return Err(ExecEnd::ReadOnly(access));
    }
    let connection = match tokio::time::timeout(LIMIT, client.connect(exec)).await {
        Ok(Ok(connection)) => connection,
        Ok(Err(err)) => {
            // It may have gone, or its container stopped, since it was read.
            running().await?;
            return Err(ExecEnd::Failed(match &err {
                Error::UpgradeConnection(_) => Failure::Unavailable(UPGRADE_TEXT.into()),
                _ => classify(
                    &err,
                    &format!(
                        "open a terminal in {}. Check get and create permissions on pods/exec",
                        pod.namespace
                    ),
                ),
            }));
        }
        Err(_) => {
            let text = "request timed out".into();
            return Err(ExecEnd::Failed(Failure::Disconnected(text)));
        }
    };
    // Nothing is sent or shown until the name is known to still mean this Pod.
    // Its shell may be over by now, which its own status tells better.
    get(&api, pod).await.map_err(end_of)?;
    if let Err(access) = policy.still(revision) {
        return Err(ExecEnd::ReadOnly(access));
    }
    if tx.send(ExecEvent::Opened).await.is_err() {
        return Ok(ExecEnd::Lost); // nobody is listening any more
    }
    let mut typed = false;
    match relay(connection, input, &mut typed, tx, policy, revision).await? {
        Some(status) => Ok(exit(&status, typed)),
        // The connection ended without a word. Perhaps the Pod knows why.
        None => {
            running().await?;
            Ok(ExecEnd::Lost)
        }
    }
}

/// Passes output and input on until the connection ends, and returns what the
/// server said last. Fails when the other side has gone silent.
///
/// kube's own `AttachedProcess` does not read while it waits to send, so a large
/// paste into a program that prints but does not read would stop both for good.
async fn relay(
    connection: Connection,
    mut input: input::Receiver<ExecInput>,
    typed: &mut bool,
    tx: &mpsc::Sender<ExecEvent>,
    policy: &Policy,
    revision: &Revision,
) -> Result<Option<Status>, ExecEnd> {
    let (mut to, mut from) = connection.into_stream().split();
    let reading = async {
        loop {
            let message = match tokio::time::timeout(SILENCE, from.next()).await {
                Ok(Some(Ok(message))) => message,
                Ok(_) => return Ok(None),
                // Asking for the Pod would only wait as long again.
                Err(_) => return Err(ExecEnd::Lost),
            };
            let Message::Binary(frame) = message else {
                continue; // the answer to a ping
            };
            match frame.split_first() {
                Some((&OUTPUT, bytes)) if !bytes.is_empty() => {
                    let output = ExecEvent::Output(bytes.to_vec());
                    if tx.send(output).await.is_err() {
                        return Ok(None); // nobody is listening any more
                    }
                }
                Some((&STATUS, bytes)) => return Ok(serde_json::from_slice(bytes).ok()),
                _ => {}
            }
        }
    };
    let writing = async {
        let mut ping = tokio::time::interval(PING);
        loop {
            let input = tokio::select! {
                Some(input) = input.next() => input,
                _ = ping.tick() => {
                    to.send(Message::Ping(Default::default())).await.map_err(|_| None)?;
                    continue;
                }
            };
            match input {
                ExecInput::Bytes(bytes) => {
                    *typed = true;
                    for part in bytes.chunks(MAX_FRAME) {
                        if let Err(access) = policy.still(revision) {
                            return Err(Some(ExecEnd::ReadOnly(access)));
                        }
                        to.send(frame(INPUT, part)).await.map_err(|_| None)?;
                    }
                }
                ExecInput::Resize { columns, rows } => {
                    if let Err(access) = policy.still(revision) {
                        return Err(Some(ExecEnd::ReadOnly(access)));
                    }
                    let size = json!({"Width": columns, "Height": rows}).to_string();
                    to.send(frame(RESIZE, size.as_bytes()))
                        .await
                        .map_err(|_| None)?;
                }
            }
        }
    };
    let writing = async {
        // Only the other side tells the end, and why.
        let result: Result<Infallible, Option<ExecEnd>> = writing.await;
        match result {
            Err(Some(end)) => Err(end),
            _ => std::future::pending().await,
        }
    };
    tokio::select! {
        status = reading => status,
        end = writing => end,
    }
}

fn frame(channel: u8, bytes: &[u8]) -> Message {
    Message::binary([&[channel], bytes].concat())
}

/// What a status on the connection says. Its text is never shown.
fn exit(status: &Status, typed: bool) -> ExecEnd {
    if status.status.as_deref() == Some("Success") {
        return ExecEnd::Exited(0);
    }
    let causes = status.details.iter().flat_map(|details| &details.causes);
    let code = causes
        .flatten()
        .filter(|cause| cause.reason.as_deref() == Some("ExitCode"))
        .find_map(|cause| cause.message.as_ref()?.parse().ok());
    let message = status.message.as_deref().unwrap_or_default();
    match code {
        // How some runtimes report a missing `sh`. A shell also passes these on
        // from its last command, but then something was typed.
        Some(126 | 127) if !typed => ExecEnd::NoShell,
        Some(code) => ExecEnd::Exited(code),
        // How others do.
        None if ["executable file not found", "no such file or directory"]
            .iter()
            .any(|text| message.contains(text)) =>
        {
            ExecEnd::NoShell
        }
        None => ExecEnd::Lost,
    }
}

/// Why a Pod could not be read, or is not the one asked for.
fn end_of(end: LogEnd) -> ExecEnd {
    match end {
        LogEnd::Gone => ExecEnd::Gone,
        LogEnd::Replaced => ExecEnd::Replaced,
        LogEnd::Failed(failure) => ExecEnd::Failed(failure),
        // Ends of a log, which reading a Pod never gives.
        LogEnd::Finished | LogEnd::Stopped | LogEnd::Interrupted | LogEnd::Restarted => {
            ExecEnd::NotRunning
        }
    }
}
