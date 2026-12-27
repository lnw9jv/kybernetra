mod common;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use kybernetra::health::Level;
use kybernetra::logs::{LogEnd, MAX_LINES};
use kybernetra::session::{DetailState, Failure};
use kybernetra::topology::Kind;
use kybernetra_app::logs::LogSummary;
use kybernetra_app::shell::Shell;
use kybernetra_cluster::mock::MockCluster;

const CHECKOUT: &str = "checkout-7d9f-abcde";
const LEDGER: &str = "ledger-5c4b-fghij";

/// The details panel of the Pod in table row `row` (1 is `checkout`), with keys.
async fn pod_panel(
    cx: &mut TestAppContext,
    row: usize,
) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cx.simulate_keystrokes(":");
    cx.simulate_input("po");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    for _ in 0..row {
        cx.simulate_keystrokes("down");
    }
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    (shell, cx, cluster)
}

/// One key at a time, each once the previous one's work is done.
fn keys(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
    }
}

fn summary(shell: &Entity<Shell>, cx: &VisualTestContext) -> LogSummary {
    shell
        .read_with(cx, |s, _| s.log_summary())
        .expect("the log view is open")
}

fn open(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |s, _| s.log_summary().is_some())
}

fn details_focused(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| shell.read(cx).details_focus().is_focused(window))
}

fn status(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    summary(shell, cx).status
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn l_on_a_pod_asks_which_container(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    keys(&mut cx, "l");
    assert_eq!(
        summary(&shell, &cx).choosing,
        Some(vec![
            "app, restarted 2 times".to_string(),
            "migrate (init)".to_string()
        ])
    );
    assert!(cluster.log_requests().is_empty());
    assert!(cx.debug_bounds("log-container-1").is_some(), "drawn");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn enter_opens_the_highlighted_container(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    keys(&mut cx, "l enter");
    let shown = summary(&shell, &cx);
    for part in ["staging (demo)", "payments", CHECKOUT, "Container app"] {
        assert!(shown.header.contains(part), "{}", shown.header);
    }
    assert_eq!(shown.choosing, None);
    assert_eq!(
        shown.lines,
        [
            "INFO  checkout starting (synthetic log)",
            "INFO  listening on :8080"
        ]
    );
    let requests = cluster.log_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].container, "app");
    assert!(!requests[0].previous);
    assert!(cx.debug_bounds("log-line-0").is_some(), "drawn");
}

#[gpui_kit::test]
async fn the_second_container_can_be_chosen(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    keys(&mut cx, "l down enter");
    assert_eq!(cluster.log_requests()[0].container, "migrate");
    assert_eq!(summary(&shell, &cx).lines, ["INFO  migrations applied"]);
}

#[gpui_kit::test]
async fn one_container_opens_at_once(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    keys(&mut cx, "l");
    assert!(summary(&shell, &cx).header.contains(LEDGER));
    assert_eq!(summary(&shell, &cx).choosing, None);
    assert_eq!(cluster.log_requests().len(), 1);
}

#[gpui_kit::test]
async fn l_does_nothing_on_a_deployment(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    keys(&mut cx, "down enter l");
    assert!(!open(&shell, &cx));
}

#[gpui_kit::test]
async fn new_lines_appear_as_they_arrive(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    keys(&mut cx, "l enter");
    cluster.push_log(CHECKOUT, "app", &["later"]);
    cx.run_until_parked();
    assert_eq!(summary(&shell, &cx).lines.last().unwrap(), "later");
}

#[gpui_kit::test]
async fn escape_closes_the_stream_and_returns_to_the_panel(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    let before = cluster.active_requests();
    keys(&mut cx, "l enter");
    assert_eq!(cluster.active_requests(), before + 1);
    keys(&mut cx, "escape");
    assert!(!open(&shell, &cx));
    assert_eq!(cluster.active_requests(), before);
    assert!(details_focused(&shell, &mut cx));
}

#[gpui_kit::test]
async fn another_context_and_cmd_r_close_the_stream(cx: &mut TestAppContext) {
    for (chord, left) in [("cmd-k down enter", 0), ("cmd-r", 1)] {
        let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
        keys(&mut cx, "l enter");
        keys(&mut cx, chord);
        assert!(!open(&shell, &cx), "{chord}");
        assert_eq!(cluster.active_requests(), left, "{chord}");
        // The keys are somewhere useful again.
        keys(&mut cx, "down");
        let lost = cx.update(|window, cx| window.focused(cx).is_none());
        assert!(!lost, "{chord}");
    }
}

#[gpui_kit::test]
async fn colon_does_nothing_in_the_log_view(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = pod_panel(cx, 1).await;
    keys(&mut cx, "l enter :");
    assert!(shell.read_with(&cx, |s, _| s.picker().is_none()));
    assert!(open(&shell, &cx));
}

#[gpui_kit::test]
async fn a_table_update_removing_the_pod_does_not_retarget_the_log(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    keys(&mut cx, "l enter");
    let before = summary(&shell, &cx);
    cluster.set_rows("", "pods", vec![]);
    cx.run_until_parked();
    let after = summary(&shell, &cx);
    assert_eq!((after.header, after.lines), (before.header, before.lines));
}

#[gpui_kit::test]
async fn an_ended_stream_says_why_and_r_opens_again(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    keys(&mut cx, "l enter");
    cluster.end_log(CHECKOUT, "app", LogEnd::Restarted);
    cx.run_until_parked();
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some(
            "The container restarted. Previous run shows what came before; press r to open the current one."
        )
    );
    assert!(!summary(&shell, &cx).lines.is_empty(), "the text is kept");
    keys(&mut cx, "r");
    assert_eq!(cluster.log_requests().len(), 2);
    assert_eq!(status(&shell, &cx), None);
}

#[gpui_kit::test]
async fn every_status_has_its_text(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    for (end, text) in [
        (LogEnd::Finished, "Log ended."),
        (LogEnd::Stopped, "Log ended: the container stopped."),
        (
            LogEnd::Interrupted,
            "The log stream ended while the container is still running. Press r to open it again.",
        ),
        (
            LogEnd::Replaced,
            "Replaced: a different Pod now has this name.",
        ),
        (LogEnd::Gone, "Missing: this Pod no longer exists."),
        (
            LogEnd::Failed(Failure::Forbidden("cannot read logs in payments".into())),
            "Access denied: cannot read logs in payments",
        ),
    ] {
        keys(&mut cx, "l");
        cluster.end_log(LEDGER, "app", end);
        cx.run_until_parked();
        assert_eq!(status(&shell, &cx).as_deref(), Some(text));
        keys(&mut cx, "escape");
    }
}

#[gpui_kit::test]
async fn a_quiet_container_says_it_is_waiting(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    cluster.set_containers(
        CHECKOUT,
        vec![kybernetra::logs::Container {
            name: "quiet".into(),
            kind: kybernetra::topology::ContainerKind::Ephemeral,
            restarts: 1,
            waiting: Some("ImagePullBackOff".into()),
        }],
    );
    keys(&mut cx, "l");
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some("Waiting for output\u{2026}")
    );
}

#[gpui_kit::test]
async fn c_returns_to_the_chooser_and_closes_the_stream(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    let before = cluster.active_requests();
    keys(&mut cx, "l down enter c");
    assert!(summary(&shell, &cx).choosing.is_some());
    assert_eq!(cluster.active_requests(), before);
    // The chooser comes back on the container that was open.
    keys(&mut cx, "enter");
    assert_eq!(cluster.log_requests().last().unwrap().container, "migrate");
}

#[gpui_kit::test]
async fn lines_dropped_from_the_front_are_counted(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    keys(&mut cx, "l enter");
    // Two lines are already there.
    let more = vec!["x"; MAX_LINES + 3];
    cluster.push_log(CHECKOUT, "app", &more);
    cx.run_until_parked();
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some("5 older lines dropped")
    );
}

#[gpui_kit::test]
async fn opening_the_logs_of_a_replaced_pod_says_so(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    let mut pod = shell.read_with(&cx, |s, _| match s.session().detail() {
        Some(DetailState::Ready { snapshot, .. }) => snapshot.source.clone(),
        other => panic!("{other:?}"),
    });
    pod.object.uid = "a-new-pod".into();
    cluster.set_facts(Kind::Pod, vec![pod]);
    keys(&mut cx, "l");
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some("Replaced: a different Pod now has this name.")
    );
    assert!(cluster.log_requests().is_empty());
}

// ---- following, scrolling, the previous run ---------------------------------

/// Whether line `selector` is wholly inside the list.
fn in_view(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    let view = cx.debug_bounds("log-view").expect("the list");
    cx.debug_bounds(selector)
        .is_some_and(|line| line.top() >= view.top() && line.bottom() <= view.bottom())
}

fn following(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    summary(shell, cx).following
}

/// An open `checkout` log with `n` numbered lines after the two it starts with.
async fn long_log(
    cx: &mut TestAppContext,
    n: usize,
) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    keys(&mut cx, "l enter");
    push(&mut cx, &cluster, (2..n + 2).map(|i| format!("line {i}")));
    (shell, cx, cluster)
}

fn push(cx: &mut VisualTestContext, cluster: &MockCluster, lines: impl Iterator<Item = String>) {
    let lines: Vec<String> = lines.collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    cluster.push_log(CHECKOUT, "app", &lines);
    cx.run_until_parked();
}

/// The text of the topmost line wholly in view.
fn first_visible(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    let top = shell.read_with(cx, |s, _| s.log_scroll_offset().expect("a list").y);
    let row = (-f32::from(top) / 18.).ceil() as usize;
    summary(shell, cx).lines[row].clone()
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn following_keeps_the_newest_line_in_view(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = long_log(cx, 498).await;
    assert!(following(&shell, &cx));
    assert!(in_view(&mut cx, "log-line-499"));
    push(&mut cx, &cluster, ["newest".to_string()].into_iter());
    assert!(in_view(&mut cx, "log-line-500"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn f_holds_the_view_while_lines_arrive(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = long_log(cx, 498).await;
    keys(&mut cx, "f");
    assert!(!following(&shell, &cx));
    push(&mut cx, &cluster, ["newest".to_string()].into_iter());
    assert!(!in_view(&mut cx, "log-line-500"));
    assert!(in_view(&mut cx, "log-line-499"));
    keys(&mut cx, "f");
    assert!(following(&shell, &cx));
    assert!(in_view(&mut cx, "log-line-500"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn up_and_page_up_stop_following_and_end_resumes(cx: &mut TestAppContext) {
    for key in ["up", "pageup"] {
        let (shell, mut cx, _) = long_log(cx, 498).await;
        keys(&mut cx, key);
        assert!(!following(&shell, &cx), "{key}");
        assert!(!in_view(&mut cx, "log-line-499"), "{key}");
        keys(&mut cx, "end");
        assert!(following(&shell, &cx), "{key}");
        assert!(in_view(&mut cx, "log-line-499"), "{key}");
    }
}

#[gpui_kit::test]
async fn page_down_and_down_move_towards_the_end(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = long_log(cx, 498).await;
    keys(&mut cx, "pageup pageup");
    let high = first_visible(&shell, &mut cx);
    keys(&mut cx, "down");
    let next = first_visible(&shell, &mut cx);
    keys(&mut cx, "pagedown");
    let low = first_visible(&shell, &mut cx);
    let number = |line: &str| line[5..].parse::<usize>().unwrap();
    assert_eq!(number(&next), number(&high) + 1);
    assert!(number(&low) > number(&next) + 5, "{next} -> {low}");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_wheel_scrolling_up_stops_following(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = long_log(cx, 498).await;
    let view = cx.debug_bounds("log-view").expect("the list");
    cx.simulate_event(gpui_kit::ScrollEvent {
        position: view.center(),
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(90.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(!following(&shell, &cx));
    assert!(!in_view(&mut cx, "log-line-499"));
}

#[gpui_kit::test]
async fn a_held_view_stays_on_the_same_lines_when_old_ones_drop(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = long_log(cx, MAX_LINES - 2).await;
    for _ in 0..50 {
        cx.simulate_keystrokes("up");
    }
    cx.run_until_parked();
    let seen = first_visible(&shell, &mut cx);
    push(&mut cx, &cluster, (0..20).map(|i| format!("after {i}")));
    assert_eq!(first_visible(&shell, &mut cx), seen);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_line_far_wider_than_the_window_can_be_scrolled_to_its_end(cx: &mut TestAppContext) {
    let (_shell, mut cx, cluster) = long_log(cx, 0).await;
    push(&mut cx, &cluster, ["w".repeat(2000)].into_iter());
    let right = |cx: &mut VisualTestContext| {
        let view = cx.debug_bounds("log-view").expect("the list").right();
        let line = cx
            .debug_bounds("log-line-2")
            .expect("the long line")
            .right();
        (line, view)
    };
    let (line, view) = right(&mut cx);
    assert!(line > view, "it starts off screen");
    for _ in 0..400 {
        cx.simulate_keystrokes("right");
    }
    cx.run_until_parked();
    let (line, view) = right(&mut cx);
    assert!(line <= view + gpui_kit::px(1.), "{line:?} {view:?}");
    assert!(
        line >= view - gpui_kit::px(100.),
        "not past the end: {line:?}"
    );
    keys(&mut cx, "left");
    assert!(right(&mut cx).0 > view);
}

/// Characters are not all as wide as their code points suggest, so the end of
/// each line must be reachable whatever the others hold.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_end_of_the_widest_line_is_reached_whatever_the_script(cx: &mut TestAppContext) {
    let w = || "w".repeat(300);
    for other in [
        "\u{ff71}".repeat(151),  // half-width kana
        "e\u{301}".repeat(200),  // combining accents
        "ที่นี่".repeat(100),        // Thai vowels and tones
        "\u{1f600}".repeat(140), // emoji
        "\u{6f22}".repeat(290),  // full-width: the wider one here
    ] {
        let (_shell, mut cx, cluster) = long_log(cx, 0).await;
        push(&mut cx, &cluster, [w(), other.clone()].into_iter());
        for _ in 0..100 {
            cx.simulate_keystrokes("right");
        }
        cx.run_until_parked();
        let view = cx.debug_bounds("log-view").expect("the list").right();
        for row in ["log-line-2", "log-line-3"] {
            let end = cx.debug_bounds(row).expect("drawn").right();
            assert!(
                end <= view + gpui_kit::px(1.),
                "{row} {end:?} {view:?} {other}"
            );
        }
    }
}

/// A wide line above the ones on screen is measured once it is scrolled to.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_wide_line_scrolled_to_later_can_be_read_to_its_end(cx: &mut TestAppContext) {
    let (_shell, mut cx, cluster) = long_log(cx, 0).await;
    let short = (0..500).map(|i| format!("short {i}"));
    push(
        &mut cx,
        &cluster,
        std::iter::once("w".repeat(300)).chain(short),
    );
    for _ in 0..40 {
        keys(&mut cx, "pageup");
    }
    for _ in 0..100 {
        cx.simulate_keystrokes("right");
    }
    cx.run_until_parked();
    let view = cx.debug_bounds("log-view").expect("the list").right();
    let end = cx.debug_bounds("log-line-2").expect("drawn").right();
    assert!((end - view).abs() <= gpui_kit::px(1.), "{end:?} {view:?}");
}

#[gpui_kit::test]
async fn p_shows_the_previous_run_and_says_so(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    keys(&mut cx, "l enter");
    let watching = cluster.active_requests();
    keys(&mut cx, "p");
    let shown = summary(&shell, &cx);
    assert!(shown.header.ends_with("(previous run)"), "{}", shown.header);
    assert_eq!(shown.lines.last().unwrap(), "panic: missing DATABASE_URL");
    assert!(cluster.log_requests()[1].previous);
    assert_eq!(cluster.active_requests(), watching - 1, "the first closed");
    keys(&mut cx, "p");
    assert!(!cluster.log_requests()[2].previous);
}

#[gpui_kit::test]
async fn p_without_a_restart_keeps_the_stream(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    keys(&mut cx, "l");
    let before = summary(&shell, &cx).lines;
    keys(&mut cx, "p");
    assert_eq!(cluster.log_requests().len(), 1);
    assert_eq!(summary(&shell, &cx).lines, before);
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some("This container has not restarted.")
    );
}

/// On a busy log a line arrives at once, before anyone can read the answer.
#[gpui_kit::test]
async fn the_answer_to_p_outlasts_new_lines(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    keys(&mut cx, "l p");
    cluster.push_log(LEDGER, "app", &["tick"]);
    cx.run_until_parked();
    let shown = summary(&shell, &cx);
    assert_eq!(shown.lines.last().unwrap(), "tick");
    assert_eq!(
        shown.status.as_deref(),
        Some("This container has not restarted.")
    );
    keys(&mut cx, "r");
    assert_eq!(status(&shell, &cx), None, "opening again clears it");
}

/// The count rises after the stream has ended, so what was read when the view
/// opened cannot answer `p`.
#[gpui_kit::test]
async fn p_after_a_crash_while_watching_finds_the_previous_run(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    keys(&mut cx, "l");
    cluster.end_log(LEDGER, "app", LogEnd::Finished);
    cx.run_until_parked();
    cluster.set_containers(
        LEDGER,
        vec![kybernetra::logs::Container {
            name: "app".into(),
            kind: kybernetra::topology::ContainerKind::Regular,
            restarts: 1,
            waiting: None,
        }],
    );
    cluster.set_previous_log(LEDGER, "app", &["panic: synthetic"]);
    keys(&mut cx, "p");
    assert_eq!(summary(&shell, &cx).lines, ["panic: synthetic"]);
    assert!(cluster.log_requests()[1].previous);
}

#[gpui_kit::test]
async fn p_on_a_pod_that_was_replaced_says_so(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    let mut pod = shell.read_with(&cx, |s, _| match s.session().detail() {
        Some(DetailState::Ready { snapshot, .. }) => snapshot.source.clone(),
        other => panic!("{other:?}"),
    });
    keys(&mut cx, "l");
    let before = summary(&shell, &cx).lines;
    pod.object.uid = "a-new-pod".into();
    cluster.set_facts(Kind::Pod, vec![pod]);
    keys(&mut cx, "p");
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some("Replaced: a different Pod now has this name.")
    );
    assert_eq!(summary(&shell, &cx).lines, before);
}

#[gpui_kit::test]
async fn a_held_view_says_so(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = long_log(cx, 100).await;
    let held = |shell: &Entity<Shell>, cx: &VisualTestContext| {
        summary(shell, cx)
            .header
            .ends_with("(held: Follow shows the newest)")
    };
    assert!(!held(&shell, &cx));
    keys(&mut cx, "up");
    assert!(held(&shell, &cx));
    keys(&mut cx, "end");
    assert!(!held(&shell, &cx));
}

/// `p` asks a question first. Its failure says nothing about the open stream.
#[gpui_kit::test]
async fn a_failed_p_leaves_the_log_following(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    keys(&mut cx, "l");
    let hiccup = || LogEnd::Failed(Failure::Disconnected("HTTP 503".into()));
    cluster.fail_next_containers(hiccup());
    keys(&mut cx, "p");
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some("Previous run not checked. Cannot reach cluster: HTTP 503")
    );
    cluster.push_log(LEDGER, "app", &["THE ERROR"]);
    cx.run_until_parked();
    let shown = summary(&shell, &cx);
    assert_eq!(shown.lines.last().map(String::as_str), Some("THE ERROR"));
    assert_eq!(
        shown.status.as_deref(),
        Some("Previous run not checked. Cannot reach cluster: HTTP 503")
    );

    // Nor does it hide why the stream later ends.
    cluster.fail_next_containers(hiccup());
    keys(&mut cx, "p");
    cluster.end_log(LEDGER, "app", LogEnd::Gone);
    cx.run_until_parked();
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some("Missing: this Pod no longer exists.")
    );
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not rendered"));
    cx.simulate_click(bounds.center(), gpui_kit::Modifiers::none());
    cx.run_until_parked();
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_log_opens_and_closes_by_mouse(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    click(&mut cx, "details-logs");
    assert!(open(&shell, &cx));
    click(&mut cx, "logs-close");
    assert!(!open(&shell, &cx));
    assert!(details_focused(&shell, &mut cx));
    assert_eq!(cluster.log_requests().len(), 1);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn only_a_pod_has_a_logs_button(cx: &mut TestAppContext) {
    let (_shell, mut cx, _) = common::open_staging(cx).await;
    keys(&mut cx, "tab down enter");
    assert!(cx.debug_bounds("details-back").is_some(), "a panel is open");
    assert!(cx.debug_bounds("details-logs").is_none());
}

#[gpui_kit::test]
async fn the_status_keeps_everything_it_has_to_say(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = long_log(cx, MAX_LINES + 5).await;
    cluster.end_log(CHECKOUT, "app", LogEnd::Finished);
    cx.run_until_parked();
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some("Log ended.   7 older lines dropped")
    );
    cluster.fail_next_containers(LogEnd::Failed(Failure::Disconnected("HTTP 503".into())));
    keys(&mut cx, "p");
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some(
            "Previous run not checked. Cannot reach cluster: HTTP 503   Log ended.   \
             7 older lines dropped"
        )
    );
}

#[gpui_kit::test]
async fn the_status_does_not_say_the_same_thing_twice(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    keys(&mut cx, "l");
    cluster.end_log(LEDGER, "app", LogEnd::Gone);
    cx.run_until_parked();
    cluster.fail_next_containers(LogEnd::Gone);
    keys(&mut cx, "p");
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some("Missing: this Pod no longer exists.")
    );
}

#[gpui_kit::test]
async fn c_shows_the_containers_as_they_are_now(cx: &mut TestAppContext) {
    use kybernetra::{logs::Container, topology::ContainerKind};
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    let containers = |waiting: Option<&str>| {
        [
            ("app", ContainerKind::Regular, waiting),
            ("migrate", ContainerKind::Init, None),
        ]
        .map(|(name, kind, waiting)| Container {
            name: name.into(),
            kind,
            restarts: 0,
            waiting: waiting.map(str::to_owned),
        })
        .to_vec()
    };
    let choosing = |cx: &VisualTestContext| summary(&shell, cx).choosing.unwrap();
    cluster.set_containers(CHECKOUT, containers(Some("PodInitializing")));
    keys(&mut cx, "l down enter");
    cluster.set_containers(CHECKOUT, containers(None));
    keys(&mut cx, "c");
    assert_eq!(choosing(&cx), ["app", "migrate (init)"]);

    // A failed read keeps what was known, and the highlight stays.
    keys(&mut cx, "enter");
    cluster.fail_next_containers(LogEnd::Gone);
    keys(&mut cx, "c");
    assert_eq!(choosing(&cx), ["app", "migrate (init)"]);
    keys(&mut cx, "enter");
    assert_eq!(cluster.log_requests().last().unwrap().container, "migrate");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_chooser_scrolls_with_the_highlight(cx: &mut TestAppContext) {
    let (_shell, mut cx, cluster) = pod_panel(cx, 2).await;
    let containers = (0..40)
        .map(|i| kybernetra::logs::Container {
            name: format!("c{i}"),
            kind: kybernetra::topology::ContainerKind::Regular,
            restarts: 0,
            waiting: None,
        })
        .collect();
    cluster.set_containers(LEDGER, containers);
    keys(&mut cx, "l");
    let height = cx.update(|window, _| window.viewport_size().height);
    let seen = |cx: &mut VisualTestContext, row| {
        let at = cx.debug_bounds(row).expect("drawn");
        at.top() >= gpui_kit::px(0.) && at.bottom() <= height
    };
    assert!(
        !seen(&mut cx, "log-container-35"),
        "too long for the window"
    );
    for _ in 0..35 {
        keys(&mut cx, "down");
    }
    assert!(seen(&mut cx, "log-container-35"));
    // Back from its log, the chooser opens on the same row.
    keys(&mut cx, "enter c");
    assert!(seen(&mut cx, "log-container-35"));
    for _ in 0..35 {
        keys(&mut cx, "up");
    }
    assert!(seen(&mut cx, "log-container-0"));
}

/// `r` is the later wish: an answer `p` was still waiting for must not undo it.
#[gpui_kit::test]
async fn a_late_answer_to_p_does_not_replace_a_reopened_log(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    keys(&mut cx, "l enter");
    let gate = cluster.hold_containers();
    keys(&mut cx, "p r");
    gate.release();
    cx.run_until_parked();
    let header = summary(&shell, &cx).header;
    assert!(!header.contains("(previous run)"), "{header}");
    let previous: Vec<bool> = cluster.log_requests().iter().map(|r| r.previous).collect();
    assert_eq!(previous, [false, false]);
}

#[gpui_kit::test]
async fn closing_the_log_view_cancels_the_read_of_its_containers(cx: &mut TestAppContext) {
    let (_shell, mut cx, cluster) = pod_panel(cx, 1).await;
    let idle = cluster.active_requests();
    let _gate = cluster.hold_containers();
    keys(&mut cx, "l");
    assert_eq!(cluster.active_requests(), idle + 1, "still being read");
    keys(&mut cx, "escape");
    assert_eq!(cluster.active_requests(), idle);
}

#[gpui_kit::test]
async fn the_end_of_a_log_has_its_level(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    for (end, level) in [
        (LogEnd::Finished, Level::Neutral),
        (LogEnd::Restarted, Level::Warning),
        (LogEnd::Failed(Failure::Forbidden("no".into())), Level::Bad),
    ] {
        keys(&mut cx, "l");
        assert_eq!(summary(&shell, &cx).level, Level::Neutral, "reading");
        cluster.end_log(LEDGER, "app", end);
        cx.run_until_parked();
        assert_eq!(summary(&shell, &cx).level, level);
        keys(&mut cx, "escape");
    }
}
