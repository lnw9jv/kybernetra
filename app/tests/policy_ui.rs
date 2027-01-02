//! The app shows what the active connection may do, blocks what is read-only,
//! and offers the one action each state allows.

mod common;

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{ClipboardItem, Entity, Modifiers, TestAppContext, VisualTestContext};
use kybernetra::cluster::{Access, ClusterId, Identity, Restriction, Revision};
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput};
use kybernetra::health::Level;
use kybernetra::manifest::{ApplyError, DraftError};
use kybernetra_app::shell::Shell;
use kybernetra_app::terminal::TerminalSummary;
use kybernetra_app::yaml::Stage;
use kybernetra_cluster::mock::{self, MockCluster};
use kybernetra_cluster::settings::{Store, UNREAD_SETTINGS_TEXT};
use serde_json::json;

type Opened = (Entity<Shell>, VisualTestContext, MockCluster, Store);

/// One key at a time, each released as the platform reports it.
fn keys(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        let keystroke = gpui_kit::Keystroke::parse(key.to_string().leak()).unwrap();
        if keystroke.modifiers.platform {
            cx.simulate_modifiers_change(Modifiers::none());
        } else {
            cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
        }
        cx.run_until_parked();
    }
}

fn access(shell: &Entity<Shell>, cx: &VisualTestContext) -> Access {
    shell.read_with(cx, |s, _| s.access().clone())
}

fn policy_text(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |s, _| s.policy_text())
}

fn view(shell: &Entity<Shell>, cx: &VisualTestContext) -> kybernetra_app::yaml::YamlSummary {
    shell
        .read_with(cx, |s, cx| s.yaml_summary(cx))
        .expect("the YAML view is open")
}

fn bar(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| {
        shell
            .read(cx)
            .key_bar(window, cx)
            .iter()
            .map(|(key, _)| *key)
            .collect::<Vec<_>>()
            .join(" ")
    })
}

fn terminal_summary(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> TerminalSummary {
    let view = shell
        .read_with(cx, |s, _| s.terminal())
        .expect("a terminal is open");
    view.update(cx, |view, _| view.summary())
}

fn staging_identity() -> Identity {
    mock::demo_identity("staging")
}

fn staging_cluster() -> ClusterId {
    match staging_identity() {
        Identity::Known { cluster, .. } => cluster,
        Identity::Unclear(_) => unreachable!(),
    }
}

fn turn_on(store: &Store) {
    store.turn_read_only_on(&staging_cluster()).unwrap();
}

/// Turns read-only off for the staging cluster, from another window.
fn turn_off(store: &Store) -> Revision {
    let identity = staging_identity();
    let seen = match store.access(None, &identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("expected read-only, got {other:?}"),
    };
    match store.turn_read_only_off(None, seen.as_ref(), &identity) {
        Ok(Access::Writable(revision)) => revision,
        other => panic!("expected writable, got {other:?}"),
    }
}

/// Turns read-only on and then off, giving a new revision.
fn new_revision(store: &Store) -> Revision {
    turn_on(store);
    turn_off(store)
}

const DRAFT_TEXT: &str = "Draft. Review asks the server what it would store; nothing is saved. Comments and formatting are not kept.";

fn set_config_map(cluster: &MockCluster, data: serde_json::Value) {
    cluster.set_manifest(
        "",
        "configmaps",
        "checkout-config",
        json!({"apiVersion": "v1", "kind": "ConfigMap", "data": data,
            "metadata": {"name": "checkout-config", "namespace": "payments"}}),
    );
}

fn write(cx: &mut VisualTestContext, text: &str) {
    keys(cx, "cmd-a");
    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    keys(cx, "cmd-v");
}

/// Opens `checkout-config` as YAML in the writable staging demo.
async fn yaml(cx: &mut TestAppContext) -> Opened {
    let (shell, mut cx, cluster, store) = common::open_staging_with_store(cx).await;
    set_config_map(&cluster, json!({"a": "one"}));
    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    keys(&mut cx, "enter down y");
    (shell, cx, cluster, store)
}

/// A draft of `a: two` in the writable staging demo.
async fn draft(cx: &mut TestAppContext) -> Opened {
    let (shell, mut cx, cluster, store) = yaml(cx).await;
    let text = view(&shell, &cx).text.replace("a: one", "a: two");
    keys(&mut cx, "e");
    write(&mut cx, &text);
    (shell, cx, cluster, store)
}

async fn pod_panel(cx: &mut TestAppContext) -> Opened {
    let (shell, mut cx, cluster, store) = common::open_staging_with_store(cx).await;
    cx.simulate_keystrokes(":");
    cx.simulate_input("po");
    keys(&mut cx, "enter");
    keys(&mut cx, "down enter");
    (shell, cx, cluster, store)
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_state_stands_in_the_sidebar_and_the_view_bars(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, _store) = yaml(cx).await;
    // The sidebar is not drawn over YAML; go back to the table.
    keys(&mut cx, "escape");
    assert!(cx.debug_bounds("sidebar-policy-state").is_some());
    assert_eq!(policy_text(&shell, &cx), "Writable.");
    assert!(cx.debug_bounds("sidebar-policy-action").is_some());

    keys(&mut cx, "y");
    assert!(cx.debug_bounds("yaml-policy-state").is_some());
    assert!(cx.debug_bounds("yaml-policy-action").is_some());
    assert_eq!(view(&shell, &cx).status, None);

    // In a review, Apply stands where an action would.
    keys(&mut cx, "e");
    let text = view(&shell, &cx).text.replace("a: one", "a: two");
    write(&mut cx, &text);
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert!(cx.debug_bounds("yaml-policy-action").is_none());
    keys(&mut cx, "escape escape escape escape");

    // Logs and terminals have a badge only.
    cx.simulate_keystrokes(":");
    cx.simulate_input("po");
    keys(&mut cx, "enter down enter l");
    assert!(cx.debug_bounds("logs-policy-state").is_some());
    assert!(cx.debug_bounds("logs-policy-action").is_none());
    keys(&mut cx, "escape t enter");
    assert!(cx.debug_bounds("terminal-policy-state").is_some());
    assert!(cx.debug_bounds("terminal-policy-action").is_none());
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn an_unknown_cluster_starts_read_only_and_can_be_opened(cx: &mut TestAppContext) {
    let (contexts, connector) = mock::demo();
    let (shell, mut cx) =
        common::open_with_store(cx, contexts, Arc::new(connector), Store::temp()).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();

    assert_eq!(access(&shell, &cx), Access::ReadOnly(None));
    assert_eq!(
        policy_text(&shell, &cx),
        "Read-only for all contexts of this cluster."
    );
    assert!(cx.debug_bounds("sidebar-policy-action").is_some());

    keys(&mut cx, "down y");
    keys(&mut cx, "e");
    assert_eq!(view(&shell, &cx).stage, Stage::View);
    assert_eq!(
        view(&shell, &cx).status.as_deref(),
        Some("Read-only for all contexts of this cluster.")
    );
    let at = cx.debug_bounds("yaml-edit").expect("drawn").center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::View);

    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(policy_text(&shell, &cx), "Writable.");
    keys(&mut cx, "e");
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    let status = view(&shell, &cx).status.unwrap_or_default();
    assert!(!status.contains("Read-only"), "{status}");
}

#[gpui_kit::test]
async fn cmd_l_changes_the_setting_once_and_letters_never_do(cx: &mut TestAppContext) {
    let (contexts, connector) = mock::demo();
    let (shell, mut cx) =
        common::open_with_store(cx, contexts, Arc::new(connector), Store::temp()).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(access(&shell, &cx), Access::ReadOnly(None));

    // Letters typed in the table never change the setting.
    keys(&mut cx, "w l e b");
    assert_eq!(access(&shell, &cx), Access::ReadOnly(None));

    // Cmd-L changes it once; held down it does nothing more. Two presses
    // would undo the first change if the held-key guard were missing.
    cx.simulate_modifiers_change(Modifiers::command());
    for _ in 0..2 {
        cx.simulate_keystrokes("cmd-l");
        cx.run_until_parked();
    }
    assert!(
        matches!(access(&shell, &cx), Access::Writable(_)),
        "one change, to writable: {:?}",
        access(&shell, &cx)
    );
    cx.simulate_modifiers_change(Modifiers::none());
    cx.run_until_parked();

    // And from the details panel. Turning read-only on asks first.
    cx.simulate_keystrokes(":");
    cx.simulate_input("po");
    keys(&mut cx, "enter down enter");
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_double_click_on_the_action_does_not_undo_it(cx: &mut TestAppContext) {
    let (contexts, connector) = mock::demo();
    let (shell, mut cx) =
        common::open_with_store(cx, contexts, Arc::new(connector), Store::temp()).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    keys(&mut cx, "down y");
    let at = cx
        .debug_bounds("yaml-policy-action")
        .expect("drawn")
        .center();
    common::click_at(&mut cx, at, 1);
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    let after = cx.debug_bounds("yaml-policy-action").expect("drawn");
    assert!(after.contains(&at), "{after:?} does not hold {at:?}");
    common::click_at(&mut cx, at, 2);
    assert!(
        matches!(access(&shell, &cx), Access::Writable(_)),
        "the second half of a double click must do nothing"
    );
}

#[gpui_kit::test]
async fn while_checking_repeated_keys_and_clicks_send_nothing_and_nothing_runs_after(
    cx: &mut TestAppContext,
) {
    let (contexts, connector) = mock::demo();
    let cluster = connector.cluster(&contexts[0]).expect("staging cluster");
    let gate = cluster.hold_access();
    let store = Store::temp();
    common::seed_writable(&store, &mock::demo_identity("staging"));
    let (shell, mut cx) = common::open_with_store(cx, contexts, Arc::new(connector), store).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(access(&shell, &cx), Access::Checking);

    keys(&mut cx, "down y e cmd-enter t");
    assert_eq!(view(&shell, &cx).stage, Stage::View);
    assert_eq!(cluster.dry_runs(), 0);
    assert_eq!(cluster.applies(), 0);
    assert!(cluster.exec_requests().is_empty());

    gate.release();
    cx.run_until_parked();
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(view(&shell, &cx).stage, Stage::View);
    assert_eq!(cluster.dry_runs(), 0);
    assert_eq!(cluster.applies(), 0);
    assert!(cluster.exec_requests().is_empty());
}

#[gpui_kit::test]
async fn read_only_blocks_edit_and_terminal_keys_and_buttons(cx: &mut TestAppContext) {
    let store = Store::temp();
    common::seed_writable(&store, &mock::demo_identity("staging"));
    turn_on(&store);
    let (shell, mut cx, cluster) = staging_with(store, cx).await;
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(_)));

    keys(&mut cx, "down y");
    keys(&mut cx, "e");
    assert_eq!(view(&shell, &cx).stage, Stage::View);
    let at = cx.debug_bounds("yaml-edit").expect("drawn").center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::View);
    keys(&mut cx, "escape");

    cx.simulate_keystrokes(":");
    cx.simulate_input("po");
    keys(&mut cx, "enter down enter t");
    let (containers, status) = shell.read_with(&cx, |s, _| s.picking()).expect("refusal");
    assert!(containers.is_empty());
    assert!(status.unwrap().contains("Read-only"));
    keys(&mut cx, "escape");
    let at = cx.debug_bounds("details-terminal").expect("drawn").center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert!(shell.read_with(&cx, |s, _| s.picking()).is_some());
    assert!(cluster.exec_requests().is_empty());
}

async fn staging_with(
    store: Store,
    cx: &mut TestAppContext,
) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (contexts, connector) = mock::demo();
    let cluster = connector.cluster(&contexts[0]).expect("staging cluster");
    cluster.set_clock(common::RECEIVED);
    let (shell, mut cx) = common::open_with_store(cx, contexts, Arc::new(connector), store).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    (shell, cx, cluster)
}

#[gpui_kit::test]
async fn a_review_refused_by_another_process_keeps_the_draft(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    turn_on(&store);
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.dry_runs(), 0);
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    assert_eq!(
        view(&shell, &cx).status.as_deref(),
        Some("Read-only for all contexts of this cluster.")
    );
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(_)));
    let before = view(&shell, &cx).text;
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(view(&shell, &cx).text, before);
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.dry_runs(), 1);
}

#[gpui_kit::test]
async fn an_apply_after_the_revision_changed_needs_a_new_review(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    let revision2 = new_revision(&store);
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 0);
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    assert_eq!(
        view(&shell, &cx).status.as_deref(),
        Some("This cluster's read-only setting changed in the meantime. Nothing was sent.")
    );
    assert_eq!(access(&shell, &cx), Access::Writable(revision2));
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
}

#[gpui_kit::test]
async fn read_only_details_does_not_offer_the_terminal_key(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = staging_with(Store::temp(), cx).await;
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(_)));
    cx.simulate_keystrokes(":");
    cx.simulate_input("po");
    keys(&mut cx, "enter down enter");
    let shown = bar(&shell, &mut cx);
    assert!(shown.split_whitespace().any(|key| key == "l"), "{shown}");
    assert!(!shown.split_whitespace().any(|key| key == "t"), "{shown}");
    assert!(shown.split_whitespace().any(|key| key == "⌘L"), "{shown}");
}

#[gpui_kit::test]
async fn a_review_does_not_offer_the_policy_key(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, _store) = yaml(cx).await;
    keys(&mut cx, "e");
    let text = view(&shell, &cx).text.replace("a: one", "a: two");
    write(&mut cx, &text);
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    let shown = bar(&shell, &mut cx);
    assert!(!shown.split_whitespace().any(|key| key == "⌘L"), "{shown}");
    assert!(shown.split_whitespace().any(|key| key == "⌘↵"), "{shown}");
    keys(&mut cx, "escape");
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    let shown = bar(&shell, &mut cx);
    assert!(shown.split_whitespace().any(|key| key == "⌘L"), "{shown}");
}

#[gpui_kit::test]
async fn an_apply_refused_after_the_policy_changed_keeps_typing_in_the_draft(
    cx: &mut TestAppContext,
) {
    let (shell, mut cx, cluster, store) = pod_panel(cx).await;
    set_config_map(&cluster, json!({"a": "one"}));
    keys(&mut cx, "t enter");
    keys(&mut cx, "cmd-1");
    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    keys(&mut cx, "enter down y");
    keys(&mut cx, "e");
    let text = view(&shell, &cx).text.replace("a: one", "a: two");
    write(&mut cx, &text);
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);

    turn_on(&store);
    keys(&mut cx, "cmd-2");
    cluster.exec_say(0, ExecEvent::Ended(ExecEnd::Lost));
    cx.run_until_parked();
    keys(&mut cx, "enter");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(_)));
    keys(&mut cx, "cmd-1");
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    assert_eq!(
        view(&shell, &cx).status.as_deref(),
        Some(
            "Read-only for all contexts of this cluster. The review was withdrawn; your draft \
             is kept."
        )
    );

    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    let before = view(&shell, &cx).text;
    cx.simulate_input("Q");
    cx.run_until_parked();
    let after = view(&shell, &cx).text;
    assert_ne!(before, after);
    assert!(after.contains('Q'), "{after}");
}

#[gpui_kit::test]
async fn a_terminal_end_read_only_refreshes_the_shell(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = pod_panel(cx).await;
    keys(&mut cx, "t enter");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    turn_on(&store);
    cluster.exec_say(
        0,
        ExecEvent::Ended(ExecEnd::ReadOnly(Access::ReadOnly(None))),
    );
    cx.run_until_parked();
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(_)));
    assert_eq!(
        policy_text(&shell, &cx),
        "Read-only for all contexts of this cluster."
    );
}

#[gpui_kit::test]
async fn a_terminal_the_backend_refuses_says_why_and_sends_no_keys(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = pod_panel(cx).await;
    keys(&mut cx, "t");
    turn_on(&store);
    keys(&mut cx, "enter");
    let summary = terminal_summary(&shell, &mut cx);
    assert!(summary.status.contains("Read-only"), "{}", summary.status);
    assert!(cluster.exec_requests().is_empty());
    assert!(matches!(summary.access, Access::ReadOnly(_)));
}

#[gpui_kit::test]
async fn a_terminal_keeps_the_revision_it_began_with_while_choosing(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = pod_panel(cx).await;
    let gate = cluster.hold_containers();
    keys(&mut cx, "t");
    let revision2 = new_revision(&store);
    gate.release();
    cx.run_until_parked();
    keys(&mut cx, "enter");

    let summary = terminal_summary(&shell, &mut cx);
    assert_eq!(
        summary.status,
        "This cluster's read-only setting changed in the meantime. Nothing was sent. Enter tries again."
    );
    assert!(cluster.exec_requests().is_empty());
    assert_eq!(summary.access, Access::Writable(revision2));

    // Enter is a new start.
    keys(&mut cx, "enter");
    assert_eq!(cluster.exec_requests().len(), 1);
    assert!(
        terminal_summary(&shell, &mut cx)
            .status
            .starts_with("Connected")
    );
}

#[gpui_kit::test]
async fn a_terminal_started_after_the_shell_saw_a_new_revision_refuses_in_its_tab(
    cx: &mut TestAppContext,
) {
    let (shell, mut cx, cluster, store) = pod_panel(cx).await;
    // A terminal still connecting when the setting changes is refused and
    // makes the shell read the new revision.
    let gate = cluster.hold_access();
    keys(&mut cx, "t enter");
    keys(&mut cx, "cmd-1");
    let containers = cluster.hold_containers();
    keys(&mut cx, "t");
    let revision2 = new_revision(&store);
    gate.release();
    cx.run_until_parked();
    assert_eq!(access(&shell, &cx), Access::Writable(revision2.clone()));
    containers.release();
    cx.run_until_parked();
    keys(&mut cx, "enter");

    assert!(
        shell.read_with(&cx, |s, _| s.picking().is_none()),
        "the refusal is in the terminal tab, not the picker"
    );
    let summary = terminal_summary(&shell, &mut cx);
    assert_eq!(
        summary.status,
        "This cluster's read-only setting changed in the meantime. Nothing was sent. Enter tries again."
    );
    assert!(cluster.exec_requests().is_empty());
    assert_eq!(summary.access, Access::Writable(revision2));

    // Enter is a new start.
    keys(&mut cx, "enter");
    assert_eq!(cluster.exec_requests().len(), 1);
}

#[gpui_kit::test]
async fn a_refused_terminal_closed_then_t_opens_at_once(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = pod_panel(cx).await;
    let gate = cluster.hold_containers();
    keys(&mut cx, "t");
    new_revision(&store);
    gate.release();
    cx.run_until_parked();
    keys(&mut cx, "enter");
    assert!(cluster.exec_requests().is_empty());

    keys(&mut cx, "cmd-w");
    assert!(shell.read_with(&cx, |s, _| s.terminal().is_none()));
    // Let the shell's fresh read finish.
    cx.run_until_parked();
    keys(&mut cx, "t enter");
    assert_eq!(cluster.exec_requests().len(), 1);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_terminal_keeps_its_size_when_the_state_changes(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = pod_panel(cx).await;
    cx.simulate_resize(kybernetra_app::MIN_WINDOW);
    let gate = cluster.hold_access();
    keys(&mut cx, "t enter");
    let before = cx.debug_bounds("terminal").expect("drawn");
    assert_eq!(terminal_summary(&shell, &mut cx).access, Access::Checking);
    gate.release();
    cx.run_until_parked();
    assert!(matches!(
        terminal_summary(&shell, &mut cx).access,
        Access::Writable(_)
    ));
    assert_eq!(cx.debug_bounds("terminal").expect("drawn"), before);

    // And when the terminal ends read-only.
    keys(&mut cx, "cmd-w cmd-w");
    assert!(shell.read_with(&cx, |s, _| s.terminal().is_none()));
    let gate = cluster.hold_access();
    keys(&mut cx, "t enter");
    let before = cx.debug_bounds("terminal").expect("drawn");
    turn_on(&store);
    gate.release();
    cx.run_until_parked();
    assert!(matches!(
        terminal_summary(&shell, &mut cx).access,
        Access::ReadOnly(_)
    ));
    assert_eq!(cx.debug_bounds("terminal").expect("drawn"), before);
}

#[gpui_kit::test]
async fn a_stale_turn_off_asks_again(cx: &mut TestAppContext) {
    let store = Store::temp();
    let (shell, mut cx, _cluster) = staging_with(store.clone(), cx).await;
    assert_eq!(access(&shell, &cx), Access::ReadOnly(None));
    let identity = staging_identity();
    let seen = match store.access(None, &identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("{other:?}"),
    };
    assert!(matches!(
        store.turn_read_only_off(None, seen.as_ref(), &identity),
        Ok(Access::Writable(_))
    ));
    turn_on(&store);

    keys(&mut cx, "cmd-l");
    assert!(
        shell.read_with(&cx, |s, _| s.policy_notice().is_some()),
        "another window changed it"
    );
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
}

#[gpui_kit::test]
async fn another_context_starts_unchecked_and_without_the_old_notice(cx: &mut TestAppContext) {
    let (contexts, connector) = mock::demo();
    let staging = connector.cluster(&contexts[0]).expect("staging cluster");
    let other = connector.cluster(&contexts[1]).expect("second cluster");
    let store = Store::temp();
    common::seed_writable(&store, &staging_identity());
    let (shell, mut cx) =
        common::open_with_store(cx, contexts, Arc::new(connector), store.clone()).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));

    // Leaving a writable context starts unchecked on the next.
    let gate = other.hold_access();
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(1, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(access(&shell, &cx), Access::Checking);
    gate.release();
    cx.run_until_parked();
    assert_eq!(access(&shell, &cx), Access::ReadOnly(None));

    // A notice from a policy change goes with the context it was about.
    let identity = mock::demo_identity("mock-slow");
    let seen = match store.access(None, &identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("expected read-only, got {other:?}"),
    };
    assert!(matches!(
        store.turn_read_only_off(None, seen.as_ref(), &identity),
        Ok(Access::Writable(_))
    ));
    let cluster = match &identity {
        Identity::Known { cluster, .. } => cluster.clone(),
        Identity::Unclear(_) => unreachable!(),
    };
    store.turn_read_only_on(&cluster).unwrap();
    keys(&mut cx, "cmd-l");
    assert!(
        shell.read_with(&cx, |s, _| s.policy_notice().is_some()),
        "another window changed it"
    );

    let gate = staging.hold_access();
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(access(&shell, &cx), Access::Checking);
    assert!(!shell.read_with(&cx, |s, _| s.policy_notice().is_some()));
    gate.release();
    cx.run_until_parked();
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
}

#[gpui_kit::test]
async fn a_new_endpoint_is_confirmed_from_the_button(cx: &mut TestAppContext) {
    let store = Store::temp();
    let identity = Identity::Known {
        cluster: staging_cluster(),
        endpoint: kybernetra::cluster::EndpointId::new("sha256:old"),
    };
    common::seed_writable(&store, &identity);
    let (shell, mut cx, _cluster) = staging_with(store, cx).await;
    assert_eq!(
        access(&shell, &cx),
        Access::Restricted(Restriction::NewEndpoint)
    );
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
}

#[gpui_kit::test]
async fn retry_reads_the_settings_again(cx: &mut TestAppContext) {
    let store = Store::temp();
    let path = store.path().unwrap();
    std::fs::create_dir(&path).unwrap();
    let (shell, mut cx, _cluster) = staging_with(store, cx).await;
    assert_eq!(
        access(&shell, &cx),
        Access::Restricted(Restriction::Settings(UNREAD_SETTINGS_TEXT))
    );
    std::fs::remove_dir(&path).unwrap();
    keys(&mut cx, "cmd-l");
    assert_eq!(access(&shell, &cx), Access::ReadOnly(None));
}

#[gpui_kit::test]
async fn a_damaged_file_says_where_it_is(cx: &mut TestAppContext) {
    let store = Store::temp();
    let path = store.path().unwrap();
    std::fs::write(&path, b"{").unwrap();
    let (shell, cx, _cluster) = staging_with(store, cx).await;
    let text = policy_text(&shell, &cx);
    assert!(text.contains(&path.display().to_string()), "{text}");
    assert!(text.contains("Move it away"), "{text}");
}

#[gpui_kit::test]
async fn a_missing_settings_folder_still_browses(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = staging_with(Store::unavailable(), cx).await;
    assert!(
        shell.read_with(&cx, |s, _| !s.session().rows().is_empty()),
        "the table loads"
    );
    assert_eq!(
        access(&shell, &cx),
        Access::Restricted(Restriction::Settings(UNREAD_SETTINGS_TEXT))
    );
    assert_eq!(
        policy_text(&shell, &cx),
        "Read-only. The saved cluster settings could not be read."
    );
    keys(&mut cx, "down y");
    keys(&mut cx, "e");
    assert_eq!(view(&shell, &cx).stage, Stage::View);
    keys(&mut cx, "escape");
    keys(&mut cx, "cmd-l");
    assert_eq!(
        access(&shell, &cx),
        Access::Restricted(Restriction::Settings(UNREAD_SETTINGS_TEXT))
    );
    assert_eq!(cluster.dry_runs(), 0);
    assert_eq!(cluster.applies(), 0);
}

#[gpui_kit::test]
async fn a_policy_change_keeps_the_uncertain_apply_warning(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    cluster.answer_next_apply(Err(ApplyError::Lost {
        why: DraftError::Rejected("x".into()),
        now: None,
    }));
    keys(&mut cx, "cmd-enter cmd-enter");
    let warning = "It is unknown whether your change was saved";
    assert!(
        view(&shell, &cx).status.unwrap().contains(warning),
        "{:?}",
        view(&shell, &cx).status
    );
    turn_on(&store);
    keys(&mut cx, "cmd-enter");
    assert!(
        view(&shell, &cx).status.unwrap().contains("Read-only"),
        "{:?}",
        view(&shell, &cx).status
    );
    keys(&mut cx, "cmd-l");
    let status = view(&shell, &cx).status.unwrap();
    assert!(status.contains(warning), "{status}");
    assert!(!status.starts_with("Draft."), "{status}");
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    keys(&mut cx, "escape");
    let status = view(&shell, &cx).status.unwrap();
    assert!(!status.contains(warning), "{status}");
}

#[gpui_kit::test]
async fn a_policy_change_keeps_the_apply_warning_in_the_view(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    cluster.answer_next_apply(Ok(kybernetra::manifest::Manifest {
        text: "a: webhook\n".into(),
        masked: None,
    }));
    keys(&mut cx, "cmd-enter cmd-enter");
    let warning = "something else than the review";
    assert!(
        view(&shell, &cx).status.unwrap().contains(warning),
        "{:?}",
        view(&shell, &cx).status
    );
    turn_on(&store);
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(_)));
    let status = view(&shell, &cx).status.unwrap();
    assert!(status.contains(warning), "{status}");
    keys(&mut cx, "e");
    assert!(view(&shell, &cx).status.unwrap().contains("Read-only"));
    keys(&mut cx, "cmd-l");
    assert!(
        view(&shell, &cx).status.unwrap().contains(warning),
        "{:?}",
        view(&shell, &cx).status
    );
}

#[gpui_kit::test]
async fn a_held_cmd_enter_does_not_repeat_after_a_refusal(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.dry_runs(), 1);
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    new_revision(&store);

    cx.simulate_modifiers_change(Modifiers::command());
    for _ in 0..3 {
        cx.simulate_keystrokes("cmd-enter");
        cx.run_until_parked();
    }
    assert_eq!(cluster.applies(), 0);
    assert_eq!(
        view(&shell, &cx).status.as_deref(),
        Some("This cluster's read-only setting changed in the meantime. Nothing was sent.")
    );
    assert_eq!(cluster.dry_runs(), 1);

    cx.simulate_modifiers_change(Modifiers::none());
    cx.run_until_parked();
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.dry_runs(), 2);
}

const TURN_ON_WARNING: &str = "Not turned on yet: this ends every open terminal of this cluster, also in other windows. What runs in them may go on. Press again to turn it on.";

fn notice(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |s, _| s.policy_notice().map(str::to_owned))
}

#[gpui_kit::test]
async fn turning_on_holds_the_cluster_before_the_save_task_starts(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, _store) = pod_panel(cx).await;
    cluster.record_exec_input();
    keys(&mut cx, "t enter cmd-1");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    let gate = cluster.hold_save_read_only();

    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(notice(&shell, &cx).as_deref(), Some(TURN_ON_WARNING));

    keys(&mut cx, "cmd-l");
    assert_eq!(
        access(&shell, &cx),
        Access::Restricted(Restriction::Unsaved),
        "held before the save task runs"
    );
    keys(&mut cx, "cmd-2");
    cx.simulate_input("z");
    cx.run_until_parked();
    assert_eq!(
        terminal_summary(&shell, &mut cx).status,
        "Read-only was turned on. This terminal ended; what ran may still be running. Enter tries again."
    );
    let sent = cluster.exec_input(0).expect("recorded");
    assert!(
        !sent
            .iter()
            .any(|input| matches!(input, ExecInput::Bytes(bytes) if bytes.contains(&b'z'))),
        "{sent:?}"
    );
    assert_eq!(
        access(&shell, &cx),
        Access::Restricted(Restriction::Unsaved),
        "still held while the save waits"
    );

    gate.release();
    cx.run_until_parked();
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
}

#[gpui_kit::test]
async fn turning_on_always_asks_first_with_or_without_a_terminal(cx: &mut TestAppContext) {
    // Without a terminal, through Cmd-L.
    let (shell, mut cx, _cluster, _store) = yaml(cx).await;
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(notice(&shell, &cx).as_deref(), Some(TURN_ON_WARNING));
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_button_asks_first_even_with_a_terminal_open(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, _store) = pod_panel(cx).await;
    keys(&mut cx, "t enter cmd-1");
    let at = cx
        .debug_bounds("sidebar-policy-action")
        .expect("drawn")
        .center();
    common::click_at(&mut cx, at, 1);
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(notice(&shell, &cx).as_deref(), Some(TURN_ON_WARNING));
    common::click_at(&mut cx, at, 1);
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
}

#[gpui_kit::test]
async fn turning_on_with_an_open_terminal_says_what_may_go_on_first(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, _store) = pod_panel(cx).await;
    keys(&mut cx, "t enter cmd-1");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));

    cx.simulate_modifiers_change(Modifiers::command());
    for _ in 0..2 {
        cx.simulate_keystrokes("cmd-l");
        cx.run_until_parked();
    }
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(notice(&shell, &cx).as_deref(), Some(TURN_ON_WARNING));
    let (labels, _) = shell.read_with(&cx, |s, cx| s.tabs(cx));
    assert!(!labels[1].starts_with("ended"), "{:?}", labels);
    cx.simulate_modifiers_change(Modifiers::none());
    cx.run_until_parked();

    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
    assert_eq!(notice(&shell, &cx), None);
    keys(&mut cx, "cmd-2");
    assert_eq!(
        terminal_summary(&shell, &mut cx).status,
        "Read-only was turned on. This terminal ended; what ran may still be running. Enter tries again."
    );
}

#[gpui_kit::test]
async fn a_pending_turn_on_is_cleared_by_escape_and_context(cx: &mut TestAppContext) {
    // Escape clears the pending confirmation and its warning, in the sidebar and YAML.
    let (shell, mut cx, _cluster, _store) = yaml(cx).await;
    keys(&mut cx, "e");
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(notice(&shell, &cx).as_deref(), Some(TURN_ON_WARNING));
    assert_eq!(view(&shell, &cx).status.as_deref(), Some(TURN_ON_WARNING));
    keys(&mut cx, "escape");
    assert_eq!(notice(&shell, &cx), None);
    assert_ne!(view(&shell, &cx).status.as_deref(), Some(TURN_ON_WARNING));
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(notice(&shell, &cx).as_deref(), Some(TURN_ON_WARNING));

    // A context change clears it.
    keys(&mut cx, "escape");
    keys(&mut cx, "cmd-k down enter");
    assert_eq!(notice(&shell, &cx), None);
    keys(&mut cx, "cmd-k up enter");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(notice(&shell, &cx).as_deref(), Some(TURN_ON_WARNING));
}

#[gpui_kit::test]
async fn a_warning_hidden_by_yaml_does_not_count(cx: &mut TestAppContext) {
    // Warned in the table, then YAML opened: the sidebar is hidden, so the
    // warning is not seen and the next press asks again.
    let (shell, mut cx, cluster, _store) = common::open_staging_with_store(cx).await;
    set_config_map(&cluster, json!({"a": "one"}));
    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    keys(&mut cx, "enter down cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(notice(&shell, &cx).as_deref(), Some(TURN_ON_WARNING));
    keys(&mut cx, "y");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_ne!(view(&shell, &cx).status.as_deref(), Some(TURN_ON_WARNING));
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(view(&shell, &cx).status.as_deref(), Some(TURN_ON_WARNING));
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
}

#[gpui_kit::test]
async fn a_warning_cleared_by_reload_does_not_count(cx: &mut TestAppContext) {
    // Warned in YAML, then reloaded: the warning is gone, so the next press asks again.
    let (shell, mut cx, _cluster, _store) = yaml(cx).await;
    keys(&mut cx, "cmd-l");
    assert_eq!(view(&shell, &cx).status.as_deref(), Some(TURN_ON_WARNING));
    keys(&mut cx, "r");
    assert_ne!(view(&shell, &cx).status.as_deref(), Some(TURN_ON_WARNING));
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(view(&shell, &cx).status.as_deref(), Some(TURN_ON_WARNING));
}

#[gpui_kit::test]
async fn a_warning_shows_over_a_failed_yaml_read(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, _store) = yaml(cx).await;
    cluster.fail_next_manifest(kybernetra::topology::TopologyError::Replaced);
    keys(&mut cx, "r");
    assert_eq!(view(&shell, &cx).level, Level::Bad);
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(view(&shell, &cx).status.as_deref(), Some(TURN_ON_WARNING));
    assert_eq!(view(&shell, &cx).level, Level::Warning);
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
}

#[gpui_kit::test]
async fn a_warning_shows_while_yaml_loads(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, _store) = yaml(cx).await;
    let gate = cluster.hold_manifest();
    keys(&mut cx, "r");
    assert_eq!(view(&shell, &cx).status.as_deref(), Some("Loading\u{2026}"));
    assert_eq!(view(&shell, &cx).level, Level::Neutral);
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(view(&shell, &cx).status.as_deref(), Some(TURN_ON_WARNING));
    assert_eq!(view(&shell, &cx).level, Level::Warning);
    gate.release();
    cx.run_until_parked();
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
}

#[gpui_kit::test]
async fn a_warning_shows_over_the_leaving_draft_warning(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, _store) = draft(cx).await;
    keys(&mut cx, "cmd-r");
    assert!(
        view(&shell, &cx)
            .status
            .as_deref()
            .is_some_and(|s| s.starts_with("This draft has changes."))
    );
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(view(&shell, &cx).status.as_deref(), Some(TURN_ON_WARNING));
    assert_eq!(view(&shell, &cx).level, Level::Warning);
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
}

#[gpui_kit::test]
async fn a_pending_turn_on_stays_warned_in_a_draft(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, _store) = yaml(cx).await;
    keys(&mut cx, "cmd-l");
    assert_eq!(view(&shell, &cx).status.as_deref(), Some(TURN_ON_WARNING));
    keys(&mut cx, "e");
    assert_eq!(view(&shell, &cx).status.as_deref(), Some(TURN_ON_WARNING));
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
}

#[gpui_kit::test]
async fn a_pending_turn_on_is_cleared_by_a_new_revision(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, store) = common::open_staging_with_store(cx).await;
    keys(&mut cx, "cmd-l");
    assert_eq!(notice(&shell, &cx).as_deref(), Some(TURN_ON_WARNING));
    new_revision(&store);
    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    keys(&mut cx, "enter down y");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(notice(&shell, &cx), None);
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(notice(&shell, &cx).as_deref(), Some(TURN_ON_WARNING));
}

#[gpui_kit::test]
async fn a_review_is_withdrawn_when_another_window_turns_read_only_on(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    let before = view(&shell, &cx).text;
    turn_on(&store);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    assert_eq!(view(&shell, &cx).text, before);
    assert_eq!(
        view(&shell, &cx).status.as_deref(),
        Some(
            "Read-only for all contexts of this cluster. The review was withdrawn; your draft \
             is kept."
        )
    );
    cx.simulate_input("x");
    cx.run_until_parked();
    assert!(view(&shell, &cx).text.contains('x'));
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.dry_runs(), 1);
    assert_eq!(cluster.applies(), 0);
}

#[gpui_kit::test]
async fn a_review_from_before_on_and_off_is_withdrawn(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    let before = view(&shell, &cx).text;
    new_revision(&store);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    assert_eq!(view(&shell, &cx).text, before);
    assert_eq!(
        view(&shell, &cx).status.as_deref(),
        Some(
            "This cluster's read-only setting changed in the meantime. Nothing was sent. The \
             review was withdrawn; your draft is kept."
        )
    );
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert_eq!(cluster.dry_runs(), 2);
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
}

#[gpui_kit::test]
async fn a_running_dry_run_is_dropped(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    let gate = cluster.hold_manifest();
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert_eq!(cluster.dry_runs(), 1);
    turn_on(&store);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    gate.release();
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    assert_eq!(cluster.dry_runs(), 1);
    assert_eq!(cluster.applies(), 0);
}

#[gpui_kit::test]
async fn a_draft_can_be_reviewed_after_another_window_turned_on_and_off(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    new_revision(&store);
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert_eq!(cluster.dry_runs(), 1);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
}

#[gpui_kit::test]
async fn a_review_withdrawn_by_read_only_is_cleared_when_it_is_turned_off(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    let before = view(&shell, &cx).text;
    turn_on(&store);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    assert_eq!(
        view(&shell, &cx).status.as_deref(),
        Some(
            "Read-only for all contexts of this cluster. The review was withdrawn; your draft \
             is kept."
        )
    );
    turn_off(&store);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    assert_eq!(view(&shell, &cx).text, before);
    assert_eq!(view(&shell, &cx).status.as_deref(), Some(DRAFT_TEXT));
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert_eq!(cluster.dry_runs(), 2);
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
}

#[gpui_kit::test]
async fn a_draft_refused_while_read_only_is_ready_again_when_it_is_turned_off(
    cx: &mut TestAppContext,
) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    turn_on(&store);
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    assert_eq!(
        view(&shell, &cx).status.as_deref(),
        Some("Read-only for all contexts of this cluster.")
    );
    assert_eq!(cluster.dry_runs(), 0);
    turn_off(&store);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).status.as_deref(), Some(DRAFT_TEXT));
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert_eq!(cluster.dry_runs(), 1);
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
}

#[gpui_kit::test]
async fn a_dry_run_from_before_on_and_off_shows_no_review(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    let gate = cluster.hold_manifest();
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert_eq!(cluster.dry_runs(), 1);
    new_revision(&store);
    gate.release();
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    assert_eq!(
        view(&shell, &cx).status.as_deref(),
        Some("This cluster's read-only setting changed in the meantime. Nothing was sent.")
    );
    assert_eq!(cluster.dry_runs(), 1);
    assert_eq!(cluster.applies(), 0);
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert_eq!(cluster.dry_runs(), 2);
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
}

#[gpui_kit::test]
async fn a_stale_turn_off_notice_is_cleared_when_read_only_is_turned_off(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = common::open_staging_with_store(cx).await;
    keys(&mut cx, "cmd-l");
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
    new_revision(&store);
    turn_on(&store);
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
    assert_eq!(
        notice(&shell, &cx).as_deref(),
        Some("Another window changed this cluster's setting. Read-only is still on; press again.")
    );
    turn_off(&store);
    set_config_map(&cluster, json!({"a": "one"}));
    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    keys(&mut cx, "enter down y");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(notice(&shell, &cx), None);
}

#[gpui_kit::test]
async fn a_sent_apply_is_still_reported(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    let gate = cluster.hold_manifest();
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    turn_on(&store);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    gate.release();
    cx.run_until_parked();
    let summary = view(&shell, &cx);
    assert_eq!(summary.stage, Stage::View);
    assert!(
        summary
            .status
            .as_deref()
            .is_some_and(|s| s.contains("Applied.")),
        "{:?}",
        summary.status
    );
    assert_eq!(cluster.applies(), 1);
}

#[gpui_kit::test]
async fn a_failed_save_stays_read_only_here_and_can_be_saved(cx: &mut TestAppContext) {
    let store = Store::temp();
    common::seed_writable(&store, &staging_identity());
    let (shell, mut cx, cluster) = staging_with(store.clone(), cx).await;
    let lock = store
        .path()
        .unwrap()
        .parent()
        .unwrap()
        .join("clusters.lock");
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();

    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    keys(&mut cx, "cmd-l");
    assert_eq!(
        access(&shell, &cx),
        Access::Restricted(Restriction::Unsaved)
    );
    assert_eq!(
        policy_text(&shell, &cx),
        "Read-only in this window. Until that is saved, other windows and the next start do not \
         know."
    );
    assert_eq!(
        notice(&shell, &cx).as_deref(),
        Some("The cluster settings could not be saved.")
    );

    keys(&mut cx, "down y e");
    assert_eq!(view(&shell, &cx).stage, Stage::View);
    keys(&mut cx, "escape");
    cx.simulate_keystrokes(":");
    cx.simulate_input("po");
    keys(&mut cx, "enter down enter t");
    let (containers, status) = shell.read_with(&cx, |s, _| s.picking()).expect("refusal");
    assert!(containers.is_empty());
    assert!(status.unwrap().contains("Read-only"));
    assert!(cluster.exec_requests().is_empty());
    keys(&mut cx, "escape");

    // Another context and back: still read-only here, and still blocked.
    keys(&mut cx, "cmd-k down enter");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(_)));
    keys(&mut cx, "cmd-k up enter");
    assert_eq!(
        access(&shell, &cx),
        Access::Restricted(Restriction::Unsaved)
    );
    keys(&mut cx, "down y e");
    assert_eq!(view(&shell, &cx).stage, Stage::View);
    keys(&mut cx, "escape");
    cx.simulate_keystrokes(":");
    cx.simulate_input("po");
    keys(&mut cx, "enter down enter t");
    let (containers, _) = shell.read_with(&cx, |s, _| s.picking()).expect("refusal");
    assert!(containers.is_empty());
    assert!(cluster.exec_requests().is_empty());
    keys(&mut cx, "escape");

    std::fs::remove_dir(&lock).unwrap();
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
}

#[gpui_kit::test]
async fn an_old_access_answer_does_not_overwrite_a_newer_policy(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, _store) = common::open_staging_with_store(cx).await;
    set_config_map(&cluster, json!({"a": "one"}));
    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    keys(&mut cx, "enter down");
    let gate = cluster.hold_access();
    keys(&mut cx, "y");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
    gate.release();
    cx.run_until_parked();
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
}

#[gpui_kit::test]
async fn a_terminal_still_connecting_ends_when_another_window_turns_read_only_on(
    cx: &mut TestAppContext,
) {
    let (shell, mut cx, cluster, store) = pod_panel(cx).await;
    cluster.record_exec_input();
    let gate = cluster.hold_exec();
    keys(&mut cx, "t enter");
    turn_on(&store);
    gate.release();
    cx.run_until_parked();
    let summary = terminal_summary(&shell, &mut cx);
    assert_eq!(
        summary.status,
        "Read-only for all contexts of this cluster. Enter tries again."
    );
    let screen: String = summary
        .screen
        .rows
        .iter()
        .map(|row| row.text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!screen.contains("Synthetic shell"), "{screen}");
    assert!(cluster.exec_input(0).expect("recorded").is_empty());
}

#[gpui_kit::test]
async fn a_terminal_ended_by_read_only_is_writable_again_after_it_is_turned_off(
    cx: &mut TestAppContext,
) {
    let (shell, mut cx, cluster, _store) = pod_panel(cx).await;
    cluster.record_exec_input();
    keys(&mut cx, "t enter cmd-1");
    keys(&mut cx, "cmd-l");
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));

    let ended = "Read-only was turned on. This terminal ended; what ran may still be running. Enter tries again.";
    keys(&mut cx, "cmd-2");
    let summary = terminal_summary(&shell, &mut cx);
    assert_eq!(summary.status, ended);
    assert!(matches!(summary.access, Access::ReadOnly(Some(_))));
    assert_eq!(cluster.exec_requests().len(), 1);

    keys(&mut cx, "cmd-1 cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    keys(&mut cx, "cmd-2");
    let summary = terminal_summary(&shell, &mut cx);
    assert_eq!(summary.status, ended);
    assert!(matches!(summary.access, Access::Writable(_)));
    assert_eq!(cluster.exec_requests().len(), 1);
    let sent = cluster.exec_input(0).expect("recorded");
    assert!(
        !sent
            .iter()
            .any(|input| matches!(input, ExecInput::Bytes(_))),
        "{sent:?}"
    );
    keys(&mut cx, "enter");
    cx.run_until_parked();
    assert_eq!(cluster.exec_requests().len(), 2);
}

#[gpui_kit::test]
async fn a_refused_terminal_is_writable_again_after_read_only_is_turned_off(
    cx: &mut TestAppContext,
) {
    let (shell, mut cx, cluster, store) = pod_panel(cx).await;
    keys(&mut cx, "t");
    turn_on(&store);
    keys(&mut cx, "enter");
    let refused = "Read-only for all contexts of this cluster. Enter tries again.";
    let summary = terminal_summary(&shell, &mut cx);
    assert_eq!(summary.status, refused);
    assert!(matches!(summary.access, Access::ReadOnly(Some(_))));
    assert!(cluster.exec_requests().is_empty());

    turn_off(&store);
    keys(&mut cx, "cmd-1 cmd-2");
    let summary = terminal_summary(&shell, &mut cx);
    assert_eq!(summary.status, refused);
    assert!(matches!(summary.access, Access::Writable(_)));
    assert!(cluster.exec_requests().is_empty());
    keys(&mut cx, "enter");
    cx.run_until_parked();
    assert_eq!(cluster.exec_requests().len(), 1);
}
