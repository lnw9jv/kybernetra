//! Switching context from the menu: nothing changes until one is chosen.

mod common;

use std::sync::Arc;

use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
use kybernetra::session::ListState;
use kybernetra_app::shell::Shell;
use kybernetra_cluster::mock::{self, MockCluster, MockConnector};
use kybernetra_cluster::{ContextEntry, Source};

fn keys(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split_whitespace() {
        cx.simulate_keystrokes(key);
        release(cx, key);
    }
}

/// As macOS tells it: no key-up while Cmd is down, only that Cmd went up.
fn release(cx: &mut VisualTestContext, key: &str) {
    let keystroke = gpui_kit::Keystroke::parse(key.to_string().leak()).unwrap();
    if keystroke.modifiers.platform {
        cx.simulate_modifiers_change(Modifiers::none());
    } else {
        cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
    }
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn highlight(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<usize> {
    shell.read_with(cx, |s, _| s.context_menu().map(|menu| menu.highlight))
}

fn context(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |s, _| s.session().target().unwrap().context.clone())
}

struct Opened {
    shell: Entity<Shell>,
    cx: VisualTestContext,
    staging: MockCluster,
    other: MockCluster,
}

/// The demo with `staging` chosen; the other context does not wait.
async fn open(cx: &mut TestAppContext) -> Opened {
    let (contexts, connector) = mock::demo();
    let [staging, other] = [0, 1].map(|ix| connector.cluster(&contexts[ix]).unwrap());
    other.delay(std::time::Duration::ZERO);
    let store = common::writable_demo_store();
    let (shell, mut cx) = common::open_with_store(cx, contexts, Arc::new(connector), store).await;
    keys(&mut cx, "enter");
    Opened {
        shell,
        cx,
        staging,
        other,
    }
}

#[gpui_kit::test]
async fn cmd_k_opens_the_menu_and_changes_nothing(cx: &mut TestAppContext) {
    let mut o = open(cx).await;
    keys(&mut o.cx, "down enter");
    let before = (o.staging.connects(), o.staging.active_requests());
    keys(&mut o.cx, "cmd-k");
    assert_eq!(highlight(&o.shell, &o.cx), Some(0), "the one in use");
    keys(&mut o.cx, "down down");
    assert_eq!(highlight(&o.shell, &o.cx), Some(1), "stops at the last");
    keys(&mut o.cx, "up :");
    assert!(o.shell.read_with(&o.cx, |s, _| s.picker().is_none()));
    keys(&mut o.cx, "escape");
    assert_eq!(highlight(&o.shell, &o.cx), None);
    assert_eq!((o.staging.connects(), o.staging.active_requests()), before);
    assert_eq!(o.other.connects(), 0);
    let shell = o.shell.clone();
    let focused =
        o.cx.update(|window, cx| shell.read(cx).details_focus().is_focused(window));
    assert!(focused, "the panel has the keys again");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn it_closes_the_way_it_opened(cx: &mut TestAppContext) {
    let mut o = open(cx).await;
    keys(&mut o.cx, "cmd-k cmd-k");
    assert_eq!(highlight(&o.shell, &o.cx), None);
    click(&mut o.cx, "context-button");
    assert_eq!(highlight(&o.shell, &o.cx), Some(0));
    // It opens below the button, inside the window.
    let button = o.cx.debug_bounds("context-button").unwrap();
    let menu = o.cx.debug_bounds("context-menu").unwrap();
    assert!(menu.top() >= button.bottom() && menu.left() == button.left());
    click(&mut o.cx, "context-button");
    assert_eq!(highlight(&o.shell, &o.cx), None);
    // A click elsewhere closes it and does nothing else.
    keys(&mut o.cx, "cmd-k");
    click(&mut o.cx, "row-refunds");
    assert_eq!(highlight(&o.shell, &o.cx), None);
    assert!(
        o.shell
            .read_with(&o.cx, |s, _| s.session().detail().is_none())
    );
    keys(&mut o.cx, "down");
    assert!(
        o.shell
            .read_with(&o.cx, |s, _| s.highlighted_row().is_some())
    );
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn choosing_connects_and_releases_the_old_context(cx: &mut TestAppContext) {
    let mut o = open(cx).await;
    // A terminal on `staging`, which outlives the switch.
    keys(&mut o.cx, ": p o enter down down enter t cmd-1");
    keys(&mut o.cx, "cmd-k down enter");
    assert_eq!(context(&o.shell, &o.cx), "mock-slow (demo)");
    assert_eq!((o.staging.active_requests(), o.other.connects()), (1, 1));
    assert!(
        o.shell
            .read_with(&o.cx, |s, _| s.session().detail().is_none())
    );
    keys(&mut o.cx, "down");
    assert!(
        o.shell
            .read_with(&o.cx, |s, _| s.highlighted_row().is_some()),
        "the table has the keys"
    );
    keys(&mut o.cx, "cmd-k");
    click(&mut o.cx, "menu-context-0");
    assert_eq!(context(&o.shell, &o.cx), "staging (demo)");
    assert_eq!(o.other.active_requests(), 0);
}

#[gpui_kit::test]
async fn a_late_answer_of_the_old_context_is_discarded(cx: &mut TestAppContext) {
    let (contexts, connector) = mock::demo();
    let staging = connector.cluster(&contexts[0]).unwrap();
    let other = connector.cluster(&contexts[1]).unwrap();
    other.delay(std::time::Duration::ZERO);
    let (shell, mut cx) = common::open_with(cx, contexts, Arc::new(connector)).await;
    let gate = staging.hold();
    keys(&mut cx, "enter cmd-k down enter");
    gate.release();
    cx.run_until_parked();
    let names = shell.read_with(&cx, |s, _| match s.session().list() {
        ListState::Ready(rows) => rows.iter().map(|r| r.name.clone()).collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    });
    assert_eq!(names, ["slow-checkout"]);
}

#[gpui_kit::test]
async fn choosing_the_context_in_use_only_closes(cx: &mut TestAppContext) {
    let mut o = open(cx).await;
    keys(&mut o.cx, "down enter cmd-k enter");
    assert_eq!(highlight(&o.shell, &o.cx), None);
    assert_eq!(o.staging.connects(), 1);
    assert!(
        o.shell
            .read_with(&o.cx, |s, _| s.session().detail().is_some())
    );
}

/// A demo and a kubeconfig context may have the same name.
#[gpui_kit::test]
async fn lookalikes_are_told_apart(cx: &mut TestAppContext) {
    let entry = |source| ContextEntry {
        name: "staging".into(),
        cluster: "staging".into(),
        namespace: "payments".into(),
        source,
        current: false,
    };
    let contexts = vec![entry(Source::Demo), entry(Source::Kubeconfig)];
    let (demo, connector) = mock::demo();
    let real = connector.cluster(&demo[1]).unwrap();
    real.delay(std::time::Duration::ZERO);
    let mut connector_of = MockConnector::new();
    connector_of.add(&contexts[0], connector.cluster(&demo[0]).unwrap());
    connector_of.add(&contexts[1], real.clone());
    let (shell, mut cx) = common::open_with(cx, contexts, Arc::new(connector_of)).await;
    keys(&mut cx, "down enter");
    assert_eq!(real.connects(), 1);
    keys(&mut cx, "cmd-k");
    assert_eq!(highlight(&shell, &cx), Some(1), "the one in use");
    keys(&mut cx, "up enter");
    assert_eq!(context(&shell, &cx), "staging (demo)");
    assert_eq!(real.active_requests(), 0);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn it_opens_from_a_log_which_keeps_running(cx: &mut TestAppContext) {
    let mut o = open(cx).await;
    keys(&mut o.cx, ": p o enter down down enter l");
    click(&mut o.cx, "title-context");
    assert_eq!(highlight(&o.shell, &o.cx), Some(0));
    o.staging
        .push_log("ledger-5c4b-fghij", "app", &["while the menu is open"]);
    o.cx.run_until_parked();
    keys(&mut o.cx, "escape");
    let lines = o
        .shell
        .read_with(&o.cx, |s, _| s.log_summary().expect("still open").lines);
    assert_eq!(lines.last().unwrap(), "while the menu is open");
    // The log has the keys: Escape closes it.
    keys(&mut o.cx, "escape");
    assert!(o.shell.read_with(&o.cx, |s, _| s.log_summary().is_none()));
}

#[gpui_kit::test]
async fn it_opens_from_yaml_and_the_container_choice(cx: &mut TestAppContext) {
    let mut o = open(cx).await;
    keys(&mut o.cx, "down y cmd-k");
    assert_eq!(highlight(&o.shell, &o.cx), Some(0));
    keys(&mut o.cx, "escape escape");
    assert!(
        o.shell
            .read_with(&o.cx, |s, cx| s.yaml_summary(cx).is_none())
    );
    keys(&mut o.cx, ": p o enter down enter t cmd-k");
    assert_eq!(highlight(&o.shell, &o.cx), Some(0));
    keys(&mut o.cx, "escape enter");
    assert_eq!(
        o.staging.exec_requests().len(),
        1,
        "the choice has the keys"
    );
}

#[gpui_kit::test]
async fn it_replaces_an_open_picker(cx: &mut TestAppContext) {
    let mut o = open(cx).await;
    keys(&mut o.cx, ": cmd-k");
    assert!(o.shell.read_with(&o.cx, |s, _| s.picker().is_none()));
    assert_eq!(highlight(&o.shell, &o.cx), Some(0));
    keys(&mut o.cx, "escape down");
    assert!(
        o.shell
            .read_with(&o.cx, |s, _| s.highlighted_row().is_some())
    );
}

#[gpui_kit::test]
async fn it_stays_away_from_a_terminal_and_the_start_screen(cx: &mut TestAppContext) {
    let (contexts, connector) = mock::demo();
    let store = common::writable_demo_store();
    let (shell, mut cx) = common::open_with_store(cx, contexts, Arc::new(connector), store).await;
    keys(&mut cx, "cmd-k");
    assert_eq!(highlight(&shell, &cx), None);
    keys(&mut cx, "enter : p o enter down down enter t cmd-k");
    assert_eq!(highlight(&shell, &cx), None);
    // Going to a terminal closes it.
    keys(&mut cx, "cmd-1 cmd-k cmd-2");
    assert_eq!(highlight(&shell, &cx), None);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_long_list_scrolls_to_its_highlight(cx: &mut TestAppContext) {
    let (demo, connector) = mock::demo();
    let cluster = connector.cluster(&demo[0]).unwrap();
    let contexts: Vec<_> = (0..80)
        .map(|ix| ContextEntry {
            name: format!("context-{ix}"),
            ..demo[0].clone()
        })
        .collect();
    let mut connector = MockConnector::new();
    contexts
        .iter()
        .for_each(|c| connector.add(c, cluster.clone()));
    let (shell, mut cx) = common::open_with(cx, contexts, Arc::new(connector)).await;
    shell.update_in(&mut cx, |s, window, cx| s.choose_context(60, window, cx));
    cx.run_until_parked();
    keys(&mut cx, "cmd-k");
    let inside = |cx: &mut VisualTestContext, row: &'static str| {
        let list = cx.debug_bounds("menu-contexts").unwrap();
        let row = cx.debug_bounds(row).unwrap();
        row.top() >= list.top() && row.bottom() <= list.bottom()
    };
    assert!(inside(&mut cx, "menu-context-60"));
    for _ in 0..19 {
        keys(&mut cx, "down");
    }
    assert!(inside(&mut cx, "menu-context-79"));
    let menu = cx.debug_bounds("context-menu").unwrap();
    let height = cx.update(|window, _| window.viewport_size().height);
    assert!(menu.bottom() <= height);
    // Rows still arrive behind it.
    cluster.set_rows("apps", "deployments", vec![]);
    cx.run_until_parked();
    let list = shell.read_with(&cx, |s, _| s.session().list().clone());
    assert_eq!(list, ListState::Ready(vec![]));
}

/// It would take the keys meant for the menu.
#[gpui_kit::test]
async fn no_terminal_opens_from_under_it(cx: &mut TestAppContext) {
    let mut o = open(cx).await;
    keys(&mut o.cx, ": p o enter down down enter");
    let gate = o.staging.hold_containers();
    keys(&mut o.cx, "t cmd-k");
    gate.release();
    o.cx.run_until_parked();
    assert_eq!(highlight(&o.shell, &o.cx), Some(0));
    assert!(o.staging.exec_requests().is_empty());
    // The question is still there to answer.
    keys(&mut o.cx, "escape enter");
    assert_eq!(o.staging.exec_requests().len(), 1);
}

#[gpui_kit::test]
async fn a_held_key_works_once(cx: &mut TestAppContext) {
    let mut o = open(cx).await;
    keys(&mut o.cx, "down enter");
    o.cx.simulate_modifiers_change(Modifiers::command());
    o.cx.simulate_keystrokes("cmd-k cmd-k cmd-k cmd-k");
    assert_eq!(highlight(&o.shell, &o.cx), Some(0), "open, and it stays so");
    release(&mut o.cx, "cmd-k");
    let panel = |o: &Opened| {
        o.shell
            .read_with(&o.cx, |s, _| s.session().detail().is_some())
    };
    o.cx.simulate_keystrokes("escape escape escape");
    assert_eq!(highlight(&o.shell, &o.cx), None);
    assert!(panel(&o), "only the menu was closed");
    release(&mut o.cx, "escape");
    keys(&mut o.cx, "escape");
    assert!(!panel(&o));
}

/// It must read as one thing with the button: a list dropping out of it.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn it_drops_out_of_the_button(cx: &mut TestAppContext) {
    let mut o = open(cx).await;
    for width in [1_160., 800.] {
        let size = gpui_kit::size(gpui_kit::px(width), gpui_kit::px(700.));
        o.cx.simulate_resize(size);
        keys(&mut o.cx, "cmd-k");
        let button = o.cx.debug_bounds("context-button").unwrap();
        let menu = o.cx.debug_bounds("context-menu").unwrap();
        assert_eq!(menu.left(), button.left(), "{width}");
        let gap = menu.top() - button.bottom();
        assert!(gap > gpui_kit::px(0.) && gap <= gpui_kit::px(4.), "{gap:?}");
        if width > 1_000. {
            assert_eq!(menu.size.width, button.size.width);
        } else {
            // The button is too narrow for names to be read under it.
            assert_eq!(menu.size.width, gpui_kit::px(240.));
        }
        assert!(!has(&mut o.cx, "menu-terminals"), "there are none");
        keys(&mut o.cx, "escape");
    }
    keys(&mut o.cx, ": p o enter down down enter t cmd-1 cmd-k");
    assert!(has(&mut o.cx, "menu-terminals"));
}

fn has(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

/// Not every program that sends keys tells that Cmd went up.
#[gpui_kit::test]
async fn a_key_without_cmd_tells_that_it_is_up(cx: &mut TestAppContext) {
    let mut o = open(cx).await;
    o.cx.simulate_keystrokes("cmd-k escape down cmd-k");
    assert_eq!(highlight(&o.shell, &o.cx), Some(0));
}
