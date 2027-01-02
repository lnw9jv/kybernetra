mod common;

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    ClipboardItem, Entity, EntityInputHandler as _, KeyDownEvent, Keystroke, Modifiers,
    MouseButton, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size,
};
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput};
use kybernetra::health::Level;
use kybernetra::logs::LogEnd;
use kybernetra::session::Failure;
use kybernetra_app::MIN_WINDOW;
use kybernetra_app::shell::Shell;
use kybernetra_app::terminal::{TerminalSummary, TerminalView, row_parts};
use kybernetra_cluster::mock::{self, MockCluster};
use kybernetra_terminal::Terminal;

type Opened = (Entity<Shell>, VisualTestContext, MockCluster);

/// One key at a time, each once the previous one's work is done, and released.
fn keys(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        cx.simulate_modifiers_change(Modifiers::none());
    }
}

/// The details panel of the Pod in table row `row`: 1 is `checkout`, with two
/// containers, 2 is `ledger`, with one.
async fn pod_panel(cx: &mut TestAppContext, row: usize) -> Opened {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.record_exec_input();
    cx.simulate_keystrokes(":");
    cx.simulate_input("po");
    keys(&mut cx, "enter");
    for _ in 0..row {
        keys(&mut cx, "down");
    }
    keys(&mut cx, "enter");
    (shell, cx, cluster)
}

/// An open terminal in `ledger`.
async fn terminal(cx: &mut TestAppContext) -> Opened {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    keys(&mut cx, "t");
    assert!(said(&shell, &mut cx).starts_with("Connected"));
    (shell, cx, cluster)
}

fn view(shell: &Entity<Shell>, cx: &VisualTestContext) -> Entity<TerminalView> {
    let view = shell.read_with(cx, |shell, _| shell.terminal());
    view.expect("a terminal is open")
}

fn is_shown(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |shell, _| shell.terminal().is_some())
}

fn summary(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> TerminalSummary {
    view(shell, cx).update(cx, |view, _| view.summary())
}

fn said(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    summary(shell, cx).status
}

fn lines(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<String> {
    let rows = summary(shell, cx).screen.rows;
    let text: Vec<_> = rows.iter().map(|row| row.text()).collect();
    text.into_iter().filter(|line| !line.is_empty()).collect()
}

/// All bytes the shell was sent.
fn typed(cluster: &MockCluster) -> Vec<u8> {
    let input = cluster.exec_input(0).unwrap().into_iter();
    input
        .filter_map(|input| match input {
            ExecInput::Bytes(bytes) => Some(bytes),
            ExecInput::Resize { .. } => None,
        })
        .flatten()
        .collect()
}

fn print(cluster: &MockCluster, cx: &mut VisualTestContext, text: &str) {
    cluster.exec_say(0, ExecEvent::Output(text.into()));
    cx.run_until_parked();
}

#[gpui_kit::test]
async fn nothing_is_opened_before_a_container_is_chosen(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 1).await;
    keys(&mut cx, "t");
    let (labels, status) = shell.read_with(&cx, |s, _| s.picking()).unwrap();
    assert_eq!(labels, ["app, restarted 2 times", "migrate (init)"]);
    assert_eq!(status.as_deref(), Some("Which container?"));
    keys(&mut cx, ": escape");
    assert!(shell.read_with(&cx, |s, _| s.picking()).is_none());
    assert!(cluster.exec_requests().is_empty());

    keys(&mut cx, "t down enter");
    let requests = cluster.exec_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].container, "migrate");
    let header = summary(&shell, &mut cx).header;
    for part in ["staging", "payments", "checkout-7d9f-abcde", "migrate"] {
        assert!(header.contains(part), "{header}");
    }
}

#[gpui_kit::test]
async fn containers_that_cannot_be_read_open_nothing(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    cluster.fail_next_containers(LogEnd::Replaced);
    keys(&mut cx, "t enter");
    let (_, status) = shell.read_with(&cx, |s, _| s.picking()).unwrap();
    assert!(status.unwrap().starts_with("Replaced"));
    assert!(cluster.exec_requests().is_empty());
}

#[gpui_kit::test]
async fn every_key_goes_to_the_container(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    keys(
        &mut cx,
        "escape tab shift-tab up ctrl-c ctrl-r backspace pageup home f5 alt-left",
    );
    cx.simulate_input(":rtylก้");
    keys(&mut cx, "enter");
    let expected = [
        &b"\x1b\t\x1b[Z\x1b[A\x03\x12\x7f\x1b[5~\x1b[H\x1b[15~\x1b[1;3D"[..],
        ":rtylก้\r".as_bytes(),
    ]
    .concat();
    assert_eq!(typed(&cluster), expected);
    assert!(shell.read_with(&cx, |s, _| s.picker().is_none()));
    // A program may ask for arrows in another form.
    print(&cluster, &mut cx, "\x1b[?1h");
    keys(&mut cx, "up");
    assert!(typed(&cluster).ends_with(b"\x1bOA"));
}

#[gpui_kit::test]
async fn the_apps_keys_send_nothing_and_do_not_leave(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    let connects = cluster.connects();
    keys(
        &mut cx,
        "cmd-c cmd-k cmd-k cmd-r cmd-r cmd-x cmd-up cmd-down",
    );
    assert!(is_shown(&shell, &cx));
    assert_eq!(typed(&cluster), b"");
    assert_eq!(cluster.connects(), connects);
}

/// Not even those typed ahead: the Pod is not known to be the right one yet.
#[gpui_kit::test]
async fn nothing_is_sent_before_the_session_opens(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    let gate = cluster.hold_exec();
    keys(&mut cx, "t");
    assert!(said(&shell, &mut cx).starts_with("Connecting"));
    cx.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
    cx.simulate_input("rm");
    keys(&mut cx, "enter cmd-v");
    gate.release();
    cx.run_until_parked();
    assert!(said(&shell, &mut cx).starts_with("Connected"));
    assert_eq!(typed(&cluster), b"");
}

/// It may come from a Pod that only has the name of the one asked for.
#[gpui_kit::test]
async fn output_from_before_the_session_opens_is_not_shown(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    let gate = cluster.hold_exec();
    keys(&mut cx, "t");
    // The query would be answered, which is sending.
    print(&cluster, &mut cx, "too early\x1b[6n");
    assert!(lines(&shell, &mut cx).is_empty());
    gate.release();
    cx.run_until_parked();
    let lines = lines(&shell, &mut cx);
    assert!(lines[0].starts_with("Synthetic shell"), "{lines:?}");
    assert_eq!(typed(&cluster), b"");
}

#[gpui_kit::test]
async fn a_connection_that_just_ends_is_reported(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    let before = cluster.active_requests();
    // While it is opening, and once it is open.
    for index in 0..2 {
        let gate = cluster.hold_exec();
        keys(&mut cx, "t");
        if index == 1 {
            gate.release();
            cx.run_until_parked();
            assert!(said(&shell, &mut cx).starts_with("Connected"));
        }
        cluster.exec_hang_up(index);
        cx.run_until_parked();
        assert!(said(&shell, &mut cx).starts_with("The connection broke."));
        keys(&mut cx, "cmd-w");
        assert!(!is_shown(&shell, &cx), "nothing is left to warn about");
        assert_eq!(cluster.active_requests(), before);
    }
}

#[gpui_kit::test]
async fn closing_while_connecting_warns(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    let before = cluster.active_requests();
    let _gate = cluster.hold_exec();
    keys(&mut cx, "t");
    cx.simulate_modifiers_change(Modifiers::command());
    cx.simulate_keystrokes("cmd-w cmd-w");
    assert!(is_shown(&shell, &cx));
    assert!(said(&shell, &mut cx).contains("shell may"));
    cx.simulate_modifiers_change(Modifiers::none());
    keys(&mut cx, "cmd-w");
    assert!(!is_shown(&shell, &cx));
    assert_eq!(cluster.active_requests(), before);
}

#[gpui_kit::test]
async fn quitting_while_connecting_warns(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    let _gate = cluster.hold_exec();
    keys(&mut cx, "t cmd-1");
    cx.simulate_modifiers_change(Modifiers::command());
    cx.simulate_keystrokes("cmd-q cmd-q");
    assert!(shell.read_with(&cx, |shell, _| shell.is_quitting()));
    assert!(!cx.simulate_close());
    cx.simulate_modifiers_change(Modifiers::none());
    assert!(cx.simulate_close());
}

#[gpui_kit::test]
async fn closing_warns_once_and_ends_only_that_session(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    let before = cluster.active_requests();
    keys(&mut cx, "t");
    assert_eq!(cluster.active_requests(), before + 1);
    // Held down it is still the first press.
    cx.simulate_modifiers_change(Modifiers::command());
    cx.simulate_keystrokes("cmd-w cmd-w cmd-w");
    assert!(said(&shell, &mut cx).starts_with("This session is open"));
    cx.simulate_modifiers_change(Modifiers::none());
    // Going on typing takes it back.
    cx.simulate_input("x");
    assert!(said(&shell, &mut cx).starts_with("Connected"));
    keys(&mut cx, "cmd-w cmd-q");
    let quitting = shell.read_with(&cx, |shell, cx| shell.quit_warning(cx));
    assert!(quitting.unwrap().contains("1 terminal is open"));
    keys(&mut cx, "cmd-w");
    assert!(!is_shown(&shell, &cx));
    assert_eq!(cluster.active_requests(), before);
    // The keys are the panel's again.
    keys(&mut cx, "t");
    assert!(is_shown(&shell, &cx));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_buttons_open_and_close(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = pod_panel(cx, 2).await;
    let click = |cx: &mut VisualTestContext, name| {
        let at = cx.debug_bounds(name).unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    };
    // All five fit, however narrow the panel is.
    let (panel, button) = (
        cx.debug_bounds("details"),
        cx.debug_bounds("details-terminal"),
    );
    assert!(button.unwrap().right() <= panel.unwrap().right());
    click(&mut cx, "details-terminal");
    assert!(is_shown(&shell, &cx));
    click(&mut cx, "terminal-close");
    assert!(said(&shell, &mut cx).starts_with("This session is open"));
    click(&mut cx, "terminal-close");
    assert!(!is_shown(&shell, &cx));
}

/// Or keys would go to a container that cannot be seen.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_long_context_name_leaves_room_for_the_terminal(cx: &mut TestAppContext) {
    let (mut contexts, demo) = mock::demo();
    let cluster = demo.cluster(&contexts[0]).unwrap();
    contexts[0].name = "production-cluster-".repeat(200);
    let mut connector = mock::MockConnector::new();
    connector.add(&contexts[0], cluster);
    let store = common::writable_demo_store();
    let (shell, mut cx) = common::open_with_store(cx, contexts, Arc::new(connector), store).await;
    cx.simulate_resize(MIN_WINDOW);
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    cx.simulate_keystrokes(":");
    cx.simulate_input("po");
    keys(&mut cx, "enter down enter t");
    let row = cx.debug_bounds("terminal-container-1").unwrap();
    assert!(row.bottom() < MIN_WINDOW.height, "{row:?}");
    keys(&mut cx, "enter");
    let area = cx.debug_bounds("terminal").unwrap();
    assert!(area.bottom() <= MIN_WINDOW.height, "{area:?}");
    let rows = summary(&shell, &mut cx).screen.rows.len();
    assert!(rows >= 10, "{rows}");
}

#[gpui_kit::test]
async fn an_ended_session_keeps_its_screen_and_can_be_opened_anew(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    cx.simulate_input("sleep 9");
    cluster.exec_say(0, ExecEvent::Ended(ExecEnd::Lost));
    cx.run_until_parked();
    assert!(said(&shell, &mut cx).starts_with("The connection broke."));
    assert!(
        lines(&shell, &mut cx)
            .iter()
            .any(|l| l.ends_with("sleep 9"))
    );
    // An Enter still held from before opens nothing. Nor does text.
    let held = KeyDownEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
        is_held: true,
        prefer_character_input: false,
    };
    cx.simulate_event(held);
    cx.simulate_input("x");
    assert_eq!(cluster.exec_requests().len(), 1);
    keys(&mut cx, "enter");
    let requests = cluster.exec_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
    assert!(said(&shell, &mut cx).starts_with("Connected"));
    assert!(!lines(&shell, &mut cx).iter().any(|l| l.contains("sleep 9")));
    // An ended one closes without a warning.
    cluster.exec_say(1, ExecEvent::Ended(ExecEnd::Lost));
    cx.run_until_parked();
    keys(&mut cx, "cmd-w");
    assert!(!is_shown(&shell, &cx));
}

/// The Pod may be another by now. What the old one said last must not go for that.
#[gpui_kit::test]
async fn a_session_that_does_not_open_leaves_the_last_screen(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    print(&cluster, &mut cx, "last words");
    cluster.exec_say(0, ExecEvent::Ended(ExecEnd::Exited(137)));
    cx.run_until_parked();
    let before = lines(&shell, &mut cx);
    assert!(before.concat().contains("last words"), "{before:?}");
    let _gate = cluster.hold_exec();
    keys(&mut cx, "enter");
    assert!(said(&shell, &mut cx).starts_with("Connecting"));
    assert_eq!(lines(&shell, &mut cx), before);
    cluster.exec_say(1, ExecEvent::Ended(ExecEnd::Replaced));
    cx.run_until_parked();
    assert!(said(&shell, &mut cx).starts_with("Replaced"));
    assert_eq!(lines(&shell, &mut cx), before);
}

/// As in any terminal. The code is that of the last command, so it says
/// nothing about whether leaving was meant.
#[gpui_kit::test]
async fn leaving_the_shell_closes_the_terminal(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    let before = cluster.active_requests();
    let pod = cx.update(|_, cx| shell.read(cx).session().shown_detail());
    for leave in ["ctrl-d", "exit", "exit 1", "exit 130"] {
        keys(&mut cx, "down t"); // Enter would follow the link this highlights
        assert!(said(&shell, &mut cx).starts_with("Connected"));
        if leave == "ctrl-d" {
            keys(&mut cx, leave);
        } else {
            cx.simulate_input(leave);
            keys(&mut cx, "enter");
        }
        assert!(!is_shown(&shell, &cx), "{leave}");
        assert_eq!(cluster.active_requests(), before, "{leave}");
        // Back at the same Pod, which has the keys: the next round opens it.
        let shown = cx.update(|_, cx| shell.read(cx).session().shown_detail());
        assert_eq!(shown, pod, "{leave}");
    }
}

/// Nobody asked for these, so the reason must stay to be read.
/// A shell passes on the code of its last command, which may have been killed.
#[gpui_kit::test]
async fn ctrl_d_leaves_whatever_became_of_the_last_command(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    for (index, code) in [137, 143].into_iter().enumerate() {
        keys(&mut cx, "t");
        // With half a line typed the synthetic shell stays, and the test ends it.
        cx.simulate_input("x");
        keys(&mut cx, "ctrl-d");
        assert!(is_shown(&shell, &cx));
        cluster.exec_say(index, ExecEvent::Ended(ExecEnd::Exited(code)));
        cx.run_until_parked();
        assert!(!is_shown(&shell, &cx), "{code}");
    }
}

/// It also leaves programs such as Python, and the shell goes on. What ends that
/// much later was something else.
#[gpui_kit::test]
async fn an_old_ctrl_d_does_not_hide_why_a_shell_was_killed(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    for (index, (seconds, code, closes)) in [
        (4, 137, true), // a slow connection
        (6, 137, false),
        (600, 143, false),
        (600, 0, true), // not killed
    ]
    .into_iter()
    .enumerate()
    {
        keys(&mut cx, "t");
        cx.simulate_input("x");
        keys(&mut cx, "ctrl-d");
        cx.executor().advance_clock(Duration::from_secs(seconds));
        cluster.exec_say(index, ExecEvent::Ended(ExecEnd::Exited(code)));
        cx.run_until_parked();
        assert_eq!(!is_shown(&shell, &cx), closes, "{code} after {seconds} s");
        if !closes {
            let status = said(&shell, &mut cx);
            assert!(status.contains(&format!("code {code}")), "{status}");
            keys(&mut cx, "cmd-w");
        }
    }
}

/// A key the container never got is not why its shell ended.
#[gpui_kit::test]
async fn a_ctrl_d_that_was_not_sent_does_not_leave(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    let view = view(&shell, &cx);
    // All at once, so that the shell gets no turn to read.
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            for _ in 0..1000 {
                view.replace_text_in_range(None, "x", window, cx);
            }
        });
        window.dispatch_keystroke(Keystroke::parse("ctrl-d").unwrap(), cx);
        let status = view.update(cx, |view, _| view.summary().status);
        assert!(
            status.starts_with("The container is not reading"),
            "{status}"
        );
    });
    cx.run_until_parked();
    assert!(!typed(&cluster).contains(&4));
    cluster.exec_say(0, ExecEvent::Ended(ExecEnd::Exited(137)));
    cx.run_until_parked();
    assert!(said(&shell, &mut cx).starts_with("The shell ended with code 137."));
}

#[gpui_kit::test]
async fn a_shell_that_is_ended_by_others_stays(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    // It ends by itself before anything was typed.
    cluster.exec_say(0, ExecEvent::Ended(ExecEnd::Exited(1)));
    cx.run_until_parked();
    assert!(said(&shell, &mut cx).starts_with("The shell ended with code 1."));
    // It is killed, as when the container runs out of memory or is stopped.
    for (index, code) in [(1, 137), (2, 143)] {
        keys(&mut cx, "enter");
        // A Ctrl-D from before the last key is not what ended it.
        cx.simulate_input("x");
        keys(&mut cx, "ctrl-d");
        cx.simulate_input("y");
        cluster.exec_say(index, ExecEvent::Ended(ExecEnd::Exited(code)));
        cx.run_until_parked();
        let status = said(&shell, &mut cx);
        assert!(
            status.starts_with(&format!("The shell ended with code {code}.")),
            "{status}"
        );
    }
    // What was typed in one session says nothing about the next.
    keys(&mut cx, "enter");
    cluster.exec_say(3, ExecEvent::Ended(ExecEnd::Exited(1)));
    cx.run_until_parked();
    assert!(is_shown(&shell, &cx));
}

#[gpui_kit::test]
async fn every_end_is_told_apart(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
    let denied = "cannot create pods/exec in payments";
    keys(&mut cx, "t");
    for (index, (end, expected)) in [
        (ExecEnd::Exited(0), "The shell ended."),
        (ExecEnd::NoShell, "This container has no shell"),
        (ExecEnd::NotRunning, "The container is not running."),
        (ExecEnd::Gone, "Missing:"),
        (ExecEnd::Replaced, "Replaced:"),
        (ExecEnd::Lost, "The connection broke."),
        (
            ExecEnd::Failed(Failure::Forbidden(denied.into())),
            "Access denied: cannot create pods/exec in payments.",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        cluster.exec_say(index, ExecEvent::Ended(end));
        cx.run_until_parked();
        let status = said(&shell, &mut cx);
        assert!(status.starts_with(expected), "{status}");
        keys(&mut cx, "enter");
    }
}

#[gpui_kit::test]
async fn several_lines_are_pasted_only_when_asked_twice(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    let copy = |cx: &mut VisualTestContext, text: &str| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    };
    copy(&mut cx, "one");
    keys(&mut cx, "cmd-v");
    assert_eq!(typed(&cluster), b"one");

    copy(&mut cx, "a\r\nb\n");
    cx.simulate_modifiers_change(Modifiers::command());
    cx.simulate_keystrokes("cmd-v cmd-v cmd-v");
    let status = said(&shell, &mut cx);
    assert!(status.contains("press Enter 2 times"), "{status}");
    assert_eq!(typed(&cluster), b"one", "held down it is one press");
    cx.simulate_modifiers_change(Modifiers::none());
    // Another text is another question.
    copy(&mut cx, "c\nd");
    keys(&mut cx, "cmd-v");
    assert!(said(&shell, &mut cx).contains("press Enter once"));
    assert_eq!(typed(&cluster), b"one");
    keys(&mut cx, "cmd-v");
    assert_eq!(typed(&cluster), b"onec\rd");

    // A program that asked for it takes lines as text, and no way out of it.
    print(&cluster, &mut cx, "\x1b[?2004h");
    copy(&mut cx, "e\n\x1b[201~f");
    keys(&mut cx, "cmd-v");
    assert!(typed(&cluster).ends_with(b"d\x1b[200~e\n[201~f\x1b[201~"));
}

/// Only one of the two can be read, so only that one may be confirmed.
#[gpui_kit::test]
async fn a_warning_that_replaces_another_takes_it_back(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    cx.write_to_clipboard(ClipboardItem::new_string("one\ntwo".into()));
    keys(&mut cx, "cmd-w");
    assert!(said(&shell, &mut cx).contains("session is open"));
    keys(&mut cx, "cmd-v");
    assert!(said(&shell, &mut cx).starts_with("Not pasted yet"));
    keys(&mut cx, "cmd-w");
    assert!(is_shown(&shell, &cx), "closing was not warned about last");
    assert!(said(&shell, &mut cx).contains("session is open"));
    keys(&mut cx, "cmd-v");
    assert!(said(&shell, &mut cx).starts_with("Not pasted yet"));
    assert_eq!(typed(&cluster), b"");
    keys(&mut cx, "cmd-v");
    assert_eq!(typed(&cluster), b"one\rtwo");
    keys(&mut cx, "cmd-w cmd-w");
    assert!(!is_shown(&shell, &cx));
}

#[gpui_kit::test]
async fn output_can_be_selected_and_copied(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    print(&cluster, &mut cx, "\x1b[2J\x1b[Hget pods 漢字\r\nmore");
    let at = |cx: &VisualTestContext, x, y| view(&shell, cx).read_with(cx, |v, _| v.place(x, y));
    let (from, to) = (at(&cx, 4, 0), at(&cx, 1, 1));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(from, None, Modifiers::none());
    keys(&mut cx, "cmd-c");
    let copied = |cx: &mut VisualTestContext| cx.read_from_clipboard().unwrap().text().unwrap();
    assert_eq!(copied(&mut cx), "pods 漢字\nmo");
    assert_eq!(typed(&cluster), b"");
    // A plain click selects nothing, and nothing copied leaves the clipboard.
    cx.simulate_click(from, Modifiers::none());
    keys(&mut cx, "cmd-c");
    assert_eq!(copied(&mut cx), "pods 漢字\nmo");
    // Nor does a program get to it.
    print(&cluster, &mut cx, "\x1b]52;c;aGFja2Vk\x07\x1b]52;c;?\x07");
    assert_eq!(copied(&mut cx), "pods 漢字\nmo");
    assert_eq!(typed(&cluster), b"");
}

#[gpui_kit::test]
async fn the_terminals_own_answers_reach_the_program(cx: &mut TestAppContext) {
    let (_, mut cx, cluster) = terminal(cx).await;
    print(&cluster, &mut cx, "\x1b[H\x1b[6n");
    assert_eq!(typed(&cluster), b"\x1b[1;1R");
}

#[gpui_kit::test]
async fn the_container_learns_the_last_size(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    for step in 0..10 {
        cx.simulate_resize(size(
            px(800. + 40. * step as f32),
            px(600. + 20. * step as f32),
        ));
    }
    cx.run_until_parked();
    let last = cluster.exec_input(0).unwrap().pop().unwrap();
    let rows = summary(&shell, &mut cx).screen;
    let (columns, rows) = (rows.cols, rows.rows.len() as u16);
    assert_eq!(last, ExecInput::Resize { columns, rows });
    assert!(columns > 100 && rows > 30, "{columns} x {rows}");
}

#[gpui_kit::test]
async fn composed_text_is_sent_once_it_is_finished(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    let view = view(&shell, &cx);
    let compose = |cx: &mut VisualTestContext, text: &str, done: bool| {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| match done {
                true => view.replace_text_in_range(None, text, window, cx),
                false => view.replace_and_mark_text_in_range(None, text, None, window, cx),
            })
        });
        cx.run_until_parked();
    };
    compose(&mut cx, "かん", false);
    keys(&mut cx, "enter backspace left escape");
    assert_eq!(typed(&cluster), b"");
    compose(&mut cx, "漢", true);
    keys(&mut cx, "enter");
    assert_eq!(typed(&cluster), "漢\r".as_bytes());
}

#[gpui_kit::test]
async fn a_scrolled_view_stays_until_the_user_types(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    let text: String = (0..200).map(|i| format!("line {i}\r\n")).collect();
    print(&cluster, &mut cx, &text);
    keys(&mut cx, "cmd-up");
    let before = lines(&shell, &mut cx);
    assert!(said(&shell, &mut cx).contains("lines back"));
    print(&cluster, &mut cx, "more\r\n");
    assert_eq!(lines(&shell, &mut cx), before);
    cx.simulate_input("x");
    assert!(lines(&shell, &mut cx).contains(&"more".into()));
    assert!(said(&shell, &mut cx).starts_with("Connected"));
}

#[gpui_kit::test]
async fn the_wheel_scrolls_by_whole_lines(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    let text: String = (0..200).map(|i| format!("line {i}\r\n")).collect();
    print(&cluster, &mut cx, &text);
    let position = view(&shell, &cx).read_with(&cx, |view, _| view.place(5, 5));
    // A line is 18 px high. What is left of one counts for the next.
    for (y, expected) in [
        (10., "Connected."),
        (10., "1 line back."),
        (34., "3 lines back."),
        (-36., "1 line back."),
        (-1000., "Connected."),
    ] {
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), px(y))),
            ..Default::default()
        });
        cx.run_until_parked();
        let status = said(&shell, &mut cx);
        assert!(status.starts_with(expected), "{y}: {status}");
    }
    assert_eq!(typed(&cluster), b"");
}

#[gpui_kit::test]
async fn a_container_that_does_not_read_is_pointed_out(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = terminal(cx).await;
    let view = view(&shell, &cx);
    // All at once, so that the shell gets no turn.
    let status = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            for _ in 0..1000 {
                view.replace_text_in_range(None, "x", window, cx);
            }
            view.summary().status
        })
    });
    assert!(
        status.starts_with("The container is not reading"),
        "{status}"
    );
}

#[gpui_kit::test]
async fn a_flood_of_output_ends_and_leaves_the_terminal_usable(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    cx.simulate_input("flood");
    let start = std::time::Instant::now();
    keys(&mut cx, "enter");
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    cx.simulate_input("size");
    keys(&mut cx, "enter");
    let lines = lines(&shell, &mut cx);
    assert!(lines[lines.len() - 2].contains(" x "), "{lines:?}");
    keys(&mut cx, "cmd-w cmd-w");
    assert!(!is_shown(&shell, &cx));
    drop(cluster);
}

/// A closed one must not be kept alive by its own work.
#[gpui_kit::test]
async fn a_closed_terminal_is_freed(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = terminal(cx).await;
    let weak = view(&shell, &cx).downgrade();
    keys(&mut cx, "cmd-w cmd-w");
    cx.run_until_parked();
    assert!(weak.upgrade().is_none());
}

/// M1 deferred terminals because text drifted: what follows CJK or emoji was
/// drawn too far left.
#[test]
fn a_marker_is_drawn_at_its_column_after_any_script() {
    for text in ["ascii", "漢字かなカナ", "🙂👩‍💻🇹🇭👍🏽", "สวัสดี ที่นี่", "한국어"]
    {
        let mut terminal = Terminal::new(40, 2).unwrap();
        terminal.write(format!("{text}\x1b[21G|x").as_bytes());
        let (_, pieces) = row_parts(&terminal.snapshot().rows[0]);
        let last = pieces.last().unwrap();
        assert_eq!((last.column, last.text.as_str()), (20, "|x"), "{text}");
        if !text.is_ascii() {
            assert!(
                pieces
                    .iter()
                    .all(|p| p.text.is_ascii() || p.run.len == p.text.len())
            );
            assert!(pieces.len() > 3, "{text}: each by itself");
        }
    }
}

#[test]
fn styles_and_selection_are_drawn() {
    let mut terminal = Terminal::new(40, 2).unwrap();
    terminal.write(b"a\x1b[7mb\x1b[0m\x1b[4m \x1b[0m\x1b[8mhid\x1b[0m\x1b[41mc d\x1b[0m");
    terminal.select(terminal.point(0, 0), terminal.point(0, 0));
    let (patches, pieces) = row_parts(&terminal.snapshot().rows[0]);
    let text: Vec<_> = pieces.iter().map(|p| (p.column, p.text.as_str())).collect();
    assert_eq!(text, [(0, "a"), (1, "b"), (2, " "), (6, "c"), (8, "d")]);
    let patches: Vec<_> = patches.iter().map(|p| (p.column, p.columns)).collect();
    assert_eq!(patches, [(0, 1), (1, 1), (6, 3)]);
    assert!(pieces[2].run.underline.is_some());
    assert_ne!(pieces[0].run.color, pieces[1].run.color);
}

/// Where a click lands is where the cell is drawn.
#[gpui_kit::test]
async fn a_double_click_selects_the_word_under_it(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = terminal(cx).await;
    print(&cluster, &mut cx, "\x1b[2J\x1b[H漢字 checkout-7d9f ok");
    let at = view(&shell, &cx).read_with(&cx, |v, _| v.place(7, 0)) + point(px(2.), px(2.));
    cx.simulate_event(gpui_kit::MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        click_count: 2,
        ..Default::default()
    });
    keys(&mut cx, "cmd-c");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("checkout-7d9f"));
}

#[gpui_kit::test]
async fn what_a_terminal_says_has_its_level(cx: &mut TestAppContext) {
    for (end, level) in [
        (ExecEnd::Lost, Level::Warning),
        (ExecEnd::NoShell, Level::Bad),
    ] {
        let (shell, mut cx, cluster) = pod_panel(cx, 2).await;
        keys(&mut cx, "t");
        assert_eq!(summary(&shell, &mut cx).level, Level::Neutral);
        keys(&mut cx, "cmd-w");
        assert_eq!(summary(&shell, &mut cx).level, Level::Warning, "asks first");
        cluster.exec_say(0, ExecEvent::Ended(end));
        cx.run_until_parked();
        assert_eq!(summary(&shell, &mut cx).level, level);
    }
}
