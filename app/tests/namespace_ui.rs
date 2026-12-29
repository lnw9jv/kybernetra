//! Choosing the namespace of the table, or all of them, from the field over it.

mod common;

use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use kybernetra::session::Row;
use kybernetra_app::shell::Shell;
use kybernetra_cluster::mock::MockCluster;

fn keys(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split_whitespace() {
        cx.simulate_keystrokes(key);
        let keystroke = gpui_kit::Keystroke::parse(key.to_string().leak()).unwrap();
        cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
        cx.run_until_parked();
    }
}

fn type_in(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_input(text);
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

/// What the menu offers, `*` for all namespaces, and which Enter would choose.
fn menu(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<(Vec<String>, usize)> {
    shell.read_with(cx, |shell, _| {
        let (choices, highlight) = shell.namespace_menu()?;
        let choices = choices.iter().cloned();
        let said = choices.map(|choice| choice.unwrap_or_else(|| "*".into()));
        Some((said.collect(), highlight))
    })
}

fn offers(names: &[&str], highlight: usize) -> Option<(Vec<String>, usize)> {
    let names = names.iter().map(|name| name.to_string());
    Some((names.collect(), highlight))
}

/// The namespaces of the rows on screen.
fn shown(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |shell, _| {
        let rows = shell.session().rows().iter();
        let mut names: Vec<_> = rows.filter_map(|row| row.namespace.clone()).collect();
        names.dedup();
        names
    })
}

/// `namespace/name` of the object in the panel.
fn opened(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| {
        let object = shell.session().detail()?.source();
        Some(format!("{}/{}", object.namespace, object.name))
    })
}

fn last_watch(cluster: &MockCluster) -> (String, Option<String>) {
    cluster.watches().last().cloned().expect("a watch")
}

async fn open(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.table_focus().clone().focus(window, cx)
    });
    cx.run_until_parked();
    (shell, cx, cluster)
}

#[gpui_kit::test]
async fn all_namespaces_by_keyboard_opens_the_right_one_of_two(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    keys(&mut cx, "n");
    assert_eq!(menu(&shell, &cx), offers(&["*", "default", "payments"], 2));
    assert_eq!(shown(&shell, &cx), ["payments"], "nothing chosen yet");
    keys(&mut cx, "up up enter");
    assert_eq!(menu(&shell, &cx), None);
    assert_eq!(last_watch(&cluster), ("deployments".into(), None));
    assert_eq!(shown(&shell, &cx), ["default", "payments"]);

    // `checkout` is in both.
    keys(&mut cx, "down enter");
    assert_eq!(opened(&shell, &cx).as_deref(), Some("default/checkout"));
    keys(&mut cx, "escape down enter");
    assert_eq!(opened(&shell, &cx).as_deref(), Some("payments/checkout"));
    // So do its links, and then its YAML.
    keys(&mut cx, "escape up enter down enter");
    assert_eq!(
        opened(&shell, &cx).as_deref(),
        Some("default/checkout-6f5c")
    );
    assert_eq!(last_watch(&cluster), ("replicasets".into(), None));
    keys(&mut cx, "y");
    let yaml = shell.read_with(&cx, |shell, cx| shell.yaml_summary(cx).expect("yaml"));
    assert!(format!("{yaml:?}").contains("default"), "{yaml:?}");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn all_namespaces_by_mouse_opens_the_right_one_of_two(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    assert!(cx.debug_bounds("row-namespace-checkout").is_none());
    click(&mut cx, "namespace-button");
    // Below its field, inside the window and over the table.
    let (field, below) = (
        cx.debug_bounds("namespace-button").unwrap(),
        cx.debug_bounds("namespace-menu").unwrap(),
    );
    assert!(below.top() >= field.bottom() && below.right() == field.right());
    click(&mut cx, "namespace-0");
    assert!(cx.debug_bounds("row-namespace-checkout").is_some());
    click(&mut cx, "row-default/checkout");
    assert_eq!(opened(&shell, &cx).as_deref(), Some("default/checkout"));
    click(&mut cx, "row-payments/checkout");
    assert_eq!(opened(&shell, &cx).as_deref(), Some("payments/checkout"));
}

#[gpui_kit::test]
async fn the_scope_stays_with_other_kinds_and_a_reconnect(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    keys(&mut cx, "n up up enter :");
    type_in(&mut cx, "po");
    keys(&mut cx, "enter");
    assert_eq!(last_watch(&cluster), ("pods".into(), None));
    cluster.move_namespace("orders");
    cx.simulate_keystrokes("cmd-r");
    cx.run_until_parked();
    assert_eq!(last_watch(&cluster), ("pods".into(), None));
    assert_eq!(shown(&shell, &cx), ["default", "payments"]);

    // Another context has a namespace of its own.
    cx.simulate_keystrokes("cmd-k");
    keys(&mut cx, "down enter");
    let namespace = shell.read_with(&cx, |shell, _| {
        shell.session().target().unwrap().namespace.clone()
    });
    assert_eq!(namespace.as_deref(), Some("payments"));
}

#[gpui_kit::test]
async fn a_query_finds_a_namespace_and_escape_changes_nothing(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    keys(&mut cx, "down enter n");
    type_in(&mut cx, "def");
    assert_eq!(menu(&shell, &cx), offers(&["default"], 0));
    let before = opened(&shell, &cx);
    keys(&mut cx, "escape");
    assert_eq!(menu(&shell, &cx), None);
    assert_eq!(opened(&shell, &cx), before, "the panel stays");
    let focused =
        cx.update(|window, cx| shell.read(cx).details_focus().contains_focused(window, cx));
    assert!(focused, "and has the keys again");

    keys(&mut cx, "n");
    type_in(&mut cx, "zzz");
    assert_eq!(menu(&shell, &cx), offers(&[], 0));
    keys(&mut cx, "enter");
    assert!(menu(&shell, &cx).is_some(), "nothing to choose");
    keys(&mut cx, "escape n");
    type_in(&mut cx, "def");
    keys(&mut cx, "enter");
    assert_eq!(
        last_watch(&cluster),
        ("deployments".into(), Some("default".into()))
    );
    assert_eq!(opened(&shell, &cx), None);
}

/// An account that may not list namespaces types the name of its own.
#[gpui_kit::test]
async fn a_typed_name_is_taken_without_a_list(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cluster.forbid("", "namespaces");
    keys(&mut cx, "n");
    assert_eq!(menu(&shell, &cx), offers(&["*", "payments"], 1));
    type_in(&mut cx, "team-a");
    assert_eq!(menu(&shell, &cx), offers(&["team-a"], 0));
    keys(&mut cx, "enter");
    let chosen = ("deployments".into(), Some("team-a".into()));
    assert_eq!(last_watch(&cluster), chosen);
    cluster.move_namespace("orders");
    cx.simulate_keystrokes("cmd-r");
    cx.run_until_parked();
    assert_eq!(last_watch(&cluster), chosen);
    // The context's own is still one key away.
    keys(&mut cx, "n");
    assert_eq!(menu(&shell, &cx), offers(&["*", "team-a", "orders"], 1));
}

#[gpui_kit::test]
async fn a_refused_list_of_all_namespaces_is_not_an_empty_one(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cluster.forbid_in_all_namespaces("apps", "deployments");
    keys(&mut cx, "n up up enter");
    let message = shell.read_with(&cx, |shell, _| {
        kybernetra_app::shell::list_message(shell.session())
    });
    assert_eq!(
        message.as_deref(),
        Some("Access denied: cannot watch deployments in all namespaces")
    );
    // The way back is where it was.
    keys(&mut cx, "n");
    type_in(&mut cx, "pay");
    keys(&mut cx, "enter");
    assert_eq!(shown(&shell, &cx), ["payments"]);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn nodes_have_no_namespace_to_choose(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    keys(&mut cx, ":");
    type_in(&mut cx, "no");
    keys(&mut cx, "enter n");
    assert_eq!(menu(&shell, &cx), None);
    assert!(cx.debug_bounds("namespace-button").is_none());
}

/// The menu closes with what it was opened over, and reads nothing any more.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn it_closes_on_a_click_elsewhere_and_on_a_reconnect(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    keys(&mut cx, "n");
    click(&mut cx, "row-refunds");
    assert_eq!(menu(&shell, &cx), None);
    assert_eq!(opened(&shell, &cx), None, "the click only closed it");
    for closes in ["cmd-r", "cmd-k"] {
        keys(&mut cx, "n");
        assert!(menu(&shell, &cx).is_some(), "{closes}");
        cx.simulate_keystrokes(closes);
        cx.run_until_parked();
        assert_eq!(menu(&shell, &cx), None, "{closes}");
        cx.simulate_modifiers_change(Modifiers::none());
    }
    keys(&mut cx, "escape down");
    let row = shell.read_with(&cx, |shell, _| shell.highlighted_row().is_some());
    assert!(row, "the table has the keys");
}

/// With the panel open in a small window, name, namespace and status still fit.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_namespace_fits_a_narrow_table(cx: &mut TestAppContext) {
    let (_shell, mut cx, _) = open(cx).await;
    keys(&mut cx, "n up up enter down enter");
    for width in [800., 1_000., 1_200., 1_600.] {
        cx.simulate_resize(size(px(width), px(600.)));
        cx.run_until_parked();
        let table = cx.debug_bounds("resource-table").unwrap();
        for part in [
            "row-namespace-ledger",
            "row-name-ledger",
            "row-status-ledger",
        ] {
            let cell = cx.debug_bounds(part).expect(part);
            assert!(cell.right() <= table.right(), "{width}: {part}");
            assert!(cell.size.width >= px(60.), "{width}: {part}");
        }
        let field = cx.debug_bounds("namespace-button").unwrap();
        assert!(field.right() <= table.right(), "{width}");
    }
}

/// Typing can be faster than the cluster: the name that was typed is chosen, not
/// one that merely was the best match before the list was there.
#[gpui_kit::test]
async fn a_late_list_moves_the_highlight_to_the_best_match(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let listed = |names: &[&str]| {
        let rows = names.iter().map(|name| Row {
            name: name.to_string(),
            uid: format!("uid-{name}"),
            ..Default::default()
        });
        cluster.set_rows("", "namespaces", rows.collect());
    };
    let late = || cluster.disconnect_next_watch("", "namespaces", "late");
    late();
    keys(&mut cx, "n");
    type_in(&mut cx, "pay");
    assert_eq!(menu(&shell, &cx), offers(&["payments", "pay"], 0));
    listed(&["pay", "payments"]);
    cx.run_until_parked();
    assert_eq!(menu(&shell, &cx), offers(&["pay", "payments"], 0));
    keys(&mut cx, "enter");
    assert_eq!(last_watch(&cluster).1.as_deref(), Some("pay"));

    // The arrows are the user's word, and an untouched menu stays on what is in use.
    late();
    keys(&mut cx, "n");
    type_in(&mut cx, "a");
    keys(&mut cx, "down down");
    assert_eq!(menu(&shell, &cx), offers(&["*", "pay", "payments", "a"], 2));
    listed(&["alpha", "pay", "payments"]);
    cx.run_until_parked();
    assert_eq!(
        menu(&shell, &cx),
        offers(&["*", "alpha", "pay", "payments"], 3)
    );
    late();
    keys(&mut cx, "escape n");
    listed(&["alpha", "beta", "pay"]);
    cx.run_until_parked();
    assert_eq!(menu(&shell, &cx), offers(&["*", "alpha", "beta", "pay"], 3));
}

#[gpui_kit::test]
async fn without_a_list_the_namespace_the_context_moved_to_is_offered(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cluster.forbid("", "namespaces");
    cluster.move_namespace("orders");
    cx.simulate_keystrokes("cmd-r");
    cx.run_until_parked();
    keys(&mut cx, "n");
    assert_eq!(menu(&shell, &cx), offers(&["*", "orders"], 1));
    keys(&mut cx, "up enter n");
    assert_eq!(menu(&shell, &cx), offers(&["*", "orders"], 0));
}

#[gpui_kit::test]
async fn a_log_and_a_terminal_are_of_the_pod_in_its_own_namespace(cx: &mut TestAppContext) {
    let (_shell, mut cx, cluster) = open(cx).await;
    keys(&mut cx, "n up up enter :");
    type_in(&mut cx, "po");
    keys(&mut cx, "enter down enter l enter escape t enter");
    let (logs, shells) = (cluster.log_requests(), cluster.exec_requests());
    assert_eq!((logs.len(), shells.len()), (1, 1));
    for pod in [&logs[0].pod, &shells[0].pod] {
        assert_eq!(
            (pod.namespace.as_str(), pod.name.as_str()),
            ("default", "checkout-6f5c-qrstu")
        );
    }
}
