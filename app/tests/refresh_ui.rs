//! Reading the list on screen again, with `r` or its button.

mod common;

use gpui_kit::{
    Entity, KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext, px, size,
};
use kybernetra::columns::{Column, Extra};
use kybernetra::exec::ExecInput;
use kybernetra::health::{Health, Level};
use kybernetra::pod::PodState;
use kybernetra::session::{DetailState, ListState, Row};
use kybernetra::topology::{Facts, Kind, PodFacts};
use kybernetra_app::shell::{Shell, list_message, stale_banner};
use kybernetra_app::topology::panel;
use kybernetra_cluster::mock::MockCluster;

fn up(cx: &mut VisualTestContext, key: &str) {
    let keystroke = Keystroke::parse(key.to_string().leak()).unwrap();
    cx.simulate_event(KeyUpEvent { keystroke });
    cx.run_until_parked();
}

/// Down and not up again, as often as it is named.
fn hold(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split_whitespace() {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
    }
}

fn keys(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split_whitespace() {
        hold(cx, key);
        up(cx, key);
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

/// Several watches are shown together at most every 100 ms.
fn wait(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
}

fn row(namespace: &str, name: &str) -> Row {
    Row {
        name: name.into(),
        namespace: Some(namespace.into()),
        uid: format!("uid-{namespace}-{name}"),
        ..Default::default()
    }
}

fn set(cluster: &MockCluster, cx: &mut VisualTestContext, rows: Vec<Row>) {
    cluster.set_rows("apps", "deployments", rows);
    cx.run_until_parked();
}

/// On the Deployments of `payments`, with the keys in the table.
async fn open(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    common::open_staging(cx).await
}

const NAMES: [&str; 3] = ["default", "orders", "payments"];

/// One Deployment, `shared`, in each of three namespaces.
async fn open_three(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, mut cx, cluster) = open(cx).await;
    let namespace = |name: &str| Row {
        name: name.into(),
        uid: format!("uid-{name}"),
        ..Default::default()
    };
    cluster.set_rows("", "namespaces", NAMES.map(namespace).into());
    set(&cluster, &mut cx, NAMES.map(|ns| row(ns, "shared")).into());
    (shell, cx, cluster)
}

/// `namespace/name`, or the name of what has no namespace.
fn path(row: &Row) -> String {
    match &row.namespace {
        Some(namespace) => format!("{namespace}/{}", row.name),
        None => row.name.clone(),
    }
}

/// [`path`] of each row on screen.
fn shown(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |shell, _| {
        let rows = shell.visible_rows().into_iter();
        rows.map(path).collect()
    })
}

fn state(shell: &Entity<Shell>, cx: &VisualTestContext) -> (&'static str, Level) {
    shell.read_with(cx, |shell, _| {
        kybernetra_app::chrome::list_state(shell.session())
    })
}

const LIVE: (&str, Level) = ("Live", Level::Good);
const REFRESHING: (&str, Level) = ("Refreshing", Level::Neutral);

fn banner(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| stale_banner(shell.session(), common::now))
}

fn message(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| list_message(shell.session()))
}

fn highlighted(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| shell.highlighted_row().map(path))
}

/// `namespace/name` of the object in the panel.
fn opened(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| {
        let object = shell.session().detail()?.source();
        Some(format!("{}/{}", object.namespace, object.name))
    })
}

fn in_table(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| shell.read(cx).table_focus().is_focused(window))
}

/// The namespaces of the watches opened since the first `before`.
fn watched(cluster: &MockCluster, before: usize) -> Vec<String> {
    let watches = cluster.watches().split_off(before).into_iter();
    watches.map(|(_, ns)| ns.unwrap_or("*".into())).collect()
}

fn silence(cluster: &MockCluster) {
    cluster.silence_next_watch("apps", "deployments");
}

#[gpui_kit::test]
async fn r_reads_the_table_again_and_nothing_else(cx: &mut TestAppContext) {
    let (_, mut cx, cluster) = open(cx).await;
    let _gate = cluster.hold();
    let (before, connects) = (cluster.watches().len(), cluster.connects());
    keys(&mut cx, "r");
    let read = [("deployments".into(), Some("payments".into()))];
    assert_eq!(cluster.watches()[before..], read);
    assert_eq!(cluster.connects(), connects);
    assert_eq!(cluster.active_requests(), 1);
}

#[gpui_kit::test]
async fn rows_stay_while_it_waits(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let rows = shown(&shell, &cx);
    assert!(!rows.is_empty());
    silence(&cluster);
    keys(&mut cx, "r");
    assert_eq!(shown(&shell, &cx), rows);
    assert_eq!(state(&shell, &cx), REFRESHING);
    set(&cluster, &mut cx, vec![row("payments", "new")]);
    assert_eq!(shown(&shell, &cx), ["payments/new"]);
    assert_eq!(state(&shell, &cx), LIVE);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_held_key_and_more_clicks_read_once(cx: &mut TestAppContext) {
    let (_, mut cx, cluster) = open(cx).await;
    let before = cluster.watches().len();
    silence(&cluster);
    hold(&mut cx, "r r r");
    up(&mut cx, "r");
    keys(&mut cx, "r");
    click(&mut cx, "table-refresh");
    click(&mut cx, "table-refresh");
    assert_eq!(cluster.watches().len(), before + 1);
    set(&cluster, &mut cx, vec![row("payments", "new")]);
    // Down again, and held past its answer.
    hold(&mut cx, "r");
    set(&cluster, &mut cx, vec![row("payments", "newer")]);
    hold(&mut cx, "r r");
    assert_eq!(cluster.watches().len(), before + 2);
}

#[gpui_kit::test]
async fn what_was_asked_of_the_table_stays(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cx.simulate_resize(size(px(1_200.), px(500.)));
    let rows: Vec<_> = (0..100)
        .map(|ix| Row {
            health: Some(Health {
                ready: 1,
                desired: 1,
                status: ["Available", "Progressing"][ix % 2].into(),
                level: Level::Neutral,
            }),
            ..row("payments", &format!("web-{ix:02}"))
        })
        .collect();
    set(&cluster, &mut cx, rows.clone());
    keys(&mut cx, "/");
    type_in(&mut cx, "web");
    keys(&mut cx, "enter f down enter s down enter");
    for _ in 0..30 {
        keys(&mut cx, "down");
    }
    let asked = |cx: &VisualTestContext| {
        let (query, sort, offset) = shell.read_with(cx, |shell, cx| {
            let query = shell.search_input().read(cx).value().to_string();
            (query, shell.sorted_by(), shell.table_scroll().offset())
        });
        (
            query,
            sort,
            offset,
            highlighted(&shell, cx),
            shown(&shell, cx),
        )
    };
    let before = asked(&cx);
    assert!(before.1.is_some() && before.2.y < px(0.) && before.3.is_some());
    assert_eq!(before.4.len(), 50);
    silence(&cluster);
    keys(&mut cx, "r");
    assert_eq!(state(&shell, &cx), REFRESHING);
    assert_eq!(asked(&cx), before);
    set(&cluster, &mut cx, rows);
    assert_eq!(asked(&cx), before);
}

#[gpui_kit::test]
async fn the_panel_stays_and_a_replaced_object_is_not_followed(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    keys(&mut cx, "down enter down enter");
    let followed = opened(&shell, &cx).expect("a ReplicaSet");
    keys(&mut cx, "tab");
    let before = cluster.watches().len();
    keys(&mut cx, "r");
    assert_eq!(cluster.watches()[before].0, "replicasets");
    assert_eq!(opened(&shell, &cx).as_ref(), Some(&followed));
    let (_, name) = followed.split_once('/').unwrap();
    let replaced = Row {
        uid: "another".into(),
        ..row("payments", name)
    };
    cluster.silence_next_watch("apps", "replicasets");
    keys(&mut cx, "r");
    cluster.set_rows("apps", "replicasets", vec![replaced]);
    cx.run_until_parked();
    let was_replaced = shell.read_with(&cx, |shell, _| {
        matches!(shell.session().detail(), Some(DetailState::Replaced(_)))
    });
    assert!(was_replaced);
    assert_eq!(highlighted(&shell, &cx), None);
    // The way back is kept.
    keys(&mut cx, "tab escape");
    assert_eq!(opened(&shell, &cx).as_deref(), Some("payments/checkout"));
}

#[gpui_kit::test]
async fn it_reads_at_once_while_reconnecting(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let rows = shown(&shell, &cx);
    cluster.disconnect("apps", "deployments", "reset");
    cx.run_until_parked();
    let before = cluster.watches().len();
    cluster.disconnect_next_watch("apps", "deployments", "reset");
    keys(&mut cx, "r");
    assert_eq!(cluster.watches().len(), before + 1);
    assert_eq!(shown(&shell, &cx), rows);
    assert_eq!(state(&shell, &cx).0, "Reconnecting");
}

/// Ticks all three of [`open_three`] and waits for them.
fn choose_three(cx: &mut VisualTestContext) {
    keys(cx, "n up space up space enter");
    wait(cx);
}

#[gpui_kit::test]
async fn a_refused_namespace_goes_while_another_is_silent(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open_three(cx).await;
    choose_three(&mut cx);
    keys(&mut cx, "down");
    assert_eq!(highlighted(&shell, &cx).as_deref(), Some("default/shared"));
    cluster.forbid_in("apps", "deployments", "default");
    cluster.silence_next_watch_in("apps", "deployments", "orders");
    keys(&mut cx, "r");
    assert_eq!(shown(&shell, &cx), ["orders/shared", "payments/shared"]);
    assert_eq!(state(&shell, &cx), REFRESHING);
    let said = "default: Access denied";
    assert_eq!(banner(&shell, &cx).as_deref(), Some(said));
    assert_eq!(highlighted(&shell, &cx), None);
    keys(&mut cx, "enter y");
    assert_eq!(opened(&shell, &cx), None);
    assert!(shell.read_with(&cx, |shell, cx| shell.yaml_summary(cx).is_none()));
    // Once every one has answered, `r` works again and is offered.
    set(&cluster, &mut cx, vec![row("orders", "shared")]);
    wait(&mut cx);
    let said = "default: Access denied. Press r in the table to retry.";
    assert_eq!(banner(&shell, &cx).as_deref(), Some(said));
}

#[gpui_kit::test]
async fn a_copy_menu_of_a_refused_row_closes(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open_three(cx).await;
    choose_three(&mut cx);
    keys(&mut cx, "down");
    cluster.silence_next_watch_in("apps", "deployments", "orders");
    keys(&mut cx, "r c");
    let menu =
        |cx: &VisualTestContext| shell.read_with(cx, |shell, _| shell.table_menu().is_some());
    assert!(menu(&cx), "of a row that is still there");
    cluster.refuse_in("apps", "deployments", "default");
    cx.run_until_parked();
    assert!(!menu(&cx));
    assert!(in_table(&shell, &mut cx));
}

/// Neither the key bar nor what is said over the rows offers `r` while it does
/// nothing.
#[gpui_kit::test]
async fn r_is_offered_only_while_it_works(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let offered = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let keys = shell.read(cx).key_bar(window, cx);
            keys.contains(&("r", "Refresh"))
        })
    };
    assert!(offered(&mut cx));
    cluster.deny_watch("apps", "deployments");
    cx.run_until_parked();
    silence(&cluster);
    keys(&mut cx, "r");
    assert!(!offered(&mut cx), "refreshing");
    let said = "Live updates are off (access denied: cannot watch deployments). \
                Last data received 14:05.";
    assert_eq!(banner(&shell, &cx).as_deref(), Some(said));
    cluster.end_watches("apps", "deployments");
    cx.run_until_parked();
    assert!(offered(&mut cx), "ended");
    silence(&cluster);
    keys(&mut cx, "r");
    let said = "The list stopped answering. Last data received 14:05. Showing last known rows.";
    assert_eq!(banner(&shell, &cx).as_deref(), Some(said));

    cluster.silence_next_watch("", "pods");
    keys(&mut cx, ": p o enter");
    assert!(!offered(&mut cx), "loading");
}

#[gpui_kit::test]
async fn refused_rows_go_without_waiting_for_each_other(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open_three(cx).await;
    choose_three(&mut cx);
    assert_eq!(shown(&shell, &cx).len(), 3);
    cluster.silence_next_watch_in("apps", "deployments", "orders");
    keys(&mut cx, "r");
    cluster.refuse_in("apps", "deployments", "default");
    cx.run_until_parked();
    assert_eq!(shown(&shell, &cx), ["orders/shared", "payments/shared"]);
    cluster.refuse_in("apps", "deployments", "payments");
    cx.run_until_parked();
    assert_eq!(shown(&shell, &cx), ["orders/shared"]);
    assert_eq!(state(&shell, &cx), REFRESHING);
}

#[gpui_kit::test]
async fn one_watch_never_waits(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let node = |name: &str| Row {
        name: name.into(),
        uid: format!("uid-{name}"),
        ..Default::default()
    };
    for (choose, plural, first, second) in [
        (
            "",
            "deployments",
            row("payments", "a"),
            row("payments", "b"),
        ),
        (
            "n up up enter",
            "deployments",
            row("default", "a"),
            row("default", "b"),
        ),
        (": n o enter", "nodes", node("a"), node("b")),
    ] {
        keys(&mut cx, choose);
        keys(&mut cx, "r");
        let group = if plural == "nodes" { "" } else { "apps" };
        for row in [first, second] {
            let name = path(&row);
            cluster.set_rows(group, plural, vec![row]);
            cx.run_until_parked();
            assert_eq!(shown(&shell, &cx), [name], "{plural} after {choose:?}");
        }
    }
}

#[gpui_kit::test]
async fn one_never_read_claims_no_old_rows(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let lose = |cluster: &MockCluster| {
        cluster.disconnect_next_watch_in("apps", "deployments", "default", "reset");
    };
    keys(&mut cx, "n up space");
    lose(&cluster);
    keys(&mut cx, "enter");
    let never = "default: Disconnected (reset), reconnecting\u{2026}";
    assert_eq!(banner(&shell, &cx).as_deref(), Some(never));
    lose(&cluster);
    keys(&mut cx, "r");
    assert_eq!(banner(&shell, &cx).as_deref(), Some(never));
    wait(&mut cx);
    let both = ["default", "payments"].map(|ns| row(ns, "shared"));
    set(&cluster, &mut cx, both.into());
    wait(&mut cx);
    assert_eq!(banner(&shell, &cx), None);
    cluster.disconnect_in("apps", "deployments", "default", "reset");
    wait(&mut cx);
    let read = "default: Disconnected (reset), last data 14:05, reconnecting\u{2026}";
    assert_eq!(banner(&shell, &cx).as_deref(), Some(read));
}

#[gpui_kit::test]
async fn one_that_ends_says_so_and_keeps_the_rows(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let rows = shown(&shell, &cx);
    silence(&cluster);
    keys(&mut cx, "r");
    cluster.end_watches("apps", "deployments");
    cx.run_until_parked();
    assert_eq!(shown(&shell, &cx), rows);
    assert_eq!(state(&shell, &cx), ("Not updating", Level::Warning));
    let said = "The list stopped answering. Last data received 14:05. \
                Showing last known rows. Press r in the table to retry.";
    assert_eq!(banner(&shell, &cx).as_deref(), Some(said));
    assert_eq!(message(&shell, &cx), None);
    keys(&mut cx, "r");
    assert_eq!(state(&shell, &cx), LIVE);
    assert_eq!(banner(&shell, &cx), None);

    // An empty one that ends is not claimed to have rows.
    set(&cluster, &mut cx, vec![]);
    silence(&cluster);
    keys(&mut cx, "r");
    cluster.end_watches("apps", "deployments");
    cx.run_until_parked();
    let said = "The list stopped answering. Last data received 14:05. It was empty when last read. \
                Press r in the table to retry.";
    assert_eq!(banner(&shell, &cx).as_deref(), Some(said));
    assert_eq!(message(&shell, &cx), None);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn while_loading_the_key_and_the_button_do_nothing(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cluster.silence_next_watch("", "pods");
    keys(&mut cx, ": p o enter");
    let before = cluster.watches().len();
    keys(&mut cx, "r");
    click(&mut cx, "table-refresh");
    assert_eq!(cluster.watches().len(), before);
    assert_eq!(message(&shell, &cx).as_deref(), Some("Loading\u{2026}"));
}

#[gpui_kit::test]
async fn cmd_r_during_a_refresh_wins(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    keys(&mut cx, "/");
    type_in(&mut cx, "check");
    keys(&mut cx, "enter s down enter");
    let asked = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, cx| {
            let query = shell.search_input().read(cx).value().to_string();
            (query, shell.sorted_by())
        })
    };
    let before = asked(&cx);
    silence(&cluster);
    keys(&mut cx, "r");
    let connects = cluster.connects();
    keys(&mut cx, "cmd-r");
    assert_eq!(cluster.connects(), connects + 1);
    assert_eq!(cluster.active_requests(), 1);
    assert_eq!(asked(&cx), before);
    assert_eq!(state(&shell, &cx), LIVE);
}

#[gpui_kit::test]
async fn another_context_and_back_shows_nothing_of_the_refresh(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    silence(&cluster);
    keys(&mut cx, "r cmd-k down enter");
    assert_eq!(cluster.active_requests(), 0);
    set(&cluster, &mut cx, vec![row("payments", "later")]);
    keys(&mut cx, "cmd-k up enter");
    assert_eq!(shown(&shell, &cx), ["payments/later"]);
    assert_eq!(state(&shell, &cx), LIVE);
    assert_eq!(cluster.active_requests(), 1);
}

#[gpui_kit::test]
async fn refreshing_again_and_again_leaves_one_watch(cx: &mut TestAppContext) {
    let (_, mut cx, cluster) = open(cx).await;
    let before = cluster.watches().len();
    keys(&mut cx, "r r r r r");
    assert_eq!(cluster.watches().len(), before + 5);
    assert_eq!(cluster.active_requests(), 1);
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

#[gpui_kit::test]
async fn terminals_are_left_alone(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cluster.record_exec_input();
    keys(&mut cx, ": p o enter down enter t enter cmd-1 tab");
    let tabs = |cx: &VisualTestContext| shell.read_with(cx, |shell, cx| shell.tabs(cx));
    let before = (cluster.exec_requests().len(), tabs(&cx));
    assert_eq!(before.0, 1);
    let watches = cluster.watches().len();
    keys(&mut cx, "r");
    assert_eq!(cluster.watches().len(), watches + 1);
    assert_eq!((cluster.exec_requests().len(), tabs(&cx)), before);
    keys(&mut cx, "cmd-2 x");
    assert!(typed(&cluster, 0).ends_with('x'));
}

#[gpui_kit::test]
async fn the_panel_is_not_gone_when_its_namespace_fails(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    keys(&mut cx, "n up space enter down enter tab");
    assert_eq!(opened(&shell, &cx).as_deref(), Some("default/checkout"));
    let gone = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            matches!(shell.session().detail(), Some(DetailState::Gone(_)))
        })
    };
    let before = cluster.watches().len();
    cluster.disconnect_next_watch_in("apps", "deployments", "default", "reset");
    keys(&mut cx, "r");
    assert_eq!(cluster.watches().len(), before + 2);
    assert!(!gone(&cx), "down");
    cluster.forbid_in("apps", "deployments", "default");
    keys(&mut cx, "r");
    assert!(!gone(&cx), "refused");
    assert_eq!(opened(&shell, &cx).as_deref(), Some("default/checkout"));
}

#[gpui_kit::test]
async fn an_unanswered_one_can_be_left(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    silence(&cluster);
    keys(&mut cx, "r : p o enter");
    let pods = shown(&shell, &cx);
    assert!(!pods.is_empty());
    assert_eq!(cluster.active_requests(), 1);
    set(&cluster, &mut cx, vec![row("payments", "late")]);
    assert_eq!(shown(&shell, &cx), pods);
}

#[gpui_kit::test]
async fn it_reads_one_several_all_and_cluster_scoped(cx: &mut TestAppContext) {
    let (_, mut cx, cluster) = open(cx).await;
    for (choose, expected) in [
        ("", &["payments"][..]),
        ("n up up enter", &["*"]),
        ("n down space down space enter", &["default", "payments"]),
        (": n o enter", &["*"]),
    ] {
        keys(&mut cx, choose);
        wait(&mut cx);
        let before = cluster.watches().len();
        keys(&mut cx, "r");
        assert_eq!(watched(&cluster, before), expected, "after {choose:?}");
    }
}

#[gpui_kit::test]
async fn several_keep_the_rows_of_the_one_that_is_down(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    keys(&mut cx, "n up space enter");
    wait(&mut cx);
    let rows = shown(&shell, &cx);
    cluster.disconnect_next_watch_in("apps", "deployments", "default", "reset");
    keys(&mut cx, "r");
    assert_eq!(shown(&shell, &cx), rows);
    let down = "default: Disconnected (reset), last data 14:05, reconnecting\u{2026}";
    assert_eq!(banner(&shell, &cx).as_deref(), Some(down));
    cluster.forbid_in("apps", "deployments", "default");
    keys(&mut cx, "r");
    assert!(
        shown(&shell, &cx)
            .iter()
            .all(|key| key.starts_with("payments/"))
    );
    assert!(!shown(&shell, &cx).is_empty());
}

#[gpui_kit::test]
async fn a_denied_watch_can_be_read_again(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cluster.deny_watch("apps", "deployments");
    cx.run_until_parked();
    let said = "Live updates are off (access denied: cannot watch deployments). \
                Last data received 14:05. Press r in the table to retry.";
    assert_eq!(banner(&shell, &cx).as_deref(), Some(said));
    keys(&mut cx, "r");
    assert_eq!(state(&shell, &cx), LIVE);
}

#[gpui_kit::test]
async fn r_is_text_or_another_key_elsewhere(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cluster.record_exec_input();
    let before = cluster.watches().len();
    keys(&mut cx, "/ r");
    let query = shell.read_with(&cx, |shell, cx| {
        shell.search_input().read(cx).value().to_string()
    });
    assert_eq!(query, "r");
    assert_eq!(cluster.watches().len(), before, "search");
    keys(&mut cx, "escape escape");
    assert!(in_table(&shell, &mut cx));

    keys(&mut cx, "down enter");
    let (before, reads) = (
        cluster.watches().len(),
        cluster.topology_reads(Kind::Deployment),
    );
    keys(&mut cx, "r");
    assert!(cluster.topology_reads(Kind::Deployment) > reads);
    assert_eq!(cluster.watches().len(), before, "details");

    keys(&mut cx, "cmd-w : p o enter down enter l enter");
    let (before, logs) = (cluster.watches().len(), cluster.log_requests().len());
    assert_eq!(logs, 1);
    keys(&mut cx, "r");
    assert_eq!(cluster.log_requests().len(), 2);
    assert_eq!(cluster.watches().len(), before, "logs");

    keys(&mut cx, "escape y");
    let (before, reads) = (cluster.watches().len(), cluster.manifest_reads());
    keys(&mut cx, "r");
    assert!(cluster.manifest_reads() > reads);
    assert_eq!(cluster.watches().len(), before, "YAML");

    keys(&mut cx, "escape t enter r");
    assert!(typed(&cluster, 0).ends_with('r'));
    assert_eq!(cluster.watches().len(), before, "terminal");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_button_is_there_without_a_row_and_fits(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let rows = vec![row("payments", "checkout")];
    set(&cluster, &mut cx, vec![]);
    assert!(cx.debug_bounds("table-refresh").is_some());
    set(&cluster, &mut cx, rows);
    keys(&mut cx, "down enter");
    cx.simulate_resize(size(px(640.), px(480.)));
    cx.run_until_parked();
    let button = cx.debug_bounds("table-refresh").expect("the button");
    let table = cx.debug_bounds("resource-table").expect("the table");
    assert!(
        button.left() >= table.left() && button.right() <= table.right(),
        "{button:?} in {table:?}"
    );
    let before = cluster.watches().len();
    click(&mut cx, "table-refresh");
    assert_eq!(cluster.watches().len(), before + 1);
    assert!(in_table(&shell, &mut cx));
}

/// The rows of the other namespaces are live all the same.
#[gpui_kit::test]
async fn a_pod_of_a_namespace_in_trouble_has_its_place_from_the_snapshot(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open_three(cx).await;
    let rows = ["orders", "payments"].map(|namespace| Row {
        extra: Extra {
            columns: ["Node", "IP"].map(|title| Column::new(title, false)).into(),
            cells: vec!["node-old".into(), "10.1.1.1".into()],
        },
        ..row(namespace, "web")
    });
    cluster.set_rows("", "pods", rows.to_vec());
    choose_three(&mut cx);
    keys(&mut cx, ": p o enter");
    wait(&mut cx);
    assert_eq!(shown(&shell, &cx), ["orders/web", "payments/web"]);
    let facts = shell.read_with(&cx, |shell, _| {
        let session = shell.session();
        let facts = session.rows().iter().map(|row| Facts {
            object: session.object_ref(row).unwrap(),
            labels: Default::default(),
            owners: vec![],
            pod: Some(PodFacts {
                state: Some(PodState {
                    node: "node-s".into(),
                    ip: "10.9.9.9".into(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            service_selector: None,
            endpoint: None,
            claim: None,
        });
        facts.collect()
    });
    cluster.set_facts(Kind::Pod, facts);
    cluster.disconnect_in("", "pods", "orders", "timed out");
    wait(&mut cx);
    shell.read_with(&cx, |shell, _| {
        assert!(matches!(shell.session().list(), ListState::Partial { .. }));
    });
    for (namespace, expected) in [
        ("orders", ["node-s", "10.9.9.9"]),
        ("payments", ["node-old", "10.1.1.1"]),
    ] {
        keys(&mut cx, "down enter");
        cx.update(|window, cx| {
            let table = shell.read(cx).table_focus().clone();
            table.focus(window, cx);
        });
        let panel = shell.read_with(&cx, |shell, _| panel(shell.session()).unwrap());
        assert_eq!(panel.identity[0], ("Namespace", namespace.to_string()));
        assert_eq!(panel.row.unwrap().extra.cells, expected);
    }
}
