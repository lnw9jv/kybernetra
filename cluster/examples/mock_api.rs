//! Manual local HTTP Kubernetes API fixture runner for Step 4B.
//!
//! Run with:
//! `env -u KUBECONFIG cargo run --locked -p kybernetra-cluster --example mock_api`
//!
//! Stdin commands: `status`, `add`, `delete`, `offline`, `online`, `hold`,
//! `release`, `auth-ok`, `quit` (or EOF). For the M3.1 context `fixture-topology`:
//! `trace`, `deny-services`, `recreate-pod`, `hold-pod`, `release-pod`.

#[path = "../tests/support/http_fixture.rs"]
mod http_fixture;

use std::io::{self, BufRead, Write};

use http_fixture::Fixture;
use tokio::sync::mpsc;

#[tokio::main]
async fn main() -> io::Result<()> {
    let fixture = Fixture::start().await?;
    println!("{}", fixture.kubeconfig_path().display());
    println!(
        "commands: status | add | delete | offline | online | hold | release | auth-ok | quit\n\
         topology: trace | deny-services | recreate-pod | hold-pod | release-pod"
    );
    io::stdout().flush()?;

    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(cmd) => {
                    if tx.send(cmd).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    while let Some(raw) = rx.recv().await {
        match raw.trim() {
            "" => continue,
            "status" => println!("{}", fixture.status_report()),
            "add" => {
                if fixture.add_probe() {
                    println!("added m2-probe to fixture-a/payments");
                } else {
                    println!("m2-probe already present");
                }
            }
            "delete" => {
                if fixture.delete_probe() {
                    println!("deleted m2-probe from fixture-a/payments");
                } else {
                    println!("m2-probe not present");
                }
            }
            "offline" => {
                fixture.offline();
                println!("fixture-a set offline (watches cut, returning 503)");
            }
            "online" => {
                fixture.online();
                println!("fixture-a restored online");
            }
            "hold" => {
                let id = fixture.hold();
                println!("armed hold #{id} for next GET /api on fixture-a");
            }
            "release" => {
                if fixture.release() {
                    println!("released held GET /api on fixture-a");
                } else {
                    println!("no active held GET /api on fixture-a");
                }
            }
            "auth-ok" => {
                fixture.auth_ok();
                println!("enabled discovery and pods for fixture-unauthorized");
            }
            "trace" => {
                for line in fixture.topology_trace() {
                    println!("  {line}");
                }
            }
            "deny-services" => {
                fixture.deny_services();
                println!("fixture-topology now answers 403 to every Service request");
            }
            "recreate-pod" => println!(
                "checkout Pod replaced; new uid {} (same name)",
                fixture.recreate_pod()
            ),
            "hold-pod" => {
                fixture.hold_pod_get();
                println!("armed: the next GET of the checkout Pod waits");
            }
            "release-pod" => {
                if fixture.release_pod_get() {
                    println!("released the held Pod GET");
                } else {
                    println!("no Pod GET is held");
                }
            }
            "quit" => break,
            other => println!(
                "unknown command: {other} (try: status, add, delete, offline, online, hold, release, auth-ok, trace, deny-services, recreate-pod, hold-pod, release-pod, quit)"
            ),
        }
        io::stdout().flush()?;
    }

    let path = fixture.kubeconfig_path().to_path_buf();
    fixture.shutdown();
    println!("stopped; removed {}", path.display());
    Ok(())
}
