//! Runs the M6.0 performance baseline and prints its tables as Markdown.
//! macOS only: it reads `ps`, `sysctl` and `/usr/bin/time -l`.
//!
//! `cargo run --locked --release -p kybernetra-cluster --features baseline
//! --example baseline_run -- [--self-check | --preliminary] [<client>/<case>..]`
//!
//! Without a series it runs all of [`SERIES`]. `app/one-varied` and `app/all-varied`,
//! which type into the search field, and `app/refresh`, which reads the list again and
//! again, have to be named.
//! `--preliminary` takes one sample of each, from uncommitted sources too, and says
//! so. `--self-check` breaks samples on purpose. Metrics and results are in
//! `docs/decisions/performance-baseline.md`.

#[path = "../tests/support/baseline_data.rs"]
mod baseline_data;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use baseline_data::{BaselineCase, REFRESHES, REVISION};
use serde_json::Value;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::{sleep, timeout};

const SERIES: &[&str] = &["app/one", "backend/all", "app/all", "app/discovery"];
const SAMPLES: usize = 5;
/// What is typed while: with or without a sort, with or without changes.
const TYPING: [&str; 4] = [
    "type-plain-idle",
    "type-sorted-idle",
    "type-plain-churn",
    "type-sorted-churn",
];
/// How many keys each of them is.
const KEYS: usize = 60;
/// A key is answered in time within this.
const KEY_LIMIT_MS: f64 = 100.;
const CLIENT_LIMIT: Duration = Duration::from_secs(120);
const CPU_WINDOW: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(2);
const CYCLES: usize = 10;
/// Refreshes that are timed, and after them ones whose memory is looked at, which
/// disturbs their time.
const TIMED: usize = 20;
const LOOKED_AT: usize = REFRESHES - TIMED;
/// The fewest looks that say anything of one refresh.
const LOOKS: usize = 5;
const PROXIES: [&str; 6] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
];

/// Where the two stalls have to be caught: one that ran out of time earlier did
/// not test them. The fixture stops after half of the changes.
const LIST_STALLED: &str = "with 99 of 100 pages";
const CHURN_STALLED: &str = "after 500 of 1000 changes";

type Metrics = Vec<(String, f64)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Client {
    App,
    Backend,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Series {
    client: Client,
    case: BaselineCase,
}

impl Series {
    fn parse(name: &str) -> Result<Self, String> {
        let parts = name.split_once('/').and_then(|(client, case)| {
            let client = match client {
                "app" => Client::App,
                "backend" => Client::Backend,
                _ => return None,
            };
            Some((client, BaselineCase::parse(case)?))
        });
        match parts {
            None => Err(format!("no series {name}")),
            Some((Client::Backend, case))
                if matches!(case, BaselineCase::Discovery | BaselineCase::Refresh)
                    || case.is_varied() =>
            {
                Err(format!("no series {name}"))
            }
            Some((client, case)) => Ok(Self { client, case }),
        }
    }

    fn name(self) -> String {
        let client = match self.client {
            Client::App => "app",
            Client::Backend => "backend",
        };
        format!("{client}/{}", self.case.name())
    }
}

/// What a sample of the self-check breaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    None,
    FixtureDies,
    ListStalls,
    ChurnStalls,
    Malformed,
}

/// A process in a group of its own, so that all of it can be ended, and a Ctrl-C
/// in the terminal reaches only the runner, which then cleans up.
struct Proc {
    child: Child,
    group: u32,
    input: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Proc {
    fn start(command: &mut Command, dir: &Path) -> Result<Self, String> {
        for name in PROXIES.iter().chain(&["KUBECONFIG"]) {
            command.env_remove(name);
        }
        let child = command
            .env("TMPDIR", dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn();
        let mut child = child.map_err(|error| format!("could not start: {error}"))?;
        Ok(Self {
            group: child.id().expect("just started"),
            input: child.stdin.take().expect("piped"),
            lines: BufReader::new(child.stdout.take().expect("piped")).lines(),
            child,
        })
    }

    async fn line(&mut self) -> Result<String, String> {
        let line = self.lines.next_line().await;
        let line = line.map_err(|error| error.to_string())?;
        let line = line.ok_or("a process ended early")?;
        match line.strip_prefix("failed ") {
            Some(why) => Err(why.into()),
            None => Ok(line),
        }
    }

    async fn expect(&mut self, wanted: &str) -> Result<(), String> {
        match self.line().await? {
            line if line == wanted => Ok(()),
            line => Err(format!("{line:?} instead of {wanted:?}")),
        }
    }

    async fn send(&mut self, command: &str) -> Result<(), String> {
        let line = format!("{command}\n");
        let sent = self.input.write_all(line.as_bytes()).await;
        sent.map_err(|_| format!("nobody took {command:?}"))
    }

    async fn ask(&mut self, command: &str, answer: &str) -> Result<(), String> {
        self.send(command).await?;
        self.expect(answer).await
    }

    async fn status(&mut self) -> Result<Value, String> {
        self.send("status").await?;
        let line = self.line().await?;
        serde_json::from_str(&line).map_err(|error| format!("status: {error}"))
    }

    async fn quit(&mut self) -> Result<(), String> {
        self.send("quit").await
    }

    async fn ended(&mut self) -> Result<(), String> {
        let status = self.child.wait().await.map_err(|error| error.to_string())?;
        status
            .success()
            .then_some(())
            .ok_or(format!("a process ended with {status}"))
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        // `time` does not take its client along when it is killed.
        let _ = std::process::Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{}", self.group)])
            .stderr(Stdio::null())
            .status();
    }
}

async fn output(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program).args(args).output().await;
    let output = output.map_err(|error| format!("{program}: {error}"))?;
    if !output.status.success() {
        return Err(format!("{program} {args:?} failed"));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

async fn rss_kib(pid: &str) -> Result<f64, String> {
    let text = output("/bin/ps", &["-o", "rss=", "-p", pid]).await?;
    text.trim().parse().map_err(|_| format!("rss {text:?}"))
}

/// `ps` prints minutes, which may pass 60, and seconds to a hundredth.
fn cpu_seconds(text: &str) -> Option<f64> {
    let mut parts = text.trim().split(':').map(|part| part.parse::<f64>().ok());
    parts.try_fold(0., |sum, part| Some(sum * 60. + part?))
}

/// Percent of one core over one window.
async fn cpu_percent(pid: &str) -> Result<f64, String> {
    let used = async || {
        let text = output("/bin/ps", &["-o", "cputime=", "-p", pid]).await?;
        cpu_seconds(&text).ok_or(format!("cputime {text:?}"))
    };
    let (before, start) = (used().await?, Instant::now());
    sleep(CPU_WINDOW).await;
    let elapsed = start.elapsed().as_secs_f64();
    Ok((used().await? - before) / elapsed * 100.)
}

fn number(value: &Value, name: &str) -> Result<f64, String> {
    let number = value[name].as_f64().filter(|number| *number >= 0.);
    number.ok_or(format!("no valid {name}"))
}

/// What `done` told, in the order the marks have to come.
fn times(series: Series, done: &str) -> Result<(Value, Metrics), String> {
    let done = done.strip_prefix("done ").ok_or("no result")?;
    let done: Value = serde_json::from_str(done).map_err(|error| format!("malformed: {error}"))?;
    let names: &[_] = match series {
        Series {
            case: BaselineCase::Discovery,
            ..
        } => &["discovery_ms"],
        Series {
            client: Client::App,
            ..
        } => &[
            "first_response_ms",
            "complete_list_ms",
            "snapshot_ready_ms",
            "first_render_ms",
        ],
        _ => &["first_response_ms", "complete_list_ms", "snapshot_ready_ms"],
    };
    let times = names
        .iter()
        .map(|name| Ok((name.to_string(), number(&done, name)?)))
        .collect::<Result<Metrics, String>>()?;
    if !times.is_sorted_by(|a, b| a.1 <= b.1) {
        return Err("the marks are out of order".into());
    }
    if series.client == Client::App && done["hidden"] != Value::Bool(false) {
        return Err("the window was hidden".into());
    }
    Ok((done, times))
}

/// Every key of [`TYPING`], under its name. One that was not painted before the next
/// is infinitely late.
fn keys(done: &Value) -> Result<Metrics, String> {
    let mut keys = Vec::new();
    for name in TYPING {
        let times = done["typing"][name]
            .as_array()
            .ok_or(format!("no {name}"))?;
        if times.len() != KEYS {
            return Err(format!("{} keys of {name} instead of {KEYS}", times.len()));
        }
        for time in times {
            let ms = match time {
                Value::Null => f64::INFINITY,
                time => time.as_f64().ok_or(format!("malformed {name}"))?,
            };
            keys.push((name.to_string(), ms));
        }
    }
    Ok(keys)
}

/// Old streams have to close: waits for exactly these watches.
async fn watches(api: &mut Proc, pods: u64, deployments: u64) -> Result<Value, String> {
    let mut last = Value::Null;
    for _ in 0..40 {
        last = api.status().await?;
        if last["pods"] == pods && last["deployments"] == deployments {
            return Ok(last);
        }
        sleep(Duration::from_millis(50)).await;
    }
    Err(format!(
        "{} Pod and {} Deployment watches instead of {pods} and {deployments}",
        last["pods"], last["deployments"]
    ))
}

/// Waits until every change was sent, and says how many a second there were.
async fn churned(api: &mut Proc, step: &mut String) -> Result<f64, String> {
    let status = loop {
        let status = api.status().await?;
        if !status["failed"].is_null() {
            return Err(format!("the changes failed: {}", status["failed"]));
        }
        *step = format!("after {} of 1000 changes", status["sent"]);
        if status["churned"] == true {
            break status;
        }
        sleep(Duration::from_millis(50)).await;
    };
    let rate = number(&status, "sent")? / number(&status, "seconds")?;
    if status["sent"] != 1_000 || !(95. ..=105.).contains(&rate) {
        return Err(format!("{} changes, {rate:.1} a second", status["sent"]));
    }
    Ok(rate)
}

/// One refresh is every page once and one watch, in place of the one before, and
/// nothing more while the client rests after it. `first` is from before the first of
/// them, so that no request falls between two rounds.
async fn refreshed(api: &mut Proc, first: &Value, round: usize) -> Result<(), String> {
    let pages = number(first, "pages")? + 100. * round as f64;
    let requests = number(first, "requests")? + 101. * round as f64;
    let as_wanted = |now: &Value| {
        now["pods"] == 1
            && now["deployments"] == 0
            && now["pages"].as_f64() == Some(pages)
            && now["requests"].as_f64() == Some(requests)
    };
    let mut last = Value::Null;
    for _ in 0..40 {
        last = api.status().await?;
        if as_wanted(&last) {
            sleep(IDLE).await;
            let rested = api.status().await?;
            return as_wanted(&rested)
                .then_some(())
                .ok_or(format!("at rest after a refresh: {rested}"));
        }
        sleep(Duration::from_millis(50)).await;
    }
    Err(format!("after a refresh: {last}"))
}

/// One refresh, what the client had before it, and what it had at every look until
/// it answered.
async fn looked_at(client: &mut Proc, pid: &str, round: usize) -> Result<(f64, Vec<f64>), String> {
    let before = rss_kib(pid).await?;
    client.send(&format!("refresh-{round:02}")).await?;
    let mut looks = Vec::new();
    let answer = client.expect("refreshed");
    tokio::pin!(answer);
    loop {
        match timeout(Duration::from_millis(20), &mut answer).await {
            Ok(answer) => break answer?,
            Err(_) => looks.push(rss_kib(pid).await?),
        }
    }
    Ok((before, looks))
}

/// Of the refreshes that were looked at, the one with the median rise: what there was
/// before it, the most that was seen, and the difference.
fn median_rise(rounds: &[(f64, Vec<f64>)]) -> Result<(f64, f64, f64), String> {
    let mut rises = Vec::new();
    for (before, looks) in rounds {
        if looks.len() < LOOKS {
            return Err(format!("only {} looks at a refresh", looks.len()));
        }
        let peak = looks.iter().copied().fold(0., f64::max);
        rises.push((*before, peak, peak - before));
    }
    rises.sort_by(|a, b| a.2.total_cmp(&b.2));
    let middle = rises.get(rises.len() / 2).copied();
    middle.ok_or("no refresh was looked at".into())
}

/// The times the client took of the timed refreshes.
fn refresh_times(done: &Value) -> Result<Metrics, String> {
    let times = done["refresh_ms"].as_array();
    let times = times.filter(|times| times.len() == TIMED + LOOKED_AT);
    let times = times.ok_or("not every refresh was timed")?;
    let timed = times.iter().take(TIMED).enumerate();
    timed
        .map(|(ix, ms)| {
            let ms = ms.as_f64().ok_or("malformed refresh_ms")?;
            Ok((format!("refresh_{:02}_ms", ix + 1), ms))
        })
        .collect()
}

/// Waits for a killed group to go. Only the answer that there is none is one: a
/// `pgrep` that failed has not looked.
async fn nothing_left(group: u32) -> Result<(), String> {
    for _ in 0..40 {
        let found = Command::new("/usr/bin/pgrep")
            .args(["-g", &group.to_string()])
            .stdout(Stdio::null())
            .status()
            .await;
        match found.map_err(|error| format!("pgrep: {error}"))?.code() {
            Some(1) => return Ok(()),
            Some(0) => sleep(Duration::from_millis(50)).await,
            _ => return Err(format!("pgrep could not look for group {group}")),
        }
    }
    Err(format!("processes of group {group} are left"))
}

/// Why a sample ended. The outer error is that something of it stayed, which must
/// never pass for the inner one, that the sample was rejected.
type Outcome = Result<Result<Metrics, String>, String>;

fn too_late(limit: Duration, step: &str) -> String {
    format!("no end within {limit:?}, stopped {step}")
}

/// Whether a broken sample was rejected for the reason it was broken, and cleaned up.
fn rejected(outcome: Outcome, wanted: &str) -> Result<String, String> {
    match outcome {
        Ok(Err(why)) if why.contains(wanted) => Ok(why),
        other => Err(format!("{other:?} instead of {wanted:?}")),
    }
}

struct Runner {
    examples: PathBuf,
    /// Everything the processes write is in here.
    dir: TempDir,
}

impl Runner {
    /// One fresh fixture and one fresh client. Whatever way it ends, nothing of
    /// either stays; if something does, that is the outer error.
    async fn sample(&self, series: Series, fault: Fault, limit: Duration) -> Outcome {
        let dir = tempfile::Builder::new().tempdir_in(self.dir.path());
        let dir = dir.map_err(|error| error.to_string())?;
        let mut groups = Vec::new();
        let run = self.measure(series, fault, dir.path(), &mut groups, limit);
        let result = run.await;
        for group in groups {
            let left = nothing_left(group).await;
            left.map_err(|left| format!("{left} ({result:?})"))?;
        }
        // A killed fixture cannot remove its files; one that quit has to.
        if result.is_ok() {
            let left = std::fs::read_dir(dir.path()).map_err(|error| error.to_string())?;
            let left = left.flatten().map(|file| file.file_name());
            let left: Vec<_> = left.filter(|name| name != "time").collect();
            if !left.is_empty() {
                return Err(format!("files are left: {left:?}"));
            }
        }
        let path = dir.path().to_owned();
        dir.close().map_err(|error| error.to_string())?;
        (!path.exists())
            .then_some(())
            .ok_or("the directory is left")?;
        Ok(result)
    }

    async fn measure(
        &self,
        series: Series,
        fault: Fault,
        dir: &Path,
        groups: &mut Vec<u32>,
        limit: Duration,
    ) -> Result<Metrics, String> {
        let mut command = Command::new(self.examples.join("baseline_api"));
        command.arg(series.case.name());
        if fault == Fault::ChurnStalls {
            command.arg("stalled-churn");
        }
        let mut api = Proc::start(&mut command, dir)?;
        groups.push(api.group);
        let ready = timeout(CLIENT_LIMIT, api.line());
        let ready = ready.await.map_err(|_| "the fixture did not start")??;
        let config = ready.strip_prefix("ready ").ok_or("no kubeconfig")?;

        let report = dir.join("time");
        let mut command = Command::new("/usr/bin/time");
        command.arg("-l").arg("-o").arg(&report);
        if fault == Fault::Malformed {
            let script = "echo ready; read x; echo loaded; read x; echo 'done {\"discovery_ms\":'";
            command.args(["/bin/sh", "-c", script]);
        } else {
            let name = match series.client {
                Client::App => "baseline_app",
                Client::Backend => "baseline_backend",
            };
            let client = self.examples.join(name);
            command.arg(client).arg(config).arg(series.case.name());
        }
        let mut client = Proc::start(&mut command, dir)?;
        groups.push(client.group);
        let mut step = "before the list".to_string();
        let run = self.drive(series, fault, &mut api, &mut client, &mut step);
        let mut metrics = timeout(limit, run)
            .await
            .map_err(|_| too_late(limit, &step))??;

        let report = std::fs::read_to_string(report).map_err(|error| error.to_string())?;
        for (name, of) in [
            ("peak_rss_kib", "maximum resident set size"),
            ("peak_footprint_kib", "peak memory footprint"),
        ] {
            let line = report.lines().find_map(|line| line.trim().strip_suffix(of));
            let bytes = line.and_then(|bytes| bytes.trim().parse::<f64>().ok());
            metrics.push((name.into(), bytes.ok_or("no peak from time")? / 1024.));
        }
        api.quit().await?;
        let ended = timeout(Duration::from_secs(5), api.ended()).await;
        ended.map_err(|_| "the fixture did not end")??;
        Ok(metrics)
    }

    async fn drive(
        &self,
        series: Series,
        fault: Fault,
        api: &mut Proc,
        client: &mut Proc,
        step: &mut String,
    ) -> Result<Metrics, String> {
        client.expect("ready").await?;
        // The client, not `time`.
        let pid = output("/usr/bin/pgrep", &["-P", &client.group.to_string()]).await?;
        let mut metrics = vec![("rss_ready_kib".into(), rss_kib(&pid).await?)];
        if matches!(fault, Fault::FixtureDies | Fault::ListStalls) {
            api.ask("hold-last-page", "held").await?;
        }
        client.send("start").await?;
        if matches!(fault, Fault::FixtureDies | Fault::ListStalls) {
            while api.status().await?["pages"] != 99 {
                sleep(Duration::from_millis(20)).await;
            }
            *step = LIST_STALLED.into();
        }
        if fault == Fault::FixtureDies {
            api.child.start_kill().map_err(|error| error.to_string())?;
        }
        client.expect("loaded").await?;
        *step = "after the list".into();
        metrics.push(("rss_loaded_kib".into(), rss_kib(&pid).await?));
        if series.case.is_varied() {
            self.typing(api, client, &pid, &mut metrics, step).await?;
        } else if series.case == BaselineCase::Refresh {
            self.refreshes(api, client, &pid, &mut metrics, step)
                .await?;
        } else if series.case != BaselineCase::Discovery {
            self.changes(api, client, &pid, &mut metrics, step).await?;
        }
        let status = api.status().await?;
        if status["unexpected"] != serde_json::json!([]) {
            return Err(format!("unexpected requests: {}", status["unexpected"]));
        }
        metrics.push(("requests".into(), number(&status, "requests")?));
        metrics.push(("list_kib".into(), number(&status, "bytes")? / 1024.));
        client.quit().await?;
        let (done, times) = times(series, &client.line().await?)?;
        client.ended().await?;
        metrics.splice(0..0, times);
        if series.case == BaselineCase::Refresh {
            metrics.extend(refresh_times(&done)?);
        } else if series.case != BaselineCase::Discovery {
            let mut seen = vec!["snapshots"];
            if series.client == Client::App {
                seen.push("frames");
            }
            for name in seen {
                let count = number(&done, name)?;
                if count == 0. {
                    return Err(format!("no {name} during the changes"));
                }
                metrics.push((name.into(), count));
            }
        }
        if series.client == Client::App {
            metrics.push(("display_scale".into(), number(&done, "scale")?));
        }
        if series.case.is_varied() {
            metrics.extend(keys(&done)?);
        }
        Ok(metrics)
    }

    /// Everything after the load of the Pods: idle, changes, and ten times to
    /// Deployments and back.
    async fn changes(
        &self,
        api: &mut Proc,
        client: &mut Proc,
        pid: &str,
        metrics: &mut Metrics,
        step: &mut String,
    ) -> Result<(), String> {
        let status = watches(api, 1, 0).await?;
        if status["pages"] != 100 {
            return Err(format!("{} pages instead of 100", status["pages"]));
        }
        sleep(IDLE).await; // the end of loading is not idle
        metrics.push(("cpu_idle_percent".into(), cpu_percent(pid).await?));
        client.ask("churn-start", "counting").await?;
        api.ask("churn", "churning").await?;
        metrics.push(("cpu_churn_percent".into(), cpu_percent(pid).await?));
        let rate = churned(api, step).await?;
        metrics.push(("events_per_second".into(), rate));
        client.ask("churn-complete", "settled").await?;
        sleep(IDLE).await;
        metrics.push(("rss_churned_kib".into(), rss_kib(pid).await?));
        for cycle in 1..=CYCLES {
            client.ask("switch", "switched").await?;
            watches(api, 0, 1).await?;
            client.ask("switch", "switched").await?;
            watches(api, 1, 0).await?;
            sleep(IDLE).await;
            metrics.push((format!("rss_cycle_{cycle:02}_kib"), rss_kib(pid).await?));
        }
        Ok(())
    }

    /// Reads the list of Pods again and again, each time after one of them changed
    /// without a word of the watch.
    async fn refreshes(
        &self,
        api: &mut Proc,
        client: &mut Proc,
        pid: &str,
        metrics: &mut Metrics,
        step: &mut String,
    ) -> Result<(), String> {
        watches(api, 1, 0).await?;
        sleep(IDLE).await; // the end of loading is not idle
        let first = api.status().await?;
        let mut looked = Vec::new();
        for round in 1..=TIMED + LOOKED_AT {
            *step = format!("in refresh {round}");
            api.ask(&format!("renew-{round:02}"), "renewed").await?;
            if round <= TIMED {
                let command = format!("refresh-{round:02}");
                client.ask(&command, "refreshed").await?;
            } else {
                looked.push(looked_at(client, pid, round).await?);
            }
            refreshed(api, &first, round).await?;
            if round <= TIMED {
                let name = format!("rss_refresh_{round:02}_kib");
                metrics.push((name, rss_kib(pid).await?));
            }
        }
        let (before, peak, rise) = median_rise(&looked)?;
        metrics.extend([
            ("rss_refresh_before_kib".into(), before),
            ("rss_refresh_peak_kib".into(), peak),
            ("rss_refresh_rise_kib".into(), rise),
        ]);
        Ok(())
    }

    /// Types into the search field, idle and during changes. No key may ask the
    /// cluster for anything, and the changes have to go on until the last of them.
    async fn typing(
        &self,
        api: &mut Proc,
        client: &mut Proc,
        pid: &str,
        metrics: &mut Metrics,
        step: &mut String,
    ) -> Result<(), String> {
        watches(api, 1, 0).await?;
        for name in TYPING {
            sleep(IDLE).await;
            let before = api.status().await?;
            let churns = name.ends_with("churn");
            if churns {
                client.ask("churn-start", "counting").await?;
                api.ask("churn", "churning").await?;
            }
            *step = format!("in {name}");
            client.ask(name, "typed").await?;
            let after = api.status().await?;
            if before["requests"] != after["requests"] {
                return Err(format!("{name} asked the cluster"));
            }
            if churns {
                if after["churned"] == true {
                    return Err(format!("the changes ended before {name}"));
                }
                churned(api, step).await?;
                client.ask("churn-complete", "settled").await?;
            }
            let after = name.replace("type-", "rss_").replace('-', "_");
            metrics.push((format!("{after}_kib"), rss_kib(pid).await?));
        }
        Ok(())
    }

    async fn self_check(&self) -> Result<(), String> {
        let backend = Series::parse("backend/one")?;
        let discovery = Series::parse("app/discovery")?;
        // Together, for no time is measured.
        let checks = [
            (Fault::FixtureDies, backend, 60, "Disconnected"),
            (Fault::ListStalls, backend, 20, LIST_STALLED),
            (Fault::ChurnStalls, backend, 40, CHURN_STALLED),
            (Fault::Malformed, discovery, 60, "malformed"),
        ]
        .map(async |(fault, series, limit, wanted)| {
            let limit = Duration::from_secs(limit);
            let outcome = self.sample(series, fault, limit).await;
            let why = rejected(outcome, wanted).map_err(|why| format!("{fault:?}: {why}"))?;
            eprintln!("{fault:?}: rejected, {why}");
            Ok::<_, String>(())
        });
        for check in futures::future::join_all(checks).await {
            check?;
        }
        let left = std::fs::read_dir(self.dir.path()).map_err(|error| error.to_string())?;
        (left.count() == 0).then_some(()).ok_or("files are left")?;
        println!("self-check passed: every broken sample was rejected and left nothing");
        Ok(())
    }
}

fn median(values: &[f64]) -> f64 {
    let mut values = values.to_vec();
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    if values.len() % 2 == 1 {
        values[middle]
    } else {
        (values[middle - 1] + values[middle]) / 2.
    }
}

/// One line per metric: each sample, then median, least and most. A series with a
/// rejected sample or warm-up has no summary, and `false` comes with it: without a
/// warm-up the samples start from another state than those they are compared with.
fn table(
    series: Series,
    wanted: usize,
    warm_up: Result<(), String>,
    results: &[Result<Metrics, String>],
) -> (String, bool) {
    let good: Vec<&Metrics> = results.iter().flatten().collect();
    let mut text = format!("### {}\n\n", series.name());
    if let Err(why) = &warm_up {
        writeln!(text, "- warm-up rejected: {why}").unwrap();
    }
    for (ix, result) in results.iter().enumerate() {
        if let Err(why) = result {
            writeln!(text, "- sample {} rejected: {why}", ix + 1).unwrap();
        }
    }
    let valid = warm_up.is_ok() && good.len() == wanted;
    if !valid {
        writeln!(text, "- INVALID: {} of {wanted} samples\n", good.len()).unwrap();
    }
    let Some(first) = good.first() else {
        return (text, valid);
    };
    text += "| Metric |";
    for (ix, _) in results
        .iter()
        .enumerate()
        .filter(|(_, result)| result.is_ok())
    {
        write!(text, " {} |", ix + 1).unwrap();
    }
    text += " median | min | max |\n|---|";
    text += &"---:|".repeat(good.len() + 3);
    text += "\n";
    for (ix, (name, _)) in first.iter().enumerate() {
        let values: Vec<f64> = good.iter().map(|metrics| metrics[ix].1).collect();
        write!(text, "| {name} |").unwrap();
        let show = |value: f64| match name.ends_with("_kib") {
            true => format!("{value:.0}"),
            false => format!("{value:.1}"),
        };
        for value in &values {
            write!(text, " {} |", show(*value)).unwrap();
        }
        let least = values.iter().copied().fold(f64::INFINITY, f64::min);
        let most = values.iter().copied().fold(0., f64::max);
        for value in [median(&values), least, most] {
            let shown = if valid { show(value) } else { "-".into() };
            write!(text, " {shown} |").unwrap();
        }
        text += "\n";
    }
    (text, valid)
}

/// The keys of all samples together: a sample alone has too few for a percentile.
/// Those that were not painted count in the last column only, as too late.
fn typing_table(results: &[Metrics]) -> String {
    let mut text = String::from(
        "| Keys | pressed | painted | p50 ms | p95 ms | max ms | within 100 ms |\n\
         |---|---:|---:|---:|---:|---:|---:|\n",
    );
    for name in TYPING {
        let of = results.iter().flatten().filter(|(of, _)| of == name);
        let mut times: Vec<f64> = of.map(|(_, ms)| *ms).collect();
        times.sort_by(f64::total_cmp);
        let painted = times.iter().filter(|ms| ms.is_finite()).count();
        let in_time = times.iter().filter(|ms| **ms <= KEY_LIMIT_MS).count();
        // The least that so many percent are not above.
        let at = |percent: usize| times[(painted * percent).div_ceil(100).max(1) - 1];
        writeln!(
            text,
            "| {name} | {} | {painted} | {:.1} | {:.1} | {:.1} | {:.1}% |",
            times.len(),
            at(50),
            at(95),
            at(100),
            in_time as f64 * 100. / times.len() as f64,
        )
        .unwrap();
    }
    text
}

async fn machine() -> Result<String, String> {
    let sysctl = async |name| output("/usr/sbin/sysctl", &["-n", name]).await;
    let displays = output("/usr/sbin/system_profiler", &["SPDisplaysDataType"]).await?;
    let display = displays
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Resolution: "))
        .collect::<Vec<_>>()
        .join(", ");
    let memory: u64 = sysctl("hw.memsize").await?.parse().unwrap_or_default();
    Ok(format!(
        "- Machine: {}, {}, {} GiB, macOS {} ({}), display {display}\n- Toolchain: {}, profile release\n",
        sysctl("hw.model").await?,
        sysctl("machdep.cpu.brand_string").await?,
        memory >> 30,
        output("/usr/bin/sw_vers", &["-productVersion"]).await?,
        output("/usr/bin/sw_vers", &["-buildVersion"]).await?,
        output("rustc", &["--version"]).await?,
    ))
}

async fn run(dir: TempDir, args: Vec<String>) -> Result<(), String> {
    let (flags, names): (Vec<_>, Vec<_>) = args
        .iter()
        .partition::<Vec<&String>, _>(|arg| arg.starts_with("--"));
    let (mut check, mut preliminary) = (false, false);
    for flag in flags {
        match flag.as_str() {
            "--self-check" => check = true,
            "--preliminary" => preliminary = true,
            other => return Err(format!("unknown option {other}")),
        }
    }
    let mut series = names
        .iter()
        .map(|name| Series::parse(name))
        .collect::<Result<Vec<_>, _>>()?;
    if series.is_empty() {
        for name in SERIES {
            series.push(Series::parse(name)?);
        }
    }
    let state = output("git", &["status", "--porcelain"]).await?;
    let dirty = !state.is_empty();
    if dirty && !check && !preliminary {
        return Err("uncommitted changes: only --preliminary measures them".into());
    }
    let commit = output("git", &["rev-parse", "HEAD"]).await?;

    let metadata = ["metadata", "--no-deps", "--format-version", "1"];
    let metadata: Value = serde_json::from_str(&output("cargo", &metadata).await?)
        .map_err(|error| error.to_string())?;
    let target = metadata["target_directory"].as_str().ok_or("no target")?;
    let build = "build --locked --release -p kybernetra-cluster -p kybernetra-app \
                 --features baseline --examples";
    let mut cargo = Command::new("cargo");
    let built = cargo.args(build.split_whitespace()).kill_on_drop(true);
    let built = built.status().await.map_err(|error| error.to_string())?;
    built.success().then_some(()).ok_or("the build failed")?;

    let runner = Runner {
        examples: Path::new(target).join("release/examples"),
        dir,
    };
    // Ends with this process, whatever ends it.
    let _awake = Command::new("/usr/bin/caffeinate")
        .args(["-dims", "-w", &std::process::id().to_string()])
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("caffeinate: {error}"))?;
    if check {
        return runner.self_check().await;
    }

    let samples = if preliminary { 1 } else { SAMPLES };
    let mut report = String::from("## Baseline run\n\n");
    let plan = if preliminary {
        report += "**Preliminary: one sample each, without a warm-up. Not evidence.**\n\n";
        "One fresh client".to_string()
    } else {
        format!("One discarded warm-up, then {samples} fresh clients in series")
    };
    report += &machine().await?;
    writeln!(
        report,
        "- Commit: {commit}{}, fixture revision {REVISION}\n- Command: baseline_run {}\n- {plan}\n\n\
         Everything answers over loopback. The 100 pages of a list are asked for one \
         after the other, so a cluster 30 ms away adds about 3 s to them.\n",
        if dirty { ", dirty" } else { "" },
        args.join(" "),
    )
    .unwrap();
    let mut valid = true;
    for series in series {
        let (mut warm_up, mut results) = (Ok(()), Vec::new());
        for ix in usize::from(preliminary)..=samples {
            let result = runner
                .sample(series, Fault::None, CLIENT_LIMIT)
                .await
                .flatten();
            let name = series.name();
            match (&result, ix) {
                (Ok(_), 0) => eprintln!("{name}: warm-up done"),
                (Ok(_), _) => eprintln!("{name}: sample {ix} of {samples} done"),
                (Err(why), _) => eprintln!("{name}: {ix} of {samples} rejected: {why}"),
            }
            if ix > 0 {
                results.push(result);
            } else {
                warm_up = result.map(drop);
            }
        }
        let mut typed = Vec::new();
        for metrics in results.iter_mut().flatten() {
            let is_key = |(name, _): &mut (String, f64)| TYPING.contains(&name.as_str());
            typed.push(metrics.extract_if(.., is_key).collect());
        }
        let (text, whole) = table(series, samples, warm_up, &results);
        valid &= whole;
        report += &text;
        if whole && series.case.is_varied() {
            report += "\n";
            report += &typing_table(&typed);
        }
        report += "\n";
    }
    let state = output("git", &["status", "--porcelain"]).await?;
    let moved = output("git", &["rev-parse", "HEAD"]).await? != commit;
    if !preliminary && (moved || !state.is_empty()) {
        return Err("the sources changed during the run".into());
    }
    println!("{report}");
    valid.then_some(()).ok_or("samples were rejected".into())
}

#[tokio::main]
async fn main() {
    let dir = tempfile::Builder::new().prefix("kyb-run-").tempdir();
    let dir = dir.expect("a temporary directory");
    let path = dir.path().to_owned();
    let mut signals = [
        SignalKind::interrupt(),
        SignalKind::terminate(),
        SignalKind::hangup(),
    ]
    .map(|kind| signal(kind).expect("signals"));
    let [interrupt, end, hangup] = &mut signals;
    let args = std::env::args().skip(1).collect();
    // Dropping the run ends its processes and removes the directory.
    let result = tokio::select! {
        result = run(dir, args) => result,
        _ = interrupt.recv() => Err("interrupted".into()),
        _ = end.recv() => Err("ended".into()),
        _ = hangup.recv() => Err("ended".into()),
    };
    if path.exists() {
        // A process that was still writing kept it from going away.
        let _ = std::fs::remove_dir_all(&path);
    }
    if let Err(why) = result {
        eprintln!("baseline_run: {why}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_run_reads_only_whole_results() {
        let one = Series::parse("app/one").unwrap();
        let done = |first: f64, hidden: bool| {
            format!(
                "done {{\"first_response_ms\":{first},\"complete_list_ms\":2,\
                 \"snapshot_ready_ms\":3,\"first_render_ms\":4,\"hidden\":{hidden}}}"
            )
        };
        assert_eq!(times(one, &done(1., false)).unwrap().1.len(), 4);
        assert!(times(one, &done(2.5, false)).is_err(), "out of order");
        assert!(times(one, &done(1., true)).is_err(), "hidden");
        assert!(times(one, "done {\"first_response_ms\":1}").is_err());
        assert!(times(one, "done {").is_err());
        assert!(Series::parse("backend/discovery").is_err());
    }

    #[test]
    fn baseline_run_reports_a_rejected_sample_without_a_summary() {
        let one = Series::parse("backend/one").unwrap();
        let sample = |value| Ok(vec![("x_ms".to_string(), value)]);
        let (text, valid) = table(one, 3, Ok(()), &[sample(1.), sample(9.), sample(2.)]);
        assert!(valid && text.contains("| x_ms | 1.0 | 9.0 | 2.0 | 2.0 | 1.0 | 9.0 |"));
        let results = [sample(1.), Err("why".into()), sample(2.)];
        let (text, valid) = table(one, 3, Ok(()), &results);
        assert!(!valid && text.contains("sample 2 rejected: why") && text.contains("INVALID"));
        assert!(text.contains("| x_ms | 1.0 | 2.0 | - | - | - |"));
    }

    #[test]
    fn baseline_run_rejects_a_series_whose_warm_up_failed() {
        let one = Series::parse("backend/one").unwrap();
        let results = [Ok(vec![("x_ms".to_string(), 1.)])];
        let (text, valid) = table(one, 1, Err("why".into()), &results);
        assert!(!valid, "the runner ends with an error");
        assert!(text.contains("warm-up rejected: why") && text.contains("INVALID"));
        assert!(text.contains("| x_ms | 1.0 | - | - | - |"));
    }

    #[tokio::test]
    async fn baseline_run_self_check_fails_on_a_process_that_is_left() {
        let mut child = Command::new("/bin/sleep")
            .arg("60")
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let group = child.id().unwrap();
        let why = "no end within 10s";
        let left = nothing_left(group).await.unwrap_err();
        assert!(left.contains("are left"), "{left}");
        // Told with the reason the sample was broken for, it is still not that.
        let left = Err(format!("{left} ({why:?})"));
        assert!(rejected(left, "no end within").is_err());

        child.kill().await.unwrap();
        nothing_left(group).await.unwrap();
        assert_eq!(rejected(Ok(Err(why.into())), "no end within").unwrap(), why);
        assert!(rejected(Ok(Err("other".into())), "no end within").is_err());
        assert!(
            rejected(Ok(Ok(vec![])), "no end within").is_err(),
            "accepted"
        );
    }

    #[test]
    fn baseline_run_self_check_wants_the_stall_it_made() {
        let late = |step| Ok(Err(too_late(Duration::from_secs(40), step)));
        for wanted in [LIST_STALLED, CHURN_STALLED] {
            assert!(rejected(late(wanted), wanted).is_ok());
            for step in [
                "before the list",
                "after the list",
                "after 499 of 1000 changes",
            ] {
                assert!(rejected(late(step), wanted).is_err(), "{step}");
            }
        }
        assert!(rejected(late(LIST_STALLED), CHURN_STALLED).is_err());
    }

    #[test]
    fn baseline_run_counts_keys_that_were_never_painted_as_late() {
        let sample = |late: usize| {
            let ms = |ix: usize| if ix < late { Value::Null } else { ix.into() };
            let times: Vec<_> = (0..KEYS).map(ms).collect();
            TYPING.map(|name| (name.to_string(), times.clone().into()))
        };
        let done = |late| serde_json::json!({"typing": serde_json::Map::from_iter(sample(late))});
        let keys = [keys(&done(0)).unwrap(), keys(&done(30)).unwrap()];
        let text = typing_table(&keys);
        // 0 to 59, and 30 to 59 again.
        let line = "| type-sorted-churn | 120 | 90 | 37.0 | 57.0 | 59.0 | 75.0% |";
        assert!(text.contains(line), "{text}");
    }

    #[test]
    fn baseline_run_wants_every_key() {
        assert!(keys(&serde_json::json!({})).is_err());
        let short = serde_json::json!({"typing": {TYPING[0]: [1.0]}});
        assert_eq!(
            keys(&short),
            Err("1 keys of type-plain-idle instead of 60".into())
        );
    }

    #[test]
    fn baseline_run_knows_its_own_series() {
        assert!(Series::parse("app/one-varied").is_ok());
        assert!(
            Series::parse("backend/one-varied").is_err(),
            "it has no search"
        );
        assert!(SERIES.iter().all(|name| Series::parse(name).is_ok()));
        assert!(Series::parse("app/refresh").is_ok());
        assert!(
            Series::parse("backend/refresh").is_err(),
            "it has no key to press"
        );
        assert!(!SERIES.contains(&"app/refresh"), "only when named");
    }

    #[tokio::test]
    async fn baseline_run_sees_a_request_of_the_rest_after_a_refresh() {
        let status = |requests: usize| serde_json::json!({"pods": 1, "deployments": 0, "pages": 300, "requests": requests});
        let first = serde_json::json!({"pages": 100, "requests": 104});
        // Two refreshes make 306. The second answer is the one after the rest.
        let after = async |rested: usize| {
            let mut command = Command::new("/bin/sh");
            let script = r#"for line; do read -r _; echo "$line"; done"#;
            command.args(["-c", script, "sh"]);
            command.args([306, rested].map(|requests| status(requests).to_string()));
            let mut api = Proc::start(&mut command, &std::env::temp_dir()).unwrap();
            refreshed(&mut api, &first, 2).await
        };
        let (fine, one_more) = tokio::join!(after(306), after(307));
        assert_eq!(fine, Ok(()));
        let why = one_more.expect_err("a discovery while it rested");
        assert!(why.starts_with("at rest"), "{why}");
    }

    #[test]
    fn baseline_run_takes_the_rise_of_the_median_round() {
        let round = |before: f64, peak: f64| (before, vec![before, before, peak, before, before]);
        // Rises of 50, 10, 90, 30 and 40.
        let mut rounds = [
            round(100., 150.),
            round(110., 120.),
            round(100., 190.),
            round(200., 230.),
            round(100., 140.),
        ];
        assert_eq!(median_rise(&rounds), Ok((100., 140., 40.)));
        rounds[3].1.pop();
        assert!(median_rise(&rounds).is_err(), "four looks");
    }

    #[test]
    fn baseline_run_reads_the_time_of_ps() {
        assert_eq!(cpu_seconds(" 0:01.50"), Some(1.5));
        assert_eq!(cpu_seconds("198:50.25"), Some(11_930.25));
        assert_eq!(cpu_seconds("?"), None);
        assert_eq!(median(&[4., 1.]), 2.5);
    }
}
