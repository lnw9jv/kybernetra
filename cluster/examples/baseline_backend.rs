//! Measures the Kubernetes path of the M6.0 performance baseline, without an app.
//! `baseline_run` drives it; see `docs/decisions/performance-baseline.md`.
//!
//! `baseline_backend <kubeconfig of baseline_api> <one|all>`
//!
//! Says `ready`, `loaded`, `counting`, `settled`, `switched` and `done <results>`,
//! or `failed <why>`. Takes `start`, `churn-start`, `churn-complete`, `switch` and
//! `quit`; the end of stdin ends it too.

#[path = "../tests/support/baseline_data.rs"]
mod baseline_data;

use std::io::{self, Write};

use baseline_data::{BaselineCase, churn_is_over, validate_pods};
use futures::StreamExt as _;
use kybernetra::catalog::Resource;
use kybernetra::session::{Row, WatchUpdate};
use kybernetra_cluster::Connector as _;
use kybernetra_cluster::kube::baseline::{Point, RECORDER};
use kybernetra_cluster::kube::{self, Io};
use kybernetra_cluster::settings::Store;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};

fn say(line: impl std::fmt::Display) {
    println!("{line}");
    io::stdout().flush().expect("someone listens");
}

#[tokio::main]
async fn main() {
    if let Err(why) = measure().await {
        say(format_args!("failed {why}"));
        std::process::exit(1);
    }
}

fn rows(update: Option<WatchUpdate>) -> Result<Vec<Row>, String> {
    match update {
        Some(WatchUpdate::Snapshot(rows)) => Ok(rows),
        Some(WatchUpdate::Failed(failure)) => Err(format!("{failure:?}")),
        _ => Err("the watch ended".into()),
    }
}

async fn measure() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let path = args.next().ok_or("which kubeconfig?")?;
    let case = args.next().and_then(|name| BaselineCase::parse(&name));
    // A refresh is a key pressed in the app.
    let skip = [BaselineCase::Discovery, BaselineCase::Refresh];
    let case = case.filter(|case| !skip.contains(case));
    let case = case.ok_or("the case is one or all")?;

    let io = Io::new().map_err(|error| error.to_string())?;
    let contexts = kube::from_paths(vec![path.into()], &io);
    let (entries, connector) = contexts.ok().flatten().ok_or("no kubeconfig")?;
    let backend = connector.connect(&entries[0], Store::temp()).await;
    let backend = backend.map_err(|failure| format!("{failure:?}"))?;
    let found = backend.discover().await;
    let found = found.map_err(|failure| format!("{failure:?}"))?.resources;
    let kind = |plural: &str| -> Result<Resource, String> {
        let kind = found.iter().find(|kind| kind.plural == plural);
        kind.cloned().ok_or(format!("no {plural}"))
    };
    let kinds = [kind("pods")?, kind("deployments")?];
    let namespace = (case == BaselineCase::One).then_some("ns-000");
    let watch = |deployments: bool| backend.watch(&kinds[usize::from(deployments)], namespace);

    let mut commands = BufReader::new(tokio::io::stdin()).lines();
    say("ready");
    match commands.next_line().await {
        Ok(Some(line)) if line == "start" => {}
        _ => return Err("not started".into()),
    }
    let run = RECORDER.begin();
    let mut updates = watch(false);
    let mut shown = rows(updates.next().await)?;
    RECORDER.mark(run, Point::SnapshotReady);
    let points = [
        Point::FirstResponse,
        Point::CompleteList,
        Point::SnapshotReady,
    ];
    let times = RECORDER.finish(run, &points)?;
    validate_pods(case, &shown)?;
    say("loaded");

    let (mut snapshots, mut settling, mut deployments) = (0, false, false);
    loop {
        if settling && churn_is_over(&shown) {
            settling = false;
            validate_pods(case, &shown)?;
            say("settled");
        }
        tokio::select! {
            update = updates.next() => {
                shown = rows(update)?;
                snapshots += 1;
            }
            line = commands.next_line() => match line.ok().flatten().as_deref() {
                // What came since the load is not of the churn.
                Some("churn-start") => {
                    snapshots = 0;
                    say("counting");
                }
                Some("churn-complete") => settling = true,
                Some("switch") => {
                    deployments = !deployments;
                    // The old stream closes before the new one opens, as in the app.
                    drop(updates);
                    updates = watch(deployments);
                    shown = rows(updates.next().await)?;
                    if deployments {
                        (shown.len() == 3).then_some(()).ok_or("not all Deployments")?;
                    } else {
                        validate_pods(case, &shown)?;
                    }
                    say("switched");
                }
                Some("quit") => break,
                Some(other) => return Err(format!("unknown command {other}")),
                None => return Err("nobody drives".into()),
            },
        }
    }
    let ms = |ix: usize| times[ix].as_secs_f64() * 1_000.;
    say(format_args!(
        "done {}",
        json!({
            "first_response_ms": ms(0),
            "complete_list_ms": ms(1),
            "snapshot_ready_ms": ms(2),
            "snapshots": snapshots,
        })
    ));
    drop(updates);
    io.shutdown();
    Ok(())
}
