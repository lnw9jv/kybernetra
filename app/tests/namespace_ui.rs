//! Choosing the namespaces of the table, one, several or all, from the field over it.

mod common;

use gpui_kit::{
    Entity, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size,
};
use jiff::{Timestamp, ZonedDateTime};
use kybernetra::navigation::Scope;
use kybernetra::session::{
    Failure, Received, Row, Session, Skipped, Ticket, Trouble, WatchUpdate, Why,
};
use kybernetra_app::shell::{Shell, clock, stale_banner};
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

/// The names of the Event rows on screen, filtered or not.
fn events_shown(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |shell, _| {
        shell
            .visible_rows()
            .into_iter()
            .map(|row| row.name.clone())
            .collect()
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
        shell.session().target().unwrap().scope.title()
    });
    assert_eq!(namespace, "payments");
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
    let late = || cluster.silence_next_watch("", "namespaces");
    late();
    keys(&mut cx, "n");
    type_in(&mut cx, "pay");
    assert_eq!(menu(&shell, &cx), offers(&["payments"], 0));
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
    assert_eq!(menu(&shell, &cx), offers(&["*", "pay", "payments"], 2));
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

/// `shared` in each of three namespaces, and only there.
async fn open_three(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, cx, cluster) = open(cx).await;
    let named = |name: &str| Row {
        name: name.into(),
        uid: format!("uid-{name}"),
        ..Default::default()
    };
    let names = ["default", "orders", "payments"];
    cluster.set_rows("", "namespaces", names.map(named).into());
    cluster.set_rows("apps", "deployments", names.map(shared).into());
    cx.run_until_parked();
    (shell, cx, cluster)
}

fn shared(namespace: &str) -> Row {
    Row {
        name: "shared".into(),
        namespace: Some(namespace.into()),
        uid: format!("uid-{namespace}-shared"),
        ..Default::default()
    }
}

/// Several watches are shown together at most every 100 ms.
fn wait(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
}

fn ticked(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |shell, _| {
        Vec::from_iter(shell.ticked_namespaces().expect("a menu").clone())
    })
}

/// The scope, and what is said over and in place of the rows.
fn said(shell: &Entity<Shell>, cx: &VisualTestContext) -> (String, Option<String>, Option<String>) {
    shell.read_with(cx, |shell, _| {
        let session = shell.session();
        (
            session.target().unwrap().scope.title(),
            stale_banner(session, common::now),
            kybernetra_app::shell::list_message(session),
        )
    })
}

/// The namespaces of the watches opened since the first `before`.
fn watched(cluster: &MockCluster, before: usize) -> Vec<String> {
    let watches = cluster.watches().split_off(before).into_iter();
    watches.map(|(_, ns)| ns.unwrap_or("*".into())).collect()
}

#[gpui_kit::test]
async fn two_of_three_namespaces_by_keyboard(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open_three(cx).await;
    let idle = cluster.active_requests();
    keys(&mut cx, "n");
    assert_eq!(ticked(&shell, &cx), ["payments"], "the one in use");
    // A tick survives another query, and Space never gets into it.
    type_in(&mut cx, "def");
    let before = cluster.watches().len();
    keys(&mut cx, "space");
    assert_eq!(menu(&shell, &cx), offers(&["default"], 0));
    assert_eq!(ticked(&shell, &cx), ["default", "payments"]);
    assert_eq!(shown(&shell, &cx), ["payments"], "nothing chosen yet");
    assert_eq!(cluster.watches().len(), before);
    keys(&mut cx, "enter");
    assert_eq!(watched(&cluster, before), ["default", "payments"]);
    assert_eq!(shown(&shell, &cx), ["default", "payments"]);
    assert_eq!(said(&shell, &cx), ("2 namespaces".into(), None, None));
    assert_eq!(cluster.active_requests(), idle + 1, "the old watch closed");

    // Each `shared` is the one of its own namespace.
    keys(&mut cx, "down enter");
    assert_eq!(opened(&shell, &cx).as_deref(), Some("default/shared"));
    keys(&mut cx, "escape down enter");
    assert_eq!(opened(&shell, &cx).as_deref(), Some("payments/shared"));

    // Opening the menu and pressing Enter keeps both, a moved highlight does not.
    let before = cluster.watches().len();
    keys(&mut cx, "n enter");
    assert_eq!(said(&shell, &cx).0, "2 namespaces");
    assert_eq!(watched(&cluster, before), ["*"], "only the menu's own");
    keys(&mut cx, "n down enter");
    assert_eq!(shown(&shell, &cx), ["orders"]);
    assert_eq!(cluster.active_requests(), idle, "both watches closed");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn two_of_three_namespaces_by_mouse(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open_three(cx).await;
    click(&mut cx, "namespace-button");
    assert!(cx.debug_bounds("namespace-show").is_none());
    click(&mut cx, "namespace-tick-2");
    click(&mut cx, "namespace-tick-3");
    assert_eq!(ticked(&shell, &cx), ["orders"]);
    click(&mut cx, "namespace-tick-1");
    assert_eq!(shown(&shell, &cx), ["payments"], "nothing chosen yet");
    click(&mut cx, "namespace-show");
    assert_eq!(menu(&shell, &cx), None);
    assert_eq!(shown(&shell, &cx), ["default", "orders"]);
    assert!(cx.debug_bounds("row-default/shared").is_some());
    // A click on a name is that one alone, whatever is ticked.
    click(&mut cx, "namespace-button");
    click(&mut cx, "namespace-tick-3");
    click(&mut cx, "namespace-2");
    assert_eq!(shown(&shell, &cx), ["orders"]);
    click(&mut cx, "namespace-button");
    click(&mut cx, "namespace-tick-3");
    click(&mut cx, "namespace-0");
    assert_eq!(said(&shell, &cx).0, "All namespaces");
}

#[gpui_kit::test]
async fn ticks_and_then_escape_read_nothing(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open_three(cx).await;
    keys(&mut cx, "n");
    let (before, open) = (cluster.watches().len(), cluster.active_requests());
    keys(&mut cx, "up space up space escape");
    assert_eq!(cluster.watches().len(), before);
    assert_eq!(
        cluster.active_requests(),
        open - 1,
        "only the menu's closed"
    );
    assert_eq!(said(&shell, &cx).0, "payments");
    keys(&mut cx, "n");
    assert_eq!(ticked(&shell, &cx), ["payments"], "the ticks are forgotten");
    // Without any tick, Enter means the highlighted one.
    keys(&mut cx, "space");
    assert!(ticked(&shell, &cx).is_empty());
    keys(&mut cx, "up enter");
    assert_eq!(shown(&shell, &cx), ["orders"]);
}

#[gpui_kit::test]
async fn several_stay_with_other_kinds_and_a_reconnect(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open_three(cx).await;
    let idle = cluster.active_requests();
    keys(&mut cx, "n up space enter");
    for (kind, watches) in [("no", &["*"][..]), ("po", &["orders", "payments"])] {
        let before = cluster.watches().len();
        keys(&mut cx, ":");
        type_in(&mut cx, kind);
        keys(&mut cx, "enter");
        assert_eq!(watched(&cluster, before), watches, "{kind}");
        assert_eq!(cluster.active_requests(), idle + watches.len() - 1);
    }
    let before = cluster.watches().len();
    cluster.move_namespace("elsewhere");
    cx.simulate_keystrokes("cmd-r");
    cx.run_until_parked();
    assert_eq!(watched(&cluster, before), ["orders", "payments"]);

    cx.simulate_keystrokes("cmd-k");
    keys(&mut cx, "down enter");
    assert_eq!(said(&shell, &cx).0, "payments", "another context's own");
}

#[gpui_kit::test]
async fn a_refused_namespace_is_named_and_the_others_are_shown(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open_three(cx).await;
    cluster.forbid_in("apps", "deployments", "orders");
    keys(&mut cx, "n up space enter");
    assert_eq!(shown(&shell, &cx), ["payments"]);
    let refused = "orders: Access denied. Press r in the table to retry.";
    let expected = |message: Option<&str>| {
        let message = message.map(str::to_owned);
        ("2 namespaces".to_string(), Some(refused.into()), message)
    };
    assert_eq!(said(&shell, &cx), expected(None));
    let state = shell.read_with(&cx, |shell, _| {
        kybernetra_app::chrome::list_state(shell.session()).0
    });
    assert_eq!(state, "Incomplete");
    // Empty is said only of what was read.
    cluster.set_rows("apps", "deployments", vec![]);
    wait(&mut cx);
    let none = "No resources in the other namespaces";
    assert_eq!(said(&shell, &cx), expected(Some(none)));

    cluster.forbid_in("apps", "deployments", "payments");
    cx.simulate_keystrokes("cmd-r");
    cx.run_until_parked();
    let all = "Access denied: cannot read this kind in orders, payments";
    let expected = ("2 namespaces".into(), None, Some(all.into()));
    assert_eq!(said(&shell, &cx), expected);
}

#[gpui_kit::test]
async fn a_namespace_that_drops_keeps_its_rows_and_its_open_object(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    keys(&mut cx, "n up space enter down enter");
    assert_eq!(opened(&shell, &cx).as_deref(), Some("default/checkout"));
    cluster.disconnect_in("apps", "deployments", "default", "reset");
    wait(&mut cx);
    assert_eq!(shown(&shell, &cx), ["default", "payments"]);
    let down = "default: Disconnected (reset), last data 14:05, reconnecting\u{2026}";
    let expected = ("2 namespaces".into(), Some(down.into()), None);
    assert_eq!(said(&shell, &cx), expected);
    let gone = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            let detail = shell.session().detail().expect("a panel");
            matches!(detail, kybernetra::session::DetailState::Gone(_))
        })
    };
    assert!(!gone(&cx));
    // Back again, and by now it really is gone.
    cluster.set_rows("apps", "deployments", vec![shared("payments")]);
    wait(&mut cx);
    assert_eq!(shown(&shell, &cx), ["payments"]);
    assert_eq!(said(&shell, &cx), ("2 namespaces".into(), None, None));
    assert!(gone(&cx));
}

/// Many watches change at once: the table is drawn once for all, not once for each.
#[gpui_kit::test]
async fn changes_of_several_wait_for_each_other(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open_three(cx).await;
    keys(&mut cx, "n up space enter");
    cluster.set_rows("apps", "deployments", vec![shared("orders")]);
    cx.run_until_parked();
    assert_eq!(shown(&shell, &cx), ["orders", "payments"], "too soon");
    wait(&mut cx);
    assert_eq!(shown(&shell, &cx), ["orders"]);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn no_more_than_ten_can_be_ticked(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let rows = (0..12).map(|ix| Row {
        name: format!("team-{ix:02}"),
        uid: format!("uid-{ix}"),
        ..Default::default()
    });
    cluster.set_rows("", "namespaces", rows.collect());
    keys(&mut cx, "n");
    type_in(&mut cx, "team");
    for ix in 0..12 {
        assert_eq!(cx.debug_bounds("namespace-menu-full").is_some(), ix >= 9);
        keys(&mut cx, "space down");
    }
    // Nine, with `payments`: in use, though the cluster no longer lists it.
    let picked = ticked(&shell, &cx);
    assert_eq!((picked.len(), picked[9].as_str()), (10, "team-08"));
    keys(&mut cx, "enter");
    assert_eq!(said(&shell, &cx).0, "10 namespaces");
}

#[gpui_kit::test]
async fn typed_names_can_be_ticked_without_a_list(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cluster.forbid("", "namespaces");
    keys(&mut cx, "n");
    type_in(&mut cx, "team-a");
    keys(&mut cx, "space");
    assert_eq!(menu(&shell, &cx), offers(&["team-a"], 0));
    for _ in 0..6 {
        keys(&mut cx, "backspace");
    }
    assert_eq!(menu(&shell, &cx), offers(&["*", "payments", "team-a"], 0));
    let before = cluster.watches().len();
    keys(&mut cx, "enter");
    assert_eq!(watched(&cluster, before), ["payments", "team-a"]);
}

/// `pay` is a namespace of its own, not the beginning of the one in use.
#[gpui_kit::test]
async fn space_ticks_the_name_that_was_typed(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cluster.forbid("", "namespaces");
    keys(&mut cx, "n");
    type_in(&mut cx, "pay");
    keys(&mut cx, "space");
    assert_eq!(ticked(&shell, &cx), ["pay", "payments"]);
    let before = cluster.watches().len();
    keys(&mut cx, "enter");
    assert_eq!(watched(&cluster, before), ["pay", "payments"]);
}

/// The Deployments of `namespaces`, still loading.
fn loading(namespaces: &[&str]) -> (Session, Ticket) {
    let mut session = Session::default();
    let ticket = session.choose_context("a", namespaces[0]);
    let kind = kybernetra::catalog::Resource {
        group: "apps".into(),
        version: "v1".into(),
        kind: "Deployment".into(),
        singular: "deployment".into(),
        plural: "deployments".into(),
        short_names: vec![],
        namespaced: true,
    };
    let list = session.apply_discovery(ticket, Ok(vec![kind].into()), Skipped::default());
    if namespaces.len() == 1 {
        return (session, list.unwrap());
    }
    let names = namespaces.iter().map(|name| name.to_string()).collect();
    let scope = Scope::of(names).unwrap();
    let list = session.choose_scope(session.origin().unwrap(), scope);
    (session, list.unwrap())
}

fn banner(session: &Session) -> Option<String> {
    stale_banner(session, common::now)
}

#[test]
fn a_time_has_its_date_only_on_another_day() {
    let now = common::now();
    let at =
        |now: &ZonedDateTime, minutes: i64| clock(now.timestamp().as_second() + minutes * 60, now);
    let is = |text: &str| Some(text.to_string());
    assert_eq!(at(&now, -25), is("14:05"));
    assert_eq!(at(&now, -(14 * 60 + 40)), is("2026-12-30 23:50"));
    // The clock of the machine was set back.
    assert_eq!(at(&now, 18 * 60 + 30), is("2027-01-01 09:00"));
    let midnight = now.start_of_day().unwrap();
    let early = Timestamp::from_second(midnight.timestamp().as_second() + 600).unwrap();
    let early = early.to_zoned_datetime(now.time_zone().clone());
    assert_eq!(at(&early, -5), is("00:05"));
    assert_eq!(at(&early, -20), is("2026-12-30 23:50"));
    assert_eq!(clock(i64::MAX, &now), None);
}

#[test]
fn each_warning_says_when_data_last_arrived() {
    let down = || WatchUpdate::Failed(Failure::Disconnected("reset".into()));
    let denied = || WatchUpdate::WatchDenied("no".into());
    let received = || Received::from([(String::new(), common::RECEIVED)]);
    for (names, kept, ended) in [
        (
            vec![shared("orders")],
            "Showing last known rows; reconnecting\u{2026}",
            "Showing last known rows.",
        ),
        (
            vec![],
            "Reconnecting\u{2026}",
            "It was empty when last read.",
        ),
    ] {
        let ready = || {
            let (mut session, list) = loading(&["orders"]);
            session.apply_list(list, WatchUpdate::Snapshot(names.clone()));
            session.note_received(list, received());
            (session, list)
        };
        let again = " Press r in the table to retry.";
        let refresh = |session: &mut Session| {
            let origin = session.origin().unwrap();
            session.refresh_list(origin).unwrap()
        };

        let (mut session, list) = ready();
        assert_eq!(banner(&session), None, "live");
        session.apply_list(list, down());
        let said = format!("Disconnected: reset. Last data received 14:05. {kept}");
        assert_eq!(banner(&session), Some(said));

        let (mut session, list) = ready();
        session.apply_list(list, denied());
        let said = "Live updates are off (access denied: no). Last data received 14:05.";
        assert_eq!(banner(&session), Some(format!("{said}{again}")));
        let ticket = refresh(&mut session);
        assert_eq!(banner(&session), Some(said.into()));

        assert!(session.end_list(ticket));
        let said = format!("The list stopped answering. Last data received 14:05. {ended}");
        assert_eq!(banner(&session), Some(format!("{said}{again}")));
        refresh(&mut session);
        assert_eq!(banner(&session), Some(said));
    }
}

#[test]
fn a_live_table_says_no_time() {
    let (mut session, list) = loading(&["orders"]);
    session.apply_list(list, WatchUpdate::Snapshot(vec![shared("orders")]));
    session.note_received(list, Received::from([(String::new(), common::RECEIVED)]));
    // Drawn at every frame, so it does not even ask for the time.
    let unasked = || -> ZonedDateTime { panic!("asked for the time") };
    assert_eq!(stale_banner(&session, unasked), None);
    session.refresh_list(session.origin().unwrap()).unwrap();
    assert_eq!(stale_banner(&session, unasked), None);
}

#[test]
fn no_time_is_claimed_without_data() {
    let (mut session, list) = loading(&["orders"]);
    let down = Failure::Disconnected("reset".into());
    session.apply_list(list, WatchUpdate::Failed(down));
    let said = "Disconnected: reset. Reconnecting\u{2026}";
    assert_eq!(banner(&session).as_deref(), Some(said));
}

#[test]
fn namespaces_are_named_together_only_with_the_same_time() {
    let down = || Why::Failed(Failure::Disconnected("reset".into()));
    let (mut session, list) = loading(&["a", "b", "c"]);
    let mut told = |whys: [Why; 3]| {
        let troubles = ["a", "b", "c"].into_iter().zip(whys);
        let troubles = troubles.map(|(namespace, why)| Trouble {
            namespace: namespace.into(),
            why,
            known: true,
        });
        let update = WatchUpdate::Partial {
            rows: vec![],
            troubles: troubles.collect(),
        };
        session.apply_list(list, update);
        let times = [("a", 10), ("b", 50), ("c", -25 * 60)];
        let times = times.map(|(ns, after)| (ns.to_string(), common::RECEIVED + after));
        session.note_received(list, Received::from(times));
        banner(&session).unwrap()
    };
    assert_eq!(
        told([down(), down(), down()]),
        "a, b: Disconnected (reset), last data 14:05, reconnecting\u{2026}; \
         c: Disconnected (reset), last data 13:40, reconnecting\u{2026}"
    );
    assert_eq!(
        told([Why::NotWatched, Why::Ended, Why::Ended]),
        "a: Live updates are off (access denied), last data 14:05; \
         b: Stopped answering, last data 14:05; \
         c: Stopped answering, last data 13:40. Press r in the table to retry."
    );
}

/// Each of ten says when, and why, on its own.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn rows_stay_in_view_under_a_long_banner(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cx.simulate_resize(size(px(640.), px(480.)));
    let teams: Vec<String> = (0..10).map(|ix| format!("team-{ix:02}")).collect();
    // In 2020, so that the date is shown whenever this runs.
    cluster.set_clock(1_577_862_300);
    cluster.set_rows(
        "apps",
        "deployments",
        teams.iter().map(|t| shared(t)).collect(),
    );
    let scope = Scope::of(teams.iter().cloned().collect()).unwrap();
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_scope(scope, window, cx)
    });
    wait(&mut cx);
    for team in &teams {
        let reason = format!("reset by {team}");
        cluster.disconnect_in("apps", "deployments", team, &reason);
    }
    wait(&mut cx);
    let said = said(&shell, &cx).1.unwrap();
    assert_eq!(said.matches("last data 2020-01-01 ").count(), 10, "{said}");
    let table = cx.debug_bounds("resource-table").unwrap();
    let banner = cx.debug_bounds("stale-banner").unwrap();
    let row = cx.debug_bounds("row-team-00/shared").unwrap();
    assert!(table.bottom() <= px(480.));
    assert!(table.top() <= banner.top() && banner.right() <= table.right());
    assert!(
        banner.bottom() <= row.top() && row.bottom() <= table.bottom(),
        "{banner:?} {row:?} {table:?}"
    );

    // What does not fit is reached with the wheel, and the rows stay where they are.
    let text = cx.debug_bounds("stale-banner-text").unwrap();
    assert!(text.bottom() > banner.bottom(), "{text:?} {banner:?}");
    let mut wheel = |by: f32| {
        cx.simulate_event(ScrollEvent {
            position: banner.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(by))),
            ..Default::default()
        });
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("stale-banner"), Some(banner));
        assert_eq!(cx.debug_bounds("row-team-00/shared"), Some(row));
        cx.debug_bounds("stale-banner-text").unwrap()
    };
    let end = wheel(-2_000.);
    assert!(end.top() < banner.top(), "{end:?} {banner:?}");
    assert!(end.bottom() <= banner.bottom(), "{end:?} {banner:?}");
    assert_eq!(wheel(2_000.), text, "and back");
}

#[test]
fn each_namespace_that_gave_up_is_said_with_its_own_reason() {
    let (mut session, list) = loading(&["orders", "payments"]);
    let trouble = |namespace: &str, failure| Trouble {
        namespace: namespace.into(),
        why: Why::Failed(failure),
        known: false,
    };
    let troubles = vec![
        trouble("orders", Failure::Forbidden("no".into())),
        trouble("payments", Failure::Unauthorized("token rejected".into())),
    ];
    let update = WatchUpdate::Partial {
        rows: vec![],
        troubles,
    };
    assert!(session.apply_list(list, update));
    assert_eq!(
        stale_banner(&session, common::now).as_deref(),
        Some(
            "orders: Access denied; payments: Authentication failed: token rejected. \
             Reconnect (\u{2318}R) to retry."
        )
    );
    // Nothing was read, so nothing is said to be empty.
    assert_eq!(kybernetra_app::shell::list_message(&session), None);

    // Only what was read before is said to have rows.
    let down = |namespace: &str, known| Trouble {
        known,
        ..trouble(namespace, Failure::Disconnected("reset".into()))
    };
    let update = WatchUpdate::Partial {
        rows: vec![],
        troubles: vec![down("orders", true), down("payments", false)],
    };
    assert!(session.apply_list(list, update));
    assert_eq!(
        stale_banner(&session, common::now).as_deref(),
        Some(
            "orders: Disconnected (reset), last known rows, reconnecting\u{2026}; \
             payments: Disconnected (reset), reconnecting\u{2026}"
        )
    );
}

/// `a` and `all` can be namespaces too, and what is ticked is not lost to them.
#[gpui_kit::test]
async fn a_typed_beginning_of_all_namespaces_is_ticked_as_a_name(cx: &mut TestAppContext) {
    for name in ["a", "all"] {
        let (shell, mut cx, cluster) = open(cx).await;
        cluster.forbid("", "namespaces");
        keys(&mut cx, "n");
        type_in(&mut cx, name);
        keys(&mut cx, "space");
        assert_eq!(ticked(&shell, &cx), [name, "payments"]);
        let before = cluster.watches().len();
        keys(&mut cx, "enter");
        assert_eq!(watched(&cluster, before), [name, "payments"]);
    }
}

#[gpui_kit::test]
async fn space_on_all_namespaces_keeps_the_ticks(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open_three(cx).await;
    keys(&mut cx, "n up space");
    type_in(&mut cx, "a");
    assert_eq!(menu(&shell, &cx).unwrap().0[0], "*");
    keys(&mut cx, "space");
    assert_eq!(ticked(&shell, &cx), ["orders", "payments"]);
    keys(&mut cx, "enter");
    assert_eq!(shown(&shell, &cx), ["orders", "payments"]);
}

/// Of three namespaces, two are chosen: the filter reads only what is in them.
#[gpui_kit::test]
async fn events_of_two_of_three_namespaces_are_filtered_by_type(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open_three(cx).await;
    let rows = |extra: &[&str]| -> Vec<Row> {
        ["default", "orders", "payments"]
            .into_iter()
            .flat_map(|ns| {
                let mut rows = vec![
                    common::event(&format!("{ns}-warning.1"), ns, Some("Warning")),
                    common::event(&format!("{ns}-normal.1"), ns, Some("Normal")),
                ];
                if extra.contains(&ns) {
                    rows.push(common::event(
                        &format!("{ns}-warning.2"),
                        ns,
                        Some("Warning"),
                    ));
                }
                rows
            })
            .collect()
    };
    cluster.set_rows("", "events", rows(&[]));
    keys(&mut cx, ": e v enter");
    assert_eq!(
        events_shown(&shell, &cx),
        ["payments-warning.1", "payments-normal.1"]
    );

    keys(&mut cx, "n");
    type_in(&mut cx, "def");
    let before = cluster.watches().len();
    keys(&mut cx, "space enter");
    wait(&mut cx);
    assert_eq!(watched(&cluster, before), ["default", "payments"]);
    assert_eq!(
        events_shown(&shell, &cx),
        [
            "default-warning.1",
            "default-normal.1",
            "payments-warning.1",
            "payments-normal.1"
        ]
    );

    keys(&mut cx, "f down down enter");
    assert_eq!(
        events_shown(&shell, &cx),
        ["default-warning.1", "payments-warning.1"]
    );

    cluster.set_rows("", "events", rows(&["default", "orders"]));
    wait(&mut cx);
    assert_eq!(
        events_shown(&shell, &cx),
        [
            "default-warning.1",
            "default-warning.2",
            "payments-warning.1"
        ]
    );
}
