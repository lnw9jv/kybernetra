//! Measures the native app for the M6.0 performance baseline. `baseline_run`
//! drives it; see `docs/decisions/performance-baseline.md`.
//!
//! `baseline_app <kubeconfig of baseline_api> <one|all|discovery>`
//!
//! Speaks as `baseline_backend` does, and tells what its window did as well.

#[path = "../../cluster/tests/support/baseline_data.rs"]
mod baseline_data;

use std::cell::Cell;
use std::io::{self, BufRead as _, Write as _};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use baseline_data::{BaselineCase, churn_is_over, validate_kinds, validate_pods};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::{AnyWindowHandle, App, AppContext as _, AsyncApp, Entity, QuitMode, px, size};
use kybernetra::catalog::Resource;
use kybernetra::navigation::Scope;
use kybernetra::session::{CatalogState, ListState};
use kybernetra_app::shell::Shell;
use kybernetra_cluster::kube::baseline::{Point, RECORDER};
use kybernetra_cluster::kube::{self, Io};
use serde_json::json;

const WIDTH: f32 = 1100.;
const HEIGHT: f32 = 760.;

fn say(line: impl std::fmt::Display) {
    println!("{line}");
    io::stdout().flush().expect("someone listens");
}

fn give_up(why: impl std::fmt::Display) -> ! {
    say(format_args!("failed {why}"));
    std::process::exit(1)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().unwrap_or_else(|| give_up("which kubeconfig?"));
    let case = args.next().and_then(|name| BaselineCase::parse(&name));
    let case = case.unwrap_or_else(|| give_up("the case is one, all or discovery"));
    let io = Arc::new(Io::new().unwrap_or_else(|error| give_up(error)));
    // The fixture alone: neither the demo contexts nor `$KUBECONFIG`.
    let contexts = kube::from_paths(vec![path.into()], &io).ok().flatten();
    let (entries, connector) = contexts.unwrap_or_else(|| give_up("no kubeconfig"));

    let (tx, commands) = unbounded();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            let _ = tx.unbounded_send(line);
        }
        // Whoever drove this is gone, whatever is being waited for.
        std::process::exit(1);
    });

    gpui_kit::application()
        .with_assets(kybernetra_app::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            kybernetra_app::init(cx);
            kybernetra_app::shutdown_on_quit(io, cx);
            let hidden = Rc::new(Cell::new(false));
            let seen = hidden.clone();
            let window = kybernetra_app::chrome::open_window(cx, |window, cx| {
                window
                    .observe_window_visibility(move |visibility, _, _| {
                        seen.set(seen.get() || !visibility.is_visible());
                    })
                    .detach();
                cx.new(|cx| Shell::new(window, cx, entries, Arc::new(connector)))
            });
            cx.activate(true);
            cx.spawn(async move |cx| {
                let opened = window.await;
                let (window, shell) = opened.unwrap_or_else(|error| give_up(error));
                let mut driver = Driver {
                    cx: cx.clone(),
                    window,
                    shell,
                    commands,
                    hidden,
                    case,
                };
                if let Err(why) = driver.measure().await {
                    give_up(why);
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

struct Driver {
    cx: AsyncApp,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    commands: UnboundedReceiver<String>,
    /// Since `ready`: a hidden window draws nothing, so its times are not ones.
    hidden: Rc<Cell<bool>>,
    case: BaselineCase,
}

impl Driver {
    fn shell<R>(&mut self, look: impl FnOnce(&Shell) -> R) -> R {
        self.shell.read_with(&self.cx, |shell, _| look(shell))
    }

    fn drive(
        &mut self,
        act: impl FnOnce(&mut Shell, &mut gpui_kit::Window, &mut gpui_kit::Context<Shell>),
    ) -> Result<(), String> {
        let shell = self.shell.clone();
        self.window
            .update(&mut self.cx, |_, window, cx| {
                shell.update(cx, |shell, cx| act(shell, window, cx));
            })
            .map_err(|error| error.to_string())
    }

    /// Looks every 10 ms. The times are taken where things happen, not here, and
    /// nothing looks while the processor is measured.
    async fn until(&mut self, done: impl Fn(&Shell) -> bool) -> Result<(), String> {
        while !self.shell(&done) {
            self.shell(
                |shell| match (shell.session().catalog(), shell.session().list()) {
                    (CatalogState::Failed(failure), _) | (_, ListState::Failed(failure)) => {
                        Err(format!("{failure:?}"))
                    }
                    (_, ListState::Disconnected { reason, .. }) => Err(reason.clone()),
                    _ => Ok(()),
                },
            )?;
            if self.hidden.get() {
                return Err("the window was hidden".into());
            }
            self.pause().await;
        }
        Ok(())
    }

    async fn pause(&self) {
        let timer = self
            .cx
            .background_executor()
            .timer(Duration::from_millis(10));
        timer.await;
    }

    async fn deployments(&mut self) -> Result<(), String> {
        self.until(|shell| {
            let rows = matches!(shell.session().list(), ListState::Ready(rows) if rows.len() == 3);
            rows && shell
                .navigation()
                .is_some_and(|nav| nav.selected.plural == "deployments")
        })
        .await
    }

    fn kind(&mut self, plural: &str) -> Result<Resource, String> {
        self.shell(|shell| match shell.session().catalog() {
            CatalogState::Ready(kinds) => kinds.iter().find(|kind| kind.plural == plural).cloned(),
            _ => None,
        })
        .ok_or(format!("no {plural}"))
    }

    fn validate(&mut self) -> Result<(), String> {
        let case = self.case;
        self.shell(|shell| validate_pods(case, shell.session().rows()))
    }

    /// Gives the window its size and waits until it is in front.
    async fn settle_window(&mut self) -> Result<f32, String> {
        let wanted = size(px(WIDTH), px(HEIGHT));
        self.drive(|_, window, _| {
            window.resize(wanted);
            window.activate_window();
        })?;
        for _ in 0..500 {
            let (fits, scale) = self
                .window
                .update(&mut self.cx, |_, window, _| {
                    let fits = window.viewport_size() == wanted;
                    (
                        fits && window.visibility().is_visible(),
                        window.scale_factor(),
                    )
                })
                .map_err(|error| error.to_string())?;
            if fits {
                self.hidden.set(false);
                return Ok(scale);
            }
            self.pause().await;
        }
        Err("the window did not come up in its size".into())
    }

    async fn measure(&mut self) -> Result<(), String> {
        let scale = self.settle_window().await?;
        let discovery = self.case == BaselineCase::Discovery;
        if !discovery {
            self.drive(|shell, window, cx| shell.choose_context(0, window, cx))?;
            self.deployments().await?;
            if self.case == BaselineCase::All {
                self.drive(|shell, window, cx| shell.choose_scope(Scope::All, window, cx))?;
                self.deployments().await?;
            }
        }
        say("ready");
        if self.commands.next().await.as_deref() != Some("start") {
            return Err("not started".into());
        }
        let points: &[_] = if discovery {
            &[Point::Catalog]
        } else {
            &[
                Point::FirstResponse,
                Point::CompleteList,
                Point::SnapshotReady,
                Point::FirstRender,
            ]
        };
        let last = points[points.len() - 1];
        let kinds = if discovery {
            None
        } else {
            Some([self.kind("pods")?, self.kind("deployments")?])
        };
        let run = RECORDER.begin();
        match &kinds {
            None => self.drive(|shell, window, cx| shell.choose_context(0, window, cx))?,
            Some([pods, _]) => self.drive(|shell, _, cx| shell.select(pods.clone(), cx))?,
        }
        self.until(|_| RECORDER.has(run, last)).await?;
        let times = RECORDER.finish(run, points)?;
        if discovery {
            self.shell(|shell| match shell.session().catalog() {
                CatalogState::Ready(kinds) => validate_kinds(kinds, shell.session().skipped()),
                _ => Err("no catalog".into()),
            })?;
        } else {
            self.validate()?;
        }
        say("loaded");

        let seen = |shell: &Shell| (shell.baseline().snapshots(), shell.baseline().frames());
        let (mut before, mut churn) = (self.shell(seen), (0, 0));
        let mut on_pods = true;
        loop {
            let command = self.commands.next().await;
            match (command.as_deref(), &kinds) {
                // What was drawn since the load is not of the churn.
                (Some("churn-start"), Some(_)) => {
                    before = self.shell(seen);
                    say("counting");
                }
                (Some("churn-complete"), Some(_)) => {
                    self.until(|shell| churn_is_over(shell.session().rows()))
                        .await?;
                    self.validate()?;
                    let after = self.shell(seen);
                    churn = (after.0 - before.0, after.1 - before.1);
                    say("settled");
                }
                (Some("switch"), Some([pods, deployments])) => {
                    on_pods = !on_pods;
                    let kind = if on_pods { pods } else { deployments }.clone();
                    self.drive(|shell, _, cx| shell.select(kind, cx))?;
                    if on_pods {
                        self.until(|shell| matches!(shell.session().list(), ListState::Ready(_)))
                            .await?;
                        self.validate()?;
                    } else {
                        self.deployments().await?;
                    }
                    say("switched");
                }
                (Some("quit"), _) => break,
                (command, _) => return Err(format!("unexpected command {command:?}")),
            }
        }
        let ms: Vec<_> = times
            .iter()
            .map(|time| time.as_secs_f64() * 1_000.)
            .collect();
        let mut result = json!({
            "hidden": self.hidden.get(),
            "scale": scale,
            "width": WIDTH,
            "height": HEIGHT,
        });
        if discovery {
            result["discovery_ms"] = ms[0].into();
        } else {
            for (name, ms) in [
                "first_response_ms",
                "complete_list_ms",
                "snapshot_ready_ms",
                "first_render_ms",
            ]
            .into_iter()
            .zip(ms)
            {
                result[name] = ms.into();
            }
            result["snapshots"] = churn.0.into();
            result["frames"] = churn.1.into();
        }
        say(format_args!("done {result}"));
        Ok(())
    }
}
