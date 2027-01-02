//! Several terminals at once, next to the rest of the app.

mod common;

use gpui_kit::{
    ClipboardItem, Entity, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, OperatingSystem,
    TestAppContext, VisualTestContext,
};
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput};
use kybernetra_app::MIN_WINDOW;
use kybernetra_app::shell::Shell;
use kybernetra_app::yaml::Stage;
use kybernetra_cluster::mock::{self, MockCluster};
use std::sync::Arc;

type Opened = (Entity<Shell>, VisualTestContext, [MockCluster; 2]);

/// One key at a time, each once the previous one's work is done, and released.
fn keys(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        // macOS tells of no key coming up while Cmd is down.
        if !key.starts_with("cmd-") {
            let keystroke = Keystroke::parse_with_os(key, OperatingSystem::Mac).unwrap();
            cx.simulate_event(KeyUpEvent { keystroke });
        }
        cx.simulate_modifiers_change(Modifiers::none());
    }
}

/// Both demo contexts, `staging` chosen.
async fn open(cx: &mut TestAppContext) -> Opened {
    let (contexts, connector) = mock::demo();
    let clusters = [0, 1].map(|ix| connector.cluster(&contexts[ix]).unwrap());
    clusters.iter().for_each(MockCluster::record_exec_input);
    clusters[1].delay(Default::default());
    let store = common::writable_demo_store();
    let (shell, mut cx) = common::open_with_store(cx, contexts, Arc::new(connector), store).await;
    keys(&mut cx, "enter");
    (shell, cx, clusters)
}

/// The details panel of a Pod, from the table of any kind.
fn go_to_pod(cx: &mut VisualTestContext, row: usize) {
    cx.simulate_keystrokes(":");
    cx.simulate_input("po");
    keys(cx, "enter");
    for _ in 0..row {
        keys(cx, "down");
    }
    keys(cx, "enter");
}

/// A terminal in `ledger` on `staging` in tab 1, one in `slow-checkout` on
/// `mock-slow` in tab 2, and that one shown.
async fn two(cx: &mut TestAppContext) -> Opened {
    let (shell, mut cx, clusters) = open(cx).await;
    go_to_pod(&mut cx, 2);
    keys(&mut cx, "t cmd-1 cmd-k down enter");
    go_to_pod(&mut cx, 1);
    keys(&mut cx, "t");
    assert_eq!(shown(&shell, &cx), 2);
    (shell, cx, clusters)
}

fn tabs(shell: &Entity<Shell>, cx: &VisualTestContext) -> (Vec<String>, usize) {
    shell.read_with(cx, |shell, cx| shell.tabs(cx))
}

fn shown(shell: &Entity<Shell>, cx: &VisualTestContext) -> usize {
    tabs(shell, cx).1
}

fn count(shell: &Entity<Shell>, cx: &VisualTestContext) -> usize {
    tabs(shell, cx).0.len() - 1
}

/// The header, status and screen of the terminal shown.
fn terminal(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (String, String, String) {
    let view = shell.read_with(cx, |shell, _| shell.terminal()).unwrap();
    let shown = view.update(cx, |view, _| view.summary());
    let rows: Vec<_> = shown.screen.rows.iter().map(|row| row.text()).collect();
    (shown.header, shown.status, rows.join("\n"))
}

/// The access the terminal shown reads for its badge.
fn terminal_access(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
) -> kybernetra::cluster::Access {
    let view = shell.read_with(cx, |shell, _| shell.terminal()).unwrap();
    view.update(cx, |view, _| view.summary().access)
}

/// All a shell was sent, as text.
fn typed(cluster: &MockCluster, index: usize) -> String {
    let bytes = cluster.exec_input(index).unwrap().into_iter();
    let bytes = bytes.filter_map(|input| match input {
        ExecInput::Bytes(bytes) => Some(bytes),
        ExecInput::Resize { .. } => None,
    });
    String::from_utf8(bytes.flatten().collect()).unwrap()
}

fn warning(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, cx| {
        shell.is_quitting().then(|| shell.quit_warning(cx))?
    })
}

fn details_focused(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| shell.read(cx).details_focus().is_focused(window))
}

#[gpui_kit::test]
async fn each_terminal_shows_and_reaches_only_its_own(cx: &mut TestAppContext) {
    let (shell, mut cx, [staging, slow]) = two(cx).await;
    let (labels, _) = tabs(&shell, &cx);
    assert_eq!(
        labels,
        [
            "Resources",
            "ledger-5c4b-fghij, app, staging (demo)",
            "slow-checkout-6b8d-xk2lm, app, mock-slow (demo)"
        ]
    );
    // Typed right after changing tabs, without waiting for anything.
    cx.simulate_input("b");
    cx.simulate_keystrokes("cmd-2");
    cx.simulate_input("a");
    cx.simulate_keystrokes("cmd-3");
    cx.simulate_input("bb");
    keys(&mut cx, "cmd-2");
    cx.simulate_input("aa");
    assert_eq!(typed(&staging, 0), "aaa");
    assert_eq!(typed(&slow, 0), "bbb");
    let (header, _, screen) = terminal(&shell, &mut cx);
    assert!(header.contains("staging") && header.contains("ledger"));
    assert!(
        screen.contains("aaa") && !screen.contains("b\n"),
        "{screen}"
    );
    // Output goes to its own tab, shown or not.
    slow.exec_say(0, ExecEvent::Output(b"from slow".into()));
    cx.run_until_parked();
    assert!(!terminal(&shell, &mut cx).2.contains("from slow"));
    keys(&mut cx, "cmd-3");
    let (header, _, screen) = terminal(&shell, &mut cx);
    assert!(header.contains("mock-slow") && screen.contains("from slow"));
}

#[gpui_kit::test]
async fn a_terminal_outlives_what_happens_in_resources(cx: &mut TestAppContext) {
    let (shell, mut cx, [staging, slow]) = two(cx).await;
    let before = tabs(&shell, &cx).0;
    // Reconnect, and go to the other context.
    keys(&mut cx, "cmd-1 cmd-r cmd-k up enter cmd-r");
    assert_eq!(tabs(&shell, &cx), (before, 0));
    // A terminal on each, and the table on `staging`.
    assert_eq!((staging.active_requests(), slow.active_requests()), (2, 1));
    keys(&mut cx, "cmd-2");
    cx.simulate_input("a");
    // In a terminal these do nothing.
    let connects = staging.connects();
    keys(&mut cx, "cmd-k cmd-r cmd-k");
    assert_eq!((shown(&shell, &cx), staging.connects()), (1, connects));
    keys(&mut cx, "cmd-3");
    cx.simulate_input("b");
    assert_eq!(
        (typed(&staging, 0), typed(&slow, 0)),
        ("a".into(), "b".into())
    );
    assert_eq!(staging.exec_requests().len(), 1);
}

#[gpui_kit::test]
async fn closing_a_tab_ends_only_its_session(cx: &mut TestAppContext) {
    let (shell, mut cx, [staging, slow]) = two(cx).await;
    keys(&mut cx, "cmd-1 cmd-k cmd-2 cmd-w");
    assert!(
        terminal(&shell, &mut cx)
            .1
            .starts_with("This session is open")
    );
    // The warning is for this one alone.
    keys(&mut cx, "cmd-3 cmd-w");
    assert_eq!(count(&shell, &cx), 2);
    keys(&mut cx, "cmd-w");
    // Not on to the other terminal, where more keys would do harm.
    assert_eq!((count(&shell, &cx), shown(&shell, &cx)), (1, 0));
    // One terminal, and the table of the context in Resources.
    assert_eq!((staging.active_requests(), slow.active_requests()), (1, 1));
    // Cmd-W does nothing in Resources.
    keys(&mut cx, "cmd-w cmd-w");
    assert_eq!(count(&shell, &cx), 1);
    keys(&mut cx, "cmd-2");
    cx.simulate_input("a");
    assert_eq!(typed(&staging, 0), "a");
}

#[gpui_kit::test]
async fn the_keys_go_around_the_tabs(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = two(cx).await;
    for (key, tab) in [
        ("cmd-}", 0),
        ("cmd-}", 1),
        ("cmd-}", 2),
        ("cmd-{", 1),
        ("cmd-{", 0),
        ("cmd-{", 2),
        ("cmd-9", 2), // there is none
        ("cmd-1", 0),
        ("cmd-1", 0),
        ("cmd-3", 2),
    ] {
        keys(&mut cx, key);
        assert_eq!(shown(&shell, &cx), tab, "{key}");
    }
}

/// `exit` with a finger still on Enter: it must not follow a link, open a row
/// or break a line of a draft.
#[gpui_kit::test]
async fn the_key_that_left_a_shell_does_nothing_after(cx: &mut TestAppContext) {
    let (shell, mut cx, [staging, _]) = open(cx).await;
    go_to_pod(&mut cx, 2);
    keys(&mut cx, "t cmd-1 y e cmd-2");
    let text = |cx: &VisualTestContext| {
        shell
            .read_with(cx, |shell, cx| shell.yaml_summary(cx))
            .unwrap()
            .text
    };
    let before = text(&cx);
    let key = |key| Keystroke::parse(key).unwrap();
    let held = |key| KeyDownEvent {
        keystroke: key,
        is_held: true,
        prefer_character_input: false,
    };
    cx.simulate_input("exit");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!((count(&shell, &cx), shown(&shell, &cx)), (0, 0));
    for _ in 0..3 {
        cx.simulate_event(held(key("enter")));
    }
    assert_eq!(text(&cx), before);
    // Let go, the keys are the draft's again.
    cx.simulate_event(KeyUpEvent {
        keystroke: key("enter"),
    });
    cx.run_until_parked();
    keys(&mut cx, "cmd-down");
    cx.simulate_input("x");
    assert_eq!(text(&cx), format!("{before}x"));
    assert_eq!(staging.active_requests(), 1);
}

/// Typed fast, the `t` of `exit` comes up only after Enter went down.
#[gpui_kit::test]
async fn another_key_coming_up_does_not_free_a_held_enter(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    go_to_pod(&mut cx, 2);
    keys(&mut cx, "down");
    let panel = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            assert!(shell.highlighted_link().is_some(), "Enter would follow it");
            shell.session().shown_detail()
        })
    };
    let before = panel(&cx);
    let up = |key| KeyUpEvent {
        keystroke: Keystroke::parse(key).unwrap(),
    };
    for (typed, last) in [("exit", "enter"), ("", "ctrl-d")] {
        keys(&mut cx, "t");
        cx.simulate_input(typed);
        cx.simulate_keystrokes(last);
        cx.run_until_parked();
        assert_eq!(count(&shell, &cx), 0);
        cx.simulate_event(up("t"));
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke::parse(last).unwrap(),
            is_held: true,
            prefer_character_input: false,
        });
        cx.run_until_parked();
        assert_eq!(panel(&cx), before, "{last}");
        assert!(!details_focused(&shell, &mut cx), "{last} is still down");
        cx.simulate_event(up(last));
        cx.run_until_parked();
        assert!(details_focused(&shell, &mut cx), "{last} came up");
    }
}

/// The key may have come up before the shell was gone. Then the next one is
/// not lost.
#[gpui_kit::test]
async fn the_first_new_key_after_a_shell_counts(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    go_to_pod(&mut cx, 2);
    keys(&mut cx, "t");
    cx.simulate_keystrokes("ctrl-d");
    cx.run_until_parked();
    assert_eq!(count(&shell, &cx), 0);
    keys(&mut cx, "l");
    assert!(shell.read_with(&cx, |shell, _| shell.log_summary().is_some()));
}

/// Nothing was pressed in Resources, so what had the keys has not changed.
#[gpui_kit::test]
async fn passing_through_resources_keeps_the_keys_where_they_were(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    go_to_pod(&mut cx, 2);
    keys(&mut cx, "t cmd-1 t");
    cx.simulate_keystrokes("ctrl-d");
    cx.run_until_parked();
    assert_eq!((count(&shell, &cx), shown(&shell, &cx)), (1, 0));
    keys(&mut cx, "cmd-2 cmd-1");
    assert!(details_focused(&shell, &mut cx));
}

/// Only a refusal goes away by itself: a question is still to be answered.
#[gpui_kit::test]
async fn a_question_stays_while_another_terminal_closes(cx: &mut TestAppContext) {
    let (shell, mut cx, [staging, _]) = open(cx).await;
    go_to_pod(&mut cx, 1);
    keys(&mut cx, "t enter cmd-1 t down cmd-2 cmd-w cmd-w");
    let (labels, _) = shell.read_with(&cx, |shell, _| shell.picking()).unwrap();
    assert_eq!(labels.len(), 2);
    keys(&mut cx, "enter");
    assert_eq!(staging.exec_requests()[1].container, "migrate");
}

#[gpui_kit::test]
async fn resources_is_as_it_was(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    go_to_pod(&mut cx, 2);
    keys(&mut cx, "t cmd-1");
    assert!(details_focused(&shell, &mut cx));
    // The table instead of the panel.
    keys(&mut cx, "tab cmd-2 cmd-1");
    assert!(!details_focused(&shell, &mut cx));
    keys(&mut cx, "shift-tab cmd-2 cmd-1");
    assert!(details_focused(&shell, &mut cx));
    // A draft, and its keys.
    keys(&mut cx, "y e cmd-2 cmd-1 cmd-down");
    cx.simulate_input("x: 1");
    let yaml = |cx: &VisualTestContext| {
        shell
            .read_with(cx, |shell, cx| shell.yaml_summary(cx))
            .unwrap()
    };
    let text = yaml(&cx).text;
    assert!(text.contains("x: 1"));
    keys(&mut cx, "cmd-2 cmd-1 cmd-enter cmd-2 cmd-1");
    assert_eq!((yaml(&cx).stage, yaml(&cx).text), (Stage::Review, text));
    // The picker closes, and `:` opens it again.
    keys(&mut cx, "escape escape escape escape escape :");
    assert!(shell.read_with(&cx, |shell, _| shell.picker().is_some()));
    keys(&mut cx, "cmd-2");
    assert!(shell.read_with(&cx, |shell, _| shell.picker().is_none()));
    keys(&mut cx, "cmd-1 :");
    assert!(shell.read_with(&cx, |shell, _| shell.picker().is_some()));
}

/// One started in Resources must not come up under what is typed elsewhere.
#[gpui_kit::test]
async fn a_late_list_of_containers_opens_nothing_unseen(cx: &mut TestAppContext) {
    let (shell, mut cx, [staging, _]) = open(cx).await;
    go_to_pod(&mut cx, 2);
    keys(&mut cx, "t cmd-1");
    let gate = staging.hold_containers();
    keys(&mut cx, "t cmd-2");
    gate.release();
    cx.run_until_parked();
    cx.simulate_input("a");
    assert_eq!((count(&shell, &cx), shown(&shell, &cx)), (1, 1));
    assert_eq!(typed(&staging, 0), "a");
    keys(&mut cx, "cmd-1 enter");
    assert_eq!((count(&shell, &cx), shown(&shell, &cx)), (2, 2));
}

#[gpui_kit::test]
async fn a_ninth_terminal_is_refused(cx: &mut TestAppContext) {
    let (shell, mut cx, [staging, _]) = open(cx).await;
    go_to_pod(&mut cx, 2);
    for _ in 0..8 {
        keys(&mut cx, "t cmd-1");
    }
    assert_eq!(count(&shell, &cx), 8);
    keys(&mut cx, "t enter");
    let (_, status) = shell.read_with(&cx, |shell, _| shell.picking()).unwrap();
    assert!(status.unwrap().starts_with("8 terminals are open"));
    assert_eq!(staging.exec_requests().len(), 8);
    // Once one is closed the refusal is gone, and the panel has the keys.
    keys(&mut cx, "cmd-9 cmd-w cmd-w");
    assert!(shell.read_with(&cx, |shell, _| shell.picking().is_none()));
    keys(&mut cx, "t");
    assert_eq!((count(&shell, &cx), shown(&shell, &cx)), (8, 8));
}

/// It went on in the background, so what it said last has not been read.
#[gpui_kit::test]
async fn a_hidden_terminal_stays_when_its_shell_ends(cx: &mut TestAppContext) {
    let (shell, mut cx, [_, slow]) = two(cx).await;
    cx.simulate_input("x");
    keys(&mut cx, "cmd-2");
    slow.exec_say(0, ExecEvent::Output(b"last words".into()));
    slow.exec_say(0, ExecEvent::Ended(ExecEnd::Exited(0)));
    cx.run_until_parked();
    let (labels, shown) = tabs(&shell, &cx);
    assert_eq!(shown, 1);
    assert!(
        labels[2].ends_with("ended, app, mock-slow (demo)"),
        "{labels:?}"
    );
    keys(&mut cx, "cmd-3");
    let (_, status, screen) = terminal(&shell, &mut cx);
    assert!(status.starts_with("The shell ended.") && screen.contains("last words"));
    keys(&mut cx, "cmd-w");
    assert_eq!(count(&shell, &cx), 1);
}

#[gpui_kit::test]
async fn quitting_warns_once_for_all(cx: &mut TestAppContext) {
    let (shell, mut cx, [_, slow]) = two(cx).await;
    // From any tab, and a held key is one press.
    for tab in ["cmd-1", "cmd-2"] {
        keys(&mut cx, tab);
        assert_eq!(warning(&shell, &cx), None);
        cx.simulate_modifiers_change(Modifiers::command());
        cx.simulate_keystrokes("cmd-q cmd-q");
        let text = warning(&shell, &cx).unwrap();
        assert!(text.contains("2 terminals are open"), "{text}");
        assert!(text.contains("shells may keep running"), "{text}");
        cx.simulate_modifiers_change(Modifiers::none());
    }
    // Typing takes it back.
    cx.simulate_input("x");
    assert_eq!(warning(&shell, &cx), None);
    // A draft nobody sees is named too, also when it is all there is.
    keys(&mut cx, "cmd-1 y e cmd-down");
    cx.simulate_input("x: 1");
    keys(&mut cx, "cmd-2 cmd-q");
    let text = warning(&shell, &cx).unwrap();
    assert!(
        text.contains("2 terminals") && text.contains("YAML"),
        "{text}"
    );
    keys(&mut cx, "cmd-w cmd-w cmd-2");
    slow.exec_say(0, ExecEvent::Ended(ExecEnd::Lost));
    cx.run_until_parked();
    keys(&mut cx, "cmd-q");
    let text = warning(&shell, &cx).unwrap();
    assert!(
        !text.contains("terminal") && text.contains("YAML"),
        "{text}"
    );
    // In its own view the draft speaks for itself.
    keys(&mut cx, "cmd-1 cmd-q");
    assert_eq!(warning(&shell, &cx), None);
    let yaml = shell
        .read_with(&cx, |shell, cx| shell.yaml_summary(cx))
        .unwrap();
    assert!(yaml.status.unwrap().contains("Cmd-Q"));
}

/// Whether it lets go, not only what it says. The test platform cannot quit, but
/// the window's button asks the same question.
#[gpui_kit::test]
async fn quitting_takes_a_second_press(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = two(cx).await;
    for tab in ["cmd-1", "cmd-2"] {
        keys(&mut cx, tab);
        assert!(!cx.simulate_close(), "{tab}: the first click only warns");
        assert!(warning(&shell, &cx).is_some());
        // Typing takes the warning back, and with it the first click.
        keys(&mut cx, "escape");
        assert_eq!(warning(&shell, &cx), None, "{tab}");
        cx.simulate_modifiers_change(Modifiers::command());
        cx.simulate_keystrokes("cmd-q cmd-q");
        assert!(!cx.simulate_close(), "{tab}: Cmd is still down");
        keys(&mut cx, "escape");
    }
    keys(&mut cx, "cmd-q");
    assert!(cx.simulate_close(), "warned, and let go");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn tabs_can_be_clicked(cx: &mut TestAppContext) {
    let (shell, mut cx, [staging, slow]) = two(cx).await;
    let click = |cx: &mut VisualTestContext, name: &'static str| {
        let at = cx.debug_bounds(name).unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    };
    click(&mut cx, "tab-1");
    cx.simulate_input("a");
    assert_eq!(typed(&staging, 0), "a");
    // The cross of a hidden tab shows it, to ask there.
    click(&mut cx, "tab-close-2");
    assert_eq!((count(&shell, &cx), shown(&shell, &cx)), (2, 2));
    assert!(
        terminal(&shell, &mut cx)
            .1
            .starts_with("This session is open")
    );
    click(&mut cx, "tab-close-2");
    assert_eq!((count(&shell, &cx), shown(&shell, &cx)), (1, 0));
    assert_eq!(slow.exec_requests().len(), 1);
    click(&mut cx, "tab-1");
    assert_eq!(shown(&shell, &cx), 1);
    click(&mut cx, "tab-0");
    assert_eq!(shown(&shell, &cx), 0);
}

/// All tabs, and only the shown terminal's cluster above it.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn nine_tabs_fit_the_smallest_window(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    cx.simulate_resize(MIN_WINDOW);
    assert!(cx.debug_bounds("tab-0").is_none(), "no row for nothing");
    go_to_pod(&mut cx, 2);
    for _ in 0..8 {
        keys(&mut cx, "t cmd-1");
    }
    assert!(cx.debug_bounds("title-state").is_some());
    keys(&mut cx, "cmd-9 cmd-q");
    assert!(cx.debug_bounds("title-state").is_none());
    for ix in 1..=8 {
        let name = format!("tab-close-{ix}").leak();
        let close = cx.debug_bounds(name).unwrap();
        assert!(close.right() <= MIN_WINDOW.width, "{ix}: {close:?}");
    }
    assert!(cx.debug_bounds("quit-warning").is_some());
    let area = cx.debug_bounds("terminal").unwrap();
    assert!(area.bottom() <= MIN_WINDOW.height, "{area:?}");
    let rows = terminal(&shell, &mut cx).2.split('\n').count();
    assert!(rows >= 20, "{rows}");
}

/// A hidden terminal costs the one on screen nothing it would notice.
#[gpui_kit::test]
async fn a_flood_in_a_hidden_tab_leaves_the_shown_one_usable(cx: &mut TestAppContext) {
    let (shell, mut cx, [staging, slow]) = two(cx).await;
    cx.simulate_input("flood");
    keys(&mut cx, "enter cmd-2");
    cx.write_to_clipboard(ClipboardItem::new_string("size".into()));
    keys(&mut cx, "cmd-v enter");
    assert!(terminal(&shell, &mut cx).2.contains(" x "));
    assert_eq!(typed(&staging, 0), "size\r");
    keys(&mut cx, "cmd-3 cmd-w cmd-w");
    assert_eq!((count(&shell, &cx), slow.exec_requests().len()), (1, 1));
}

/// The Cmd-W that closed a terminal must not go on to close the panel.
#[gpui_kit::test]
async fn a_held_cmd_w_closes_only_the_terminal(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    go_to_pod(&mut cx, 2);
    keys(&mut cx, "t cmd-w");
    cx.simulate_modifiers_change(gpui_kit::Modifiers::command());
    let press = |cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("cmd-w");
        cx.run_until_parked();
    };
    let panel = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.session().detail().is_some());
    for _ in 0..4 {
        press(&mut cx);
    }
    assert_eq!(count(&shell, &cx), 0);
    assert!(panel(&cx));
    cx.simulate_modifiers_change(gpui_kit::Modifiers::none());
    press(&mut cx);
    assert!(!panel(&cx));
}

/// A click holds no key down, so the next Cmd-W is a new one.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn after_closing_by_mouse_cmd_w_counts(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    go_to_pod(&mut cx, 2);
    keys(&mut cx, "t");
    for _ in 0..2 {
        let close = cx.debug_bounds("terminal-close").unwrap().center();
        cx.simulate_click(close, gpui_kit::Modifiers::none());
        cx.run_until_parked();
    }
    assert_eq!(count(&shell, &cx), 0);
    assert!(shell.read_with(&cx, |s, _| s.session().detail().is_some()));
    keys(&mut cx, "cmd-w");
    assert!(shell.read_with(&cx, |s, _| s.session().detail().is_none()));
}

#[gpui_kit::test]
async fn turning_on_ends_every_terminal_of_the_cluster_and_no_other(cx: &mut TestAppContext) {
    let (contexts, connector) = mock::demo();
    let clusters = [0, 1].map(|ix| connector.cluster(&contexts[ix]).unwrap());
    clusters.iter().for_each(MockCluster::record_exec_input);
    clusters[1].set_identity(mock::demo_identity("staging"));
    clusters[1].delay(Default::default());
    let store = common::writable_demo_store();
    let (shell, mut cx) = common::open_with_store(cx, contexts, Arc::new(connector), store).await;
    keys(&mut cx, "enter");
    go_to_pod(&mut cx, 2);
    keys(&mut cx, "t cmd-1 cmd-k down enter");
    go_to_pod(&mut cx, 1);
    keys(&mut cx, "t");
    assert_eq!(shown(&shell, &cx), 2);

    keys(&mut cx, "cmd-1");
    keys(&mut cx, "cmd-l");
    assert!(matches!(
        shell.read_with(&cx, |s, _| s.access().clone()),
        kybernetra::cluster::Access::Writable(_)
    ));
    keys(&mut cx, "cmd-l");
    assert!(matches!(
        shell.read_with(&cx, |s, _| s.access().clone()),
        kybernetra::cluster::Access::ReadOnly(Some(_))
    ));

    let ended = "Read-only was turned on. This terminal ended; what ran may still be running. Enter tries again.";
    let (labels, _) = tabs(&shell, &cx);
    assert!(labels[1].contains("ended, "), "{:?}", labels);
    assert!(labels[2].contains("ended, "), "{:?}", labels);
    keys(&mut cx, "cmd-2");
    let (_, status, screen) = terminal(&shell, &mut cx);
    assert_eq!(status, ended);
    assert!(screen.contains("Synthetic shell"), "{screen}");
    keys(&mut cx, "cmd-3");
    let (_, status, screen) = terminal(&shell, &mut cx);
    assert_eq!(status, ended);
    assert!(screen.contains("Synthetic shell"), "{screen}");
    assert_eq!(typed(&clusters[0], 0), "");
    assert_eq!(typed(&clusters[1], 0), "");

    // Turning it off leaves them ended and opens nothing.
    keys(&mut cx, "cmd-1 cmd-l");
    assert!(matches!(
        shell.read_with(&cx, |s, _| s.access().clone()),
        kybernetra::cluster::Access::Writable(_)
    ));
    assert_eq!(clusters[0].exec_requests().len(), 1);
    assert_eq!(clusters[1].exec_requests().len(), 1);
    keys(&mut cx, "cmd-2");
    assert!(terminal(&shell, &mut cx).1.contains("ended"));
    assert!(matches!(
        terminal_access(&shell, &mut cx),
        kybernetra::cluster::Access::Writable(_)
    ));

    // Enter opens one again.
    keys(&mut cx, "enter");
    cx.run_until_parked();
    assert_eq!(clusters[0].exec_requests().len(), 2);
    assert_eq!(clusters[1].exec_requests().len(), 1);
}

#[gpui_kit::test]
async fn another_cluster_keeps_its_terminals(cx: &mut TestAppContext) {
    let (shell, mut cx, [staging, slow]) = two(cx).await;
    keys(&mut cx, "cmd-1");
    keys(&mut cx, "cmd-l");
    keys(&mut cx, "cmd-l");
    assert!(matches!(
        shell.read_with(&cx, |s, _| s.access().clone()),
        kybernetra::cluster::Access::ReadOnly(Some(_))
    ));

    keys(&mut cx, "cmd-2");
    cx.simulate_input("a");
    cx.run_until_parked();
    assert_eq!(typed(&staging, 0), "a");
    assert!(!terminal(&shell, &mut cx).1.contains("ended"));
    keys(&mut cx, "cmd-3");
    assert!(
        terminal(&shell, &mut cx)
            .1
            .contains("Read-only was turned on.")
    );
    assert_eq!(typed(&slow, 0), "");

    // Turning it off here lets the other cluster's terminal go on.
    keys(&mut cx, "cmd-1 cmd-l");
    assert!(matches!(
        shell.read_with(&cx, |s, _| s.access().clone()),
        kybernetra::cluster::Access::Writable(_)
    ));
    keys(&mut cx, "cmd-2");
    cx.simulate_input("b");
    cx.run_until_parked();
    assert_eq!(typed(&staging, 0), "ab");
    keys(&mut cx, "cmd-3");
    assert!(
        terminal(&shell, &mut cx)
            .1
            .contains("Read-only was turned on.")
    );
    assert_eq!(typed(&slow, 0), "");
}
