//! Serves one case of the M6.0 performance baseline until stdin ends.
//!
//! `cargo run --release -p kybernetra-cluster --example baseline_api -- <case>`
//!
//! Prints `ready <kubeconfig>`, then one line for each command: `hold-last-page`,
//! `release`, `churn`, `renew-NN`, `status` or `quit`. `baseline_run` drives it.

#[path = "../tests/support/baseline_fixture.rs"]
mod baseline_fixture;

use std::io::{self, Write};
use std::sync::Arc;

use baseline_fixture::data::BaselineCase;
use baseline_fixture::{BaselineFixture, Fault};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};

fn say(line: impl std::fmt::Display) -> io::Result<()> {
    println!("{line}");
    io::stdout().flush()
}

#[tokio::main]
async fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let case = args.next().and_then(|name| BaselineCase::parse(&name));
    let case = case.ok_or_else(|| {
        io::Error::other("usage: baseline_api <one|all|discovery|one-varied|all-varied|refresh>")
    })?;
    let fault = match args.next().as_deref() {
        None => Fault::None,
        Some("stalled-churn") => Fault::StalledChurn,
        Some(other) => return Err(io::Error::other(format!("unknown fault {other}"))),
    };
    let fixture = Arc::new(BaselineFixture::start_with(case, fault).await?);
    say(format_args!(
        "ready {}",
        fixture.kubeconfig_path().display()
    ))?;

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        match line.trim() {
            "hold-last-page" => {
                fixture.hold_last_page();
                say("held")?;
            }
            "release" => {
                fixture.release();
                say("released")?;
            }
            // In the background: `status` tells how far it is.
            "churn" => {
                let fixture = fixture.clone();
                tokio::spawn(async move { fixture.run_churn().await });
                say("churning")?;
            }
            "status" => {
                let churn = fixture.churn();
                let bytes: usize = fixture.page_bytes().iter().sum();
                say(json!({
                    "pods": fixture.active_watches("pods"),
                    "deployments": fixture.active_watches("deployments"),
                    "pages": fixture.pages_served(),
                    "requests": fixture.requests().values().sum::<usize>(),
                    "unexpected": fixture.unexpected_routes(),
                    "bytes": bytes,
                    "sent": churn.sent,
                    "seconds": churn.elapsed.as_secs_f64(),
                    "churned": churn.done,
                    "failed": churn.failed,
                }))?;
            }
            "quit" => break,
            other => match other.strip_prefix("renew-").and_then(|n| n.parse().ok()) {
                Some(round) => match fixture.renew(round) {
                    Ok(()) => say("renewed")?,
                    Err(why) => say(format_args!("failed {why}"))?,
                },
                None => say(format_args!("unknown command {other}"))?,
            },
        }
    }
    Ok(()) // dropping the fixture removes its directory
}
