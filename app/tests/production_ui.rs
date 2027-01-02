//! A cluster marked as production says so in the sidebar and wherever
//! something can be changed, and any context of the cluster sees the mark.

mod common;

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{ClipboardItem, Entity, Modifiers, TestAppContext, VisualTestContext};
use kybernetra::cluster::{Access, Identity, Restriction};
use kybernetra_app::shell::Shell;
use kybernetra_app::terminal::TerminalSummary;
use kybernetra_app::yaml::Stage;
use kybernetra_cluster::mock::{self, MockCluster};
use kybernetra_cluster::settings::{Store, UNLOCKABLE_TEXT};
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

fn production(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |s, _| s.production())
}

fn notice(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |s, _| s.policy_notice().map(str::to_owned))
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

/// Opens the writable staging demo.
async fn open_staging(cx: &mut TestAppContext) -> Opened {
    common::open_staging_with_store(cx).await
}

/// Opens the staging demo over `store`.
async fn open_staging_with(store: Store, cx: &mut TestAppContext) -> Opened {
    let (contexts, connector) = mock::demo();
    let cluster = connector.cluster(&contexts[0]).expect("staging cluster");
    cluster.set_clock(common::RECEIVED);
    let (shell, mut cx) =
        common::open_with_store(cx, contexts, Arc::new(connector), store.clone()).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    (shell, cx, cluster, store)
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
async fn cmd_p_marks_and_unmarks_the_cluster(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, store) = open_staging(cx).await;
    assert!(!production(&shell, &cx));
    assert!(
        bar(&shell, &mut cx)
            .split_whitespace()
            .any(|key| key == "⌘P")
    );
    keys(&mut cx, "cmd-p");
    assert!(production(&shell, &cx));
    assert!(store.production(&staging_identity()));
    keys(&mut cx, "cmd-p");
    assert!(!production(&shell, &cx));
    assert!(!store.production(&staging_identity()));
}

#[gpui_kit::test]
async fn cmd_p_works_in_the_details_panel(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, store) = pod_panel(cx).await;
    assert!(
        bar(&shell, &mut cx)
            .split_whitespace()
            .any(|key| key == "⌘P")
    );
    keys(&mut cx, "cmd-p");
    assert!(production(&shell, &cx));
    assert!(store.production(&staging_identity()));
    keys(&mut cx, "cmd-p");
    assert!(!production(&shell, &cx));
    assert!(!store.production(&staging_identity()));
}

#[gpui_kit::test]
async fn a_held_cmd_p_marks_once(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, _store) = open_staging(cx).await;
    cx.simulate_modifiers_change(Modifiers::command());
    for _ in 0..2 {
        cx.simulate_keystrokes("cmd-p");
        cx.run_until_parked();
    }
    assert!(production(&shell, &cx));
    cx.simulate_modifiers_change(Modifiers::none());
    cx.run_until_parked();
    keys(&mut cx, "cmd-p");
    assert!(!production(&shell, &cx));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_production_button_marks_and_unmarks(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, store) = open_staging(cx).await;
    let at = cx
        .debug_bounds("sidebar-production-action")
        .expect("drawn")
        .center();
    common::click_at(&mut cx, at, 1);
    assert!(production(&shell, &cx));
    assert!(store.production(&staging_identity()));

    let at = cx
        .debug_bounds("sidebar-production-action")
        .expect("drawn")
        .center();
    common::click_at(&mut cx, at, 2);
    assert!(production(&shell, &cx));
    common::click_at(&mut cx, at, 1);
    assert!(!production(&shell, &cx));
    assert!(!store.production(&staging_identity()));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_second_click_on_the_read_only_button_changes_nothing_else(cx: &mut TestAppContext) {
    for marked in [false, true] {
        let (shell, mut cx, _cluster, store) = open_staging_with(Store::temp(), cx).await;
        assert_eq!(access(&shell, &cx), Access::ReadOnly(None));
        if marked {
            keys(&mut cx, "cmd-p");
            assert!(production(&shell, &cx));
            assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
        }
        let at = cx
            .debug_bounds("sidebar-policy-action")
            .expect("drawn")
            .center();
        common::click_at(&mut cx, at, 1);
        assert!(matches!(access(&shell, &cx), Access::Writable(_)));
        common::click_at(&mut cx, at, 1);
        assert!(matches!(access(&shell, &cx), Access::Writable(_)));
        assert_eq!(production(&shell, &cx), marked);
        assert_eq!(store.production(&staging_identity()), marked);
    }
}

#[gpui_kit::test]
async fn a_failed_save_keeps_the_mark_and_says_so(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, store) = open_staging(cx).await;
    let lock = store.path().unwrap().with_file_name("clusters.lock");
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();

    keys(&mut cx, "cmd-p");
    assert!(!production(&shell, &cx));
    assert_eq!(
        notice(&shell, &cx).as_deref(),
        Some("The cluster settings could not be saved.")
    );
    assert_eq!(
        access(&shell, &cx),
        Access::Restricted(Restriction::Settings(UNLOCKABLE_TEXT))
    );
    assert_eq!(
        policy_text(&shell, &cx),
        "Read-only. The saved cluster settings cannot be locked."
    );

    std::fs::remove_dir(&lock).unwrap();
    keys(&mut cx, "cmd-p");
    assert!(production(&shell, &cx));
    assert!(store.production(&staging_identity()));
    assert_eq!(notice(&shell, &cx), None);
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert_eq!(policy_text(&shell, &cx), "Writable.");
}

#[gpui_kit::test]
async fn cmd_p_during_checking_reads_the_access_again(cx: &mut TestAppContext) {
    let (contexts, connector) = mock::demo();
    let cluster = connector.cluster(&contexts[0]).expect("staging cluster");
    cluster.set_clock(common::RECEIVED);
    let store = common::writable_demo_store();
    let gate = cluster.hold_access();
    let (shell, mut cx) =
        common::open_with_store(cx, contexts, Arc::new(connector), store.clone()).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(access(&shell, &cx), Access::Checking);

    keys(&mut cx, "cmd-p");
    assert!(production(&shell, &cx));
    assert!(store.production(&staging_identity()));
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));

    gate.release();
    cx.run_until_parked();
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    keys(&mut cx, "cmd-l cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
}

#[gpui_kit::test]
async fn marking_a_new_cluster_keeps_it_read_only(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, store) = open_staging_with(Store::temp(), cx).await;
    assert_eq!(access(&shell, &cx), Access::ReadOnly(None));

    keys(&mut cx, "cmd-p");
    assert!(production(&shell, &cx));
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
    assert_eq!(
        policy_text(&shell, &cx),
        "Read-only for all contexts of this cluster."
    );
    keys(&mut cx, "cmd-l");
    assert!(matches!(access(&shell, &cx), Access::Writable(_)));
    assert!(store.production(&staging_identity()));
}

#[gpui_kit::test]
async fn every_context_of_the_cluster_shows_the_same_mark(cx: &mut TestAppContext) {
    let (mut contexts, mut connector) = mock::demo();
    let staging = connector.cluster(&contexts[0]).expect("staging cluster");
    let mut again = contexts[0].clone();
    again.name = "staging-again".into();
    connector.add(&again, staging);
    contexts.insert(1, again);
    let (shell, mut cx) = common::open_with_store(
        cx,
        contexts,
        Arc::new(connector),
        common::writable_demo_store(),
    )
    .await;

    keys(&mut cx, "enter");
    assert!(!production(&shell, &cx));
    keys(&mut cx, "cmd-p");
    assert!(production(&shell, &cx));
    keys(&mut cx, "cmd-k down enter");
    assert!(production(&shell, &cx));
    keys(&mut cx, "cmd-k down enter");
    assert!(!production(&shell, &cx));
    keys(&mut cx, "cmd-k up up enter");
    assert!(production(&shell, &cx));
}

#[gpui_kit::test]
async fn another_window_marking_production_keeps_a_review(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, store) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    store.set_production(&staging_identity(), true).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert!(production(&shell, &cx));
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
}

#[gpui_kit::test]
async fn a_policy_action_reads_the_mark_again(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, store) = open_staging(cx).await;
    store.set_production(&staging_identity(), true).unwrap();
    keys(&mut cx, "cmd-l cmd-l");
    assert!(matches!(access(&shell, &cx), Access::ReadOnly(Some(_))));
    assert!(production(&shell, &cx));
}

#[gpui_kit::test]
async fn yaml_does_not_change_the_mark(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, store) = yaml(cx).await;
    assert!(
        !bar(&shell, &mut cx)
            .split_whitespace()
            .any(|key| key == "⌘P")
    );
    keys(&mut cx, "cmd-p");
    assert!(!production(&shell, &cx));
    assert!(!store.production(&staging_identity()));

    keys(&mut cx, "e");
    assert!(
        !bar(&shell, &mut cx)
            .split_whitespace()
            .any(|key| key == "⌘P")
    );
    keys(&mut cx, "cmd-p");
    assert!(!production(&shell, &cx));

    let text = view(&shell, &cx).text.replace("a: one", "a: two");
    write(&mut cx, &text);
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert!(
        !bar(&shell, &mut cx)
            .split_whitespace()
            .any(|key| key == "⌘P")
    );
    keys(&mut cx, "cmd-p");
    assert!(!production(&shell, &cx));
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert!(!store.production(&staging_identity()));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_mark_stands_where_something_can_be_changed(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster, _store) = open_staging(cx).await;
    keys(&mut cx, "cmd-p");
    assert!(cx.debug_bounds("sidebar-policy-production").is_some());
    // The label wraps rather than spilling out of the fixed-height button.
    assert!(
        cx.debug_bounds("sidebar-production-action")
            .unwrap()
            .size
            .height
            > gpui_kit::px(26.)
    );

    set_config_map(&cluster, json!({"a": "one"}));
    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    keys(&mut cx, "enter down y");
    assert!(cx.debug_bounds("yaml-production").is_some());
    keys(&mut cx, "e");
    assert!(cx.debug_bounds("yaml-production").is_some());
    let text = view(&shell, &cx).text.replace("a: one", "a: two");
    write(&mut cx, &text);
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert!(cx.debug_bounds("yaml-production").is_some());
    keys(&mut cx, "escape escape escape escape");
    assert!(cx.debug_bounds("sidebar-policy-production").is_some());

    cx.simulate_keystrokes(":");
    cx.simulate_input("po");
    keys(&mut cx, "enter down enter");
    keys(&mut cx, "l");
    assert!(cx.debug_bounds("logs-production").is_some());
    keys(&mut cx, "escape");
    keys(&mut cx, "t");
    assert!(cx.debug_bounds("pick-production").is_some());
    keys(&mut cx, "enter");
    assert!(cx.debug_bounds("terminal-production").is_some());

    keys(&mut cx, "cmd-1 cmd-p");
    assert!(!production(&shell, &cx));
    assert!(cx.debug_bounds("sidebar-policy-production").is_none());
    keys(&mut cx, "cmd-2");
    assert!(cx.debug_bounds("terminal-production").is_none());
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn another_window_marks_production_and_the_open_draft_shows_it(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, store) = draft(cx).await;
    assert!(!production(&shell, &cx));
    assert!(cx.debug_bounds("yaml-production").is_none());

    store.set_production(&staging_identity(), true).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(production(&shell, &cx));
    assert!(cx.debug_bounds("yaml-production").is_some());
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_new_terminal_reads_the_mark_from_another_window(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster, store) = pod_panel(cx).await;
    store.set_production(&staging_identity(), true).unwrap();
    keys(&mut cx, "t enter");
    assert!(cx.debug_bounds("terminal-production").is_some());
    assert!(terminal_summary(&shell, &mut cx).production);
}
