mod common;

use std::collections::BTreeMap;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    Background, Entity, FocusHandle, KeyUpEvent, Keystroke, Modifiers, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, point, px,
};
use kybernetra::events::{Events, ObjectEvent};
use kybernetra::health::{Health, Level, PodSummary};
use kybernetra::navigation::Scope;
use kybernetra::pod::{Condition, ContainerState, Ended, Now, PodState, Quoted, Resources};
use kybernetra::session::{CatalogState, DetailState, Failure, ListState, Row};
use kybernetra::topology::{
    ContainerKind, Endpoint, EndpointTarget, Evidence, Facts, IssueKind, Kind, ObjectRef, Owner,
    PodFacts, PodHealth, Relation, Snapshot, TopologyError, Unread, resolve,
};
use kybernetra_app::shell::Shell;
use kybernetra_app::topology::{
    Item, Line, StateItem, body, container_setup, event_facts, event_level, event_title, links,
    panel, state_level, state_lines, state_title,
};
use kybernetra_cluster::mock::MockCluster;

const KINDS: [Kind; 5] = [
    Kind::Deployment,
    Kind::ReplicaSet,
    Kind::Pod,
    Kind::Service,
    Kind::ConfigMap,
];

/// Every object read topology has issued so far.
fn reads(cluster: &MockCluster) -> usize {
    KINDS.iter().map(|k| cluster.topology_reads(*k)).sum()
}

fn focus(shell: &Entity<Shell>, cx: &mut VisualTestContext, pick: impl Fn(&Shell) -> &FocusHandle) {
    cx.update(|window, cx| {
        let handle = pick(shell.read(cx)).clone();
        handle.focus(window, cx);
    });
}

fn focus_table(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    focus(shell, cx, |s| s.table_focus());
}

fn is_focused(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    pick: impl Fn(&Shell) -> &FocusHandle,
) -> bool {
    cx.update(|window, cx| pick(shell.read(cx)).is_focused(window))
}

fn table_focused(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    is_focused(shell, cx, |s| s.table_focus())
}

fn details_focused(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    is_focused(shell, cx, |s| s.details_focus())
}

fn detail_name(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |s, _| {
        s.session().detail().map(|d| d.source().name.clone())
    })
}

fn selected(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |s, _| s.navigation().unwrap().selected.plural.clone())
}

fn history(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |s, _| {
        s.session()
            .history()
            .iter()
            .map(|o| o.name.clone())
            .collect()
    })
}

fn row_highlight(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |s, _| s.highlighted_row().map(|r| r.name.clone()))
}

fn link_highlight(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |s, _| s.highlighted_link().map(|l| l.name.clone()))
}

fn picker_open(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |s, _| s.picker().is_some())
}

fn ready(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |s, _| {
        matches!(s.session().detail(), Some(DetailState::Ready { .. }))
    })
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not rendered"));
    cx.simulate_click(bounds.center(), Modifiers::none());
}

/// Staging, Deployments focused in the table, `checkout` opened and Details
/// focused, then its ReplicaSet followed by keyboard.
async fn at_replicaset(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout-7d9f"));
    assert_eq!(history(&shell, &cx), ["checkout"]);
    (shell, cx, cluster)
}

fn texts(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |s, _| {
        panel(s.session())
            .expect("a panel")
            .body
            .into_iter()
            .map(|item| match item {
                Item::Heading(t) | Item::Note(_, t) => t,
                Item::Link { label, .. } => format!("link {label}"),
                Item::Event(event) => event_title(&event),
                Item::State(_, state) => state_title(&state),
            })
            .collect()
    })
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn missing_uids_keep_rows_distinct_but_disable_navigation(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cluster.set_rows(
        "apps",
        "deployments",
        ["checkout", "ledger"]
            .into_iter()
            .map(|name| Row {
                name: name.into(),
                namespace: Some("payments".into()),
                uid: String::new(),
                ..Default::default()
            })
            .collect(),
    );
    cx.run_until_parked();
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("ledger"));
    let hinted = cx.update(|window, cx| {
        let keys = shell.read(cx).key_bar(window, cx);
        keys.iter().map(|(key, _)| *key).collect::<Vec<_>>()
    });
    assert!(
        !hinted.contains(&"\u{21b5}") && !hinted.contains(&"y"),
        "a row that cannot open offers no key for it: {hinted:?}"
    );
    let row = cx.debug_bounds("row-checkout").unwrap();
    cx.simulate_click(row.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx), None);
    assert_eq!(reads(&cluster), 0);
}

#[gpui_kit::test]
async fn table_enter_opens_only_one_row(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);

    cx.simulate_keystrokes("down");
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("checkout"));
    assert_eq!(
        detail_name(&shell, &cx),
        None,
        "highlight alone opens nothing"
    );
    assert_eq!(reads(&cluster), 0);

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout"));
    let opened = reads(&cluster);
    assert!(opened > 0, "opening reads the object and what it links to");
    assert_eq!(
        cluster.topology_reads(Kind::Deployment),
        1,
        "one row, one read"
    );
    assert!(details_focused(&shell, &mut cx), "keys now drive the links");

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout"));
    assert_eq!(selected(&shell, &cx), "deployments");
    assert_eq!(reads(&cluster), opened, "a second Enter reads nothing");
}

#[gpui_kit::test]
async fn details_arrows_leave_table_highlight_alone(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("ledger"));
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("ledger"));
    let opened = reads(&cluster);

    cx.simulate_keystrokes("down");
    assert_eq!(link_highlight(&shell, &cx).as_deref(), Some("ledger-5c4b"));
    cx.simulate_keystrokes("down up up");

    assert_eq!(link_highlight(&shell, &cx).as_deref(), Some("ledger-5c4b"));
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("ledger"));
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("ledger"));
    assert_eq!(selected(&shell, &cx), "deployments");
    assert_eq!(reads(&cluster), opened, "moving a highlight reads nothing");
}

#[gpui_kit::test]
async fn retrying_a_failed_list_keeps_the_panel_and_its_link_highlight(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    let link = link_highlight(&shell, &cx).expect("a link");

    cluster.revoke("apps", "deployments");
    cx.run_until_parked();
    assert!(shell.read_with(&cx, |s, _| matches!(
        s.session().list(),
        ListState::Failed(_)
    )));

    shell.update(&mut cx, |shell, cx| {
        let CatalogState::Ready(items) = shell.session().catalog() else {
            panic!("catalog not ready")
        };
        let deployments = items
            .iter()
            .find(|r| r.plural == "deployments")
            .expect("deployments kind")
            .clone();
        shell.select(deployments, cx);
    });
    cx.run_until_parked();

    assert_eq!(link_highlight(&shell, &cx), Some(link));
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout"));
}

#[gpui_kit::test]
async fn pod_links_are_reached_with_the_arrows(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = at_replicaset(cx).await;
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(
        detail_name(&shell, &cx).as_deref(),
        Some("checkout-7d9f-abcde")
    );
    assert_eq!(selected(&shell, &cx), "pods");

    cx.simulate_keystrokes("down");
    let first = link_highlight(&shell, &cx).expect("first link");
    cx.simulate_keystrokes("down");
    let second = link_highlight(&shell, &cx).expect("second link");
    assert_ne!(first, second);
    cx.simulate_keystrokes("down");
    let third = link_highlight(&shell, &cx).expect("third link");
    assert_ne!(second, third);
    cx.simulate_keystrokes("down");
    assert_eq!(
        link_highlight(&shell, &cx),
        Some(third),
        "stops at the last"
    );
    cx.simulate_keystrokes("up");
    assert_eq!(link_highlight(&shell, &cx), Some(second));
    cx.simulate_keystrokes("up");
    assert_eq!(link_highlight(&shell, &cx), Some(first));
}

#[gpui_kit::test]
async fn picker_escape_precedes_back(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_replicaset(cx).await;
    let before = reads(&cluster);

    cx.simulate_keystrokes(":");
    assert!(picker_open(&shell, &cx), "`:` works from Details");
    cx.simulate_keystrokes("escape");
    assert!(!picker_open(&shell, &cx));
    assert!(details_focused(&shell, &mut cx), "focus returns to Details");
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout-7d9f"));
    assert_eq!(history(&shell, &cx), ["checkout"]);
    assert_eq!(reads(&cluster), before);

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout"));
    assert_eq!(selected(&shell, &cx), "deployments");
    assert!(reads(&cluster) > before, "Back reads the object fresh");
}

#[gpui_kit::test]
async fn escape_in_the_table_preserves_history(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_replicaset(cx).await;
    let before = reads(&cluster);
    focus_table(&shell, &mut cx);

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout-7d9f"));
    assert_eq!(history(&shell, &cx), ["checkout"]);
    assert_eq!(selected(&shell, &cx), "replicasets");
    assert_eq!(reads(&cluster), before);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn mouse_and_keyboard_reach_the_same_destination(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = at_replicaset(cx).await;
    let keyboard = (
        detail_name(&shell, &cx),
        selected(&shell, &cx),
        history(&shell, &cx),
    );
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(
        detail_name(&shell, &cx),
        None,
        "Back from the first object closes"
    );
    assert!(table_focused(&shell, &mut cx), "and focuses the table");
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("checkout"));

    click(&mut cx, "row-checkout");
    cx.run_until_parked();
    click(&mut cx, "link-ReplicaSet checkout-7d9f");
    cx.run_until_parked();

    let mouse = (
        detail_name(&shell, &cx),
        selected(&shell, &cx),
        history(&shell, &cx),
    );
    assert_eq!(mouse, keyboard);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn back_and_refresh_buttons_follow_the_keyboard_routes(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_replicaset(cx).await;
    let before = reads(&cluster);

    click(&mut cx, "details-refresh");
    cx.run_until_parked();
    let per_read = reads(&cluster) - before;
    assert!(per_read > 0, "refresh reads again");
    assert_eq!(
        history(&shell, &cx),
        ["checkout"],
        "refresh adds no history"
    );
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout-7d9f"));

    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    assert_eq!(reads(&cluster), before + 2 * per_read, "R refreshes too");

    click(&mut cx, "details-back");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout"));
    assert_eq!(selected(&shell, &cx), "deployments");
    click(&mut cx, "details-back");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx), None);
}

#[gpui_kit::test]
async fn highlight_follows_the_uid_across_reordered_updates(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down");
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("checkout"));

    let mut rows: Vec<Row> = shell.read_with(&cx, |s, _| match s.session().list() {
        ListState::Ready(rows) => rows.clone(),
        other => panic!("{other:?}"),
    });
    rows.reverse();
    cluster.set_rows("apps", "deployments", rows);
    cx.run_until_parked();
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("checkout"));

    cx.simulate_keystrokes("up");
    assert_eq!(
        row_highlight(&shell, &cx).as_deref(),
        Some("ledger"),
        "up is relative to the new order"
    );

    let rows = vec![];
    cluster.set_rows("apps", "deployments", rows);
    cx.run_until_parked();
    assert_eq!(row_highlight(&shell, &cx), None, "a removed row loses it");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn unsupported_kinds_keep_ordinary_table_behavior(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes(":");
    cx.simulate_input("wd");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(selected(&shell, &cx), "widgets");
    assert!(table_focused(&shell, &mut cx));

    // Up/Down still highlight a row; only opening is limited to topology kinds.
    cx.simulate_keystrokes("down");
    assert!(
        row_highlight(&shell, &cx).is_some(),
        "Down highlights a row"
    );
    cx.simulate_keystrokes("enter");
    click(&mut cx, "row-widget-alpha");
    cx.run_until_parked();

    assert_eq!(detail_name(&shell, &cx), None);
    assert_eq!(reads(&cluster), 0);
}

#[gpui_kit::test]
async fn picker_cancel_restores_the_initiating_focus(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes(":");
    cx.simulate_keystrokes("escape");
    assert!(
        table_focused(&shell, &mut cx),
        "the table asked, the table gets it back"
    );

    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(details_focused(&shell, &mut cx));
    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    cx.simulate_keystrokes("escape");
    assert!(details_focused(&shell, &mut cx));
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout"));
}

#[gpui_kit::test]
async fn confirmed_kind_change_ends_the_detail_and_focuses_the_table(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(details_focused(&shell, &mut cx));

    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert_eq!(selected(&shell, &cx), "configmaps");
    assert_eq!(detail_name(&shell, &cx), None);
    assert!(table_focused(&shell, &mut cx));
    assert_eq!(cluster.active_requests(), 1, "only the new table watch");
}

#[gpui_kit::test]
async fn picking_the_current_kind_keeps_the_detail_and_its_focus(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let before = reads(&cluster);

    cx.simulate_keystrokes(":");
    cx.simulate_input("deploy");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout"));
    assert!(details_focused(&shell, &mut cx));
    assert_eq!(reads(&cluster), before);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn click_outside_the_picker_does_not_also_open_a_row(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes(":");
    cx.simulate_input("wd");

    click(&mut cx, "row-checkout");
    cx.run_until_parked();
    assert!(!picker_open(&shell, &cx), "the click dismisses the picker");
    assert_eq!(detail_name(&shell, &cx), None, "and opens nothing");
    assert_eq!(reads(&cluster), 0);

    click(&mut cx, "row-checkout");
    cx.run_until_parked();
    assert_eq!(
        detail_name(&shell, &cx).as_deref(),
        Some("checkout"),
        "the next click is an ordinary one"
    );
}

#[gpui_kit::test]
async fn highlighting_rendering_and_picker_typing_read_nothing(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down down up");
    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    cx.simulate_keystrokes("down up escape");
    cx.run_until_parked();
    assert_eq!(reads(&cluster), 0);
    assert_eq!(detail_name(&shell, &cx), None);
}

#[gpui_kit::test]
async fn cmd_k_and_cmd_r_still_work_from_details(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();

    cx.simulate_keystrokes("cmd-r");
    cx.run_until_parked();
    assert_eq!(
        detail_name(&shell, &cx),
        None,
        "retry reloads from the catalog"
    );
    assert_eq!(selected(&shell, &cx), "deployments");

    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(detail_name(&shell, &cx).is_some());
    cx.simulate_keystrokes("cmd-k down enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx), None);
    assert_eq!(cluster.active_requests(), 0, "everything is released");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_sidebar_click_that_ends_the_detail_moves_the_keys_to_the_table(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(details_focused(&shell, &mut cx));

    click(&mut cx, "kind-configmaps");
    cx.run_until_parked();

    assert_eq!(detail_name(&shell, &cx), None);
    assert!(table_focused(&shell, &mut cx));
    cx.simulate_keystrokes(":");
    assert!(picker_open(&shell, &cx));
}

#[gpui_kit::test]
async fn retry_from_details_does_not_strand_the_keys(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(details_focused(&shell, &mut cx));

    cx.simulate_keystrokes("cmd-r");
    cx.run_until_parked();

    assert_eq!(detail_name(&shell, &cx), None);
    assert!(
        table_focused(&shell, &mut cx),
        "the panel is gone, the table has the keys"
    );
    cx.simulate_keystrokes(":");
    assert!(picker_open(&shell, &cx));
}

// ---- what the panel says -----------------------------------------------------

/// Pods are not reachable by a row of Deployments, so select them directly.
fn open_pod(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    open_pod_named(shell, cx, "checkout-7d9f-abcde");
}

fn open_pod_named(shell: &Entity<Shell>, cx: &mut VisualTestContext, name: &str) {
    shell.update(cx, |shell, cx| {
        let CatalogState::Ready(items) = shell.session().catalog() else {
            panic!("catalog not ready")
        };
        let pods = items
            .iter()
            .find(|r| r.plural == "pods")
            .expect("pods kind")
            .clone();
        shell.select(pods, cx);
    });
    cx.run_until_parked();
    let source: ObjectRef = shell.read_with(cx, |s, _| {
        let ListState::Ready(rows) = s.session().list() else {
            panic!("no rows")
        };
        let row = rows
            .iter()
            .find(|row| row.name == name)
            .unwrap_or_else(|| panic!("pod {name}"));
        s.session().object_ref(row).expect("pod ref")
    });
    shell.update(cx, |shell, cx| {
        let origin = shell.origin().expect("origin");
        shell.open_object(origin, source, cx);
    });
    cx.run_until_parked();
    focus(shell, cx, |s| s.details_focus());
}

fn catalog_resource(
    shell: &Entity<Shell>,
    cx: &VisualTestContext,
    plural: &str,
) -> kybernetra::catalog::Resource {
    shell.read_with(cx, |s, _| {
        let CatalogState::Ready(items) = s.session().catalog() else {
            panic!("catalog not ready")
        };
        items
            .iter()
            .find(|r| r.plural == plural)
            .unwrap_or_else(|| panic!("{plural} kind"))
            .clone()
    })
}

fn claim_facts(
    resource: kybernetra::catalog::Resource,
    name: &str,
    uid: &str,
    state: &str,
) -> Facts {
    Facts {
        object: ObjectRef {
            resource,
            namespace: "payments".into(),
            name: name.into(),
            uid: uid.into(),
        },
        labels: BTreeMap::new(),
        owners: vec![],
        pod: None,
        service_selector: None,
        endpoint: None,
        claim: Some(kybernetra::topology::ClaimFacts {
            state: state.into(),
            controller: None,
        }),
    }
}

fn open_service(shell: &Entity<Shell>, cx: &mut VisualTestContext, name: &str) {
    shell.update(cx, |shell, cx| {
        let CatalogState::Ready(items) = shell.session().catalog() else {
            panic!("catalog not ready")
        };
        let services = items
            .iter()
            .find(|r| r.plural == "services")
            .expect("services kind")
            .clone();
        shell.select(services, cx);
    });
    cx.run_until_parked();
    let source: ObjectRef = shell.read_with(cx, |s, _| {
        let ListState::Ready(rows) = s.session().list() else {
            panic!("no rows")
        };
        let row = rows
            .iter()
            .find(|row| row.name == name)
            .unwrap_or_else(|| panic!("service {name}"));
        s.session().object_ref(row).expect("service ref")
    });
    shell.update(cx, |shell, cx| {
        let origin = shell.origin().expect("origin");
        shell.open_object(origin, source, cx);
    });
    cx.run_until_parked();
    focus(shell, cx, |s| s.details_focus());
}

fn endpoint_target(
    api_version: &str,
    kind: &str,
    namespace: &str,
    name: &str,
    uid: &str,
) -> EndpointTarget {
    EndpointTarget {
        api_version: api_version.into(),
        kind: kind.into(),
        namespace: namespace.into(),
        name: name.into(),
        uid: uid.into(),
        malformed: false,
    }
}

fn endpoint(addresses: &[&str], ready: Option<bool>, target: Option<EndpointTarget>) -> Endpoint {
    Endpoint {
        addresses: addresses
            .iter()
            .map(|address| address.to_string())
            .collect(),
        ready,
        target,
    }
}

#[gpui_kit::test]
async fn a_forbidden_branch_says_so_and_keeps_the_other_links(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.forbid("", "services");
    open_pod(&shell, &mut cx);

    let body = texts(&shell, &cx);
    assert!(body.contains(&"Mounts ConfigMaps".to_string()), "{body:?}");
    assert!(
        body.contains(&"link ConfigMap checkout-config".to_string()),
        "{body:?}"
    );
    let at = body
        .iter()
        .position(|t| t == "Selected by Services")
        .expect("the heading stays");
    assert!(body[at + 1].starts_with("Access denied"), "{body:?}");
    assert!(
        !body.iter().any(|t| t == "No matches"),
        "denied is not empty"
    );
}

#[gpui_kit::test]
async fn an_empty_branch_says_no_matches_and_a_missing_target_says_missing(
    cx: &mut TestAppContext,
) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.set_facts(Kind::Service, vec![]);
    cluster.set_facts(Kind::ConfigMap, vec![]);
    open_pod(&shell, &mut cx);

    let body = texts(&shell, &cx);
    let at = |heading: &str| body.iter().position(|t| t == heading).expect(heading);
    assert!(
        body[at("Mounts ConfigMaps") + 1].starts_with("Missing"),
        "{body:?}"
    );
    assert_eq!(
        body[at("Selected by Services") + 1],
        "No matches",
        "{body:?}"
    );
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn loading_gone_and_replaced_are_distinct(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    let gate = cluster.hold_topology();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(texts(&shell, &cx), ["Loading\u{2026}"]);
    gate.release();
    cx.run_until_parked();
    assert!(ready(&shell, &cx));

    let all: Vec<Row> = shell.read_with(&cx, |s, _| match s.session().list() {
        ListState::Ready(rows) => rows.clone(),
        other => panic!("{other:?}"),
    });
    let replaced: Vec<Row> = all
        .iter()
        .cloned()
        .map(|mut r| {
            if r.name == "checkout" {
                r.uid = "a-new-uid".into();
            }
            r
        })
        .collect();
    cluster.set_rows("apps", "deployments", replaced);
    cx.run_until_parked();
    assert!(texts(&shell, &cx)[0].starts_with("Replaced"));

    // Same name, same UID again: open it fresh, then remove it.
    cluster.set_rows("apps", "deployments", all);
    cx.run_until_parked();
    click(&mut cx, "row-checkout");
    cx.run_until_parked();
    assert!(ready(&shell, &cx));
    cluster.set_rows("apps", "deployments", vec![]);
    cx.run_until_parked();
    assert!(texts(&shell, &cx)[0].starts_with("Missing"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn configmaps_and_services_get_an_overview_with_back(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = at_replicaset(cx).await;
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let name = detail_name(&shell, &cx).expect("a ConfigMap");
    assert_eq!(name, "checkout-config");
    assert_eq!(history(&shell, &cx).len(), 3);

    let panel = shell.read_with(&cx, |s, _| panel(s.session()).expect("panel"));
    let labels: Vec<&str> = panel.identity.iter().map(|(label, _)| *label).collect();
    assert_eq!(labels, ["Namespace", "UID"]);
    assert_eq!(panel.identity[0].1, "payments");
    assert_eq!(panel.name, name);
    assert!(
        panel.trail.contains("Deployment checkout"),
        "{}",
        panel.trail
    );
    assert_eq!(
        texts(&shell, &cx),
        [
            "Relationships from this kind are not read yet",
            "Events",
            NO_EVENTS
        ]
    );

    click(&mut cx, "details-back");
    cx.run_until_parked();
    assert_eq!(
        detail_name(&shell, &cx).as_deref(),
        Some("checkout-7d9f-abcde")
    );
}

#[gpui_kit::test]
async fn service_endpoints_show_which_is_ready_and_which_is_not(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = common::open_staging(cx).await;
    open_service(&shell, &mut cx, "refunds");
    let links: Vec<(String, String)> = shell.read_with(&cx, |s, _| {
        panel(s.session())
            .expect("panel")
            .body
            .into_iter()
            .filter_map(|item| match item {
                Item::Link {
                    label, evidence, ..
                } => Some((label, evidence)),
                _ => None,
            })
            .collect()
    });
    assert_eq!(
        links,
        [
            (
                "Pod refunds-9c6f-h2kqp".to_string(),
                "10.1.2.14, ready".to_string()
            ),
            (
                "Pod refunds-9c6f-x8vzt".to_string(),
                "10.1.2.15, not ready".to_string()
            ),
        ]
    );

    cx.simulate_keystrokes("down down");
    cx.run_until_parked();
    assert_eq!(
        link_highlight(&shell, &cx).as_deref(),
        Some("refunds-9c6f-x8vzt")
    );
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        detail_name(&shell, &cx).as_deref(),
        Some("refunds-9c6f-x8vzt")
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("refunds"));
}

#[gpui_kit::test]
async fn a_service_that_selects_no_pod_says_no_endpoints(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = common::open_staging(cx).await;
    open_service(&shell, &mut cx, "reconciler");
    let body = texts(&shell, &cx);
    let first: Vec<&str> = body.iter().take(3).map(String::as_str).collect();
    assert_eq!(first, ["Endpoints", "No endpoints", "Events"]);
    assert!(!body.contains(&"No matches".to_string()), "{body:?}");
    assert!(
        !body.contains(&"Relationships from this kind are not read yet".to_string()),
        "{body:?}"
    );
}

#[gpui_kit::test]
async fn endpoints_that_cannot_be_read_are_not_no_endpoints(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.forbid("discovery.k8s.io", "endpointslices");
    open_service(&shell, &mut cx, "checkout");
    let body = texts(&shell, &cx);
    assert_eq!(body.first().map(String::as_str), Some("Endpoints"));
    assert!(
        body.iter().any(|text| text.starts_with("Access denied")),
        "{body:?}"
    );
    assert!(!body.contains(&"No endpoints".to_string()), "{body:?}");
    assert!(body.contains(&"Events".to_string()), "{body:?}");
}

#[gpui_kit::test]
async fn a_non_pod_endpoint_is_a_neutral_note(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.set_endpoints(
        "payments",
        "checkout",
        vec![
            endpoint(&["10.1.2.99"], Some(true), None),
            endpoint(
                &["10.0.0.4"],
                None,
                Some(endpoint_target("", "Node", "", "node-a", "n1")),
            ),
        ],
    );
    open_service(&shell, &mut cx, "checkout");
    let notes: Vec<(Level, String)> = shell.read_with(&cx, |s, _| {
        panel(s.session())
            .expect("panel")
            .body
            .into_iter()
            .filter_map(|item| match item {
                Item::Note(level, text) => Some((level, text)),
                _ => None,
            })
            .collect()
    });
    assert!(notes.contains(&(Level::Neutral, "10.1.2.99, ready".into())));
    assert!(notes.contains(&(
        Level::Neutral,
        "Node node-a: 10.0.0.4, readiness unknown".into()
    )));

    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(link_highlight(&shell, &cx), None);
}

#[gpui_kit::test]
async fn an_endpoint_without_identity_keeps_its_address(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.set_endpoints(
        "payments",
        "checkout",
        vec![
            endpoint(
                &["10.1.2.11"],
                Some(true),
                Some(endpoint_target(
                    "",
                    "Pod",
                    "payments",
                    "checkout-7d9f-abcde",
                    "",
                )),
            ),
            endpoint(
                &["10.1.2.12"],
                Some(false),
                Some(endpoint_target("", "Pod", "payments", "", "p10")),
            ),
        ],
    );
    open_service(&shell, &mut cx, "checkout");
    let notes: Vec<(Level, String)> = shell.read_with(&cx, |s, _| {
        panel(s.session())
            .expect("panel")
            .body
            .into_iter()
            .filter_map(|item| match item {
                Item::Note(level, text) => Some((level, text)),
                _ => None,
            })
            .collect()
    });
    assert!(notes.contains(&(
        Level::Neutral,
        "Pod checkout-7d9f-abcde: 10.1.2.11, ready".into()
    )));
    assert!(notes.contains(&(Level::Neutral, "Pod: 10.1.2.12, not ready".into())));
    assert!(notes.contains(&(
        Level::Warning,
        "Incomplete: missing UID for checkout-7d9f-abcde".into()
    )));
    assert!(notes.contains(&(Level::Warning, "Incomplete: missing object name".into())));

    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(link_highlight(&shell, &cx), None);
}

#[gpui_kit::test]
async fn a_forbidden_endpoint_branch_keeps_owner_and_events(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let deployment_uid = shell.read_with(&cx, |s, _| {
        let ListState::Ready(rows) = s.session().list() else {
            panic!("no deployment rows")
        };
        rows.iter()
            .find(|row| row.name == "checkout" && row.namespace.as_deref() == Some("payments"))
            .expect("deployment checkout")
            .uid
            .clone()
    });
    let service = shell.read_with(&cx, |s, _| {
        let CatalogState::Ready(items) = s.session().catalog() else {
            panic!("catalog not ready")
        };
        items
            .iter()
            .find(|resource| resource.plural == "services")
            .expect("services kind")
            .clone()
    });
    shell.update(&mut cx, |shell, cx| shell.select(service.clone(), cx));
    cx.run_until_parked();
    let service_uid = shell.read_with(&cx, |s, _| {
        let ListState::Ready(rows) = s.session().list() else {
            panic!("no service rows")
        };
        rows.iter()
            .find(|row| row.name == "checkout" && row.namespace.as_deref() == Some("payments"))
            .expect("service checkout")
            .uid
            .clone()
    });
    cluster.set_facts(
        Kind::Service,
        vec![Facts {
            object: ObjectRef {
                resource: service,
                namespace: "payments".into(),
                name: "checkout".into(),
                uid: service_uid.clone(),
            },
            labels: Default::default(),
            owners: vec![Owner {
                uid: deployment_uid,
                group: "apps".into(),
                kind: "Deployment".into(),
                name: "checkout".into(),
            }],
            pod: None,
            service_selector: Some(BTreeMap::from([("app".into(), "checkout".into())])),
            endpoint: None,
            claim: None,
        }],
    );
    cluster.set_events(&service_uid, vec![event("e", "BackOff")]);
    cluster.forbid("discovery.k8s.io", "endpointslices");

    open_service(&shell, &mut cx, "checkout");
    let body = texts(&shell, &cx);
    assert!(body.contains(&"Endpoints".to_string()), "{body:?}");
    assert!(
        body.iter().any(|text| text.starts_with("Access denied")),
        "{body:?}"
    );
    assert!(body.contains(&"Owned by".to_string()), "{body:?}");
    assert!(
        body.contains(&"link Deployment checkout".to_string()),
        "{body:?}"
    );
    assert!(body.contains(&"Events".to_string()), "{body:?}");
    assert!(body.contains(&"Warning: BackOff".to_string()), "{body:?}");
    assert!(!body.contains(&"No endpoints".to_string()), "{body:?}");
}

#[gpui_kit::test]
async fn refresh_keeps_endpoint_link_highlight(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    open_service(&shell, &mut cx, "refunds");
    cx.simulate_keystrokes("down down");
    cx.run_until_parked();
    assert_eq!(
        link_highlight(&shell, &cx).as_deref(),
        Some("refunds-9c6f-x8vzt")
    );

    let endpoints: Vec<Endpoint> = shell.read_with(&cx, |s, _| {
        let Some(DetailState::Ready { snapshot, .. }) = s.session().detail() else {
            panic!("detail not ready")
        };
        resolve(snapshot)
            .into_iter()
            .filter(|branch| branch.relation == Relation::Endpoints)
            .flat_map(|branch| branch.links)
            .map(|link| {
                let Evidence::Endpoint(evidence) = link.evidence else {
                    panic!("endpoint evidence")
                };
                let ready = if link.target.name == "refunds-9c6f-x8vzt" {
                    Some(true)
                } else {
                    evidence.ready
                };
                Endpoint {
                    addresses: evidence.addresses,
                    ready,
                    target: Some(endpoint_target(
                        "",
                        "Pod",
                        &link.target.namespace,
                        &link.target.name,
                        &link.target.uid,
                    )),
                }
            })
            .collect()
    });
    cluster.set_endpoints("payments", "refunds", endpoints);
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    assert_eq!(
        link_highlight(&shell, &cx).as_deref(),
        Some("refunds-9c6f-x8vzt")
    );
    let evidence = shell.read_with(&cx, |s, _| {
        panel(s.session())
            .expect("panel")
            .body
            .into_iter()
            .find_map(|item| match item {
                Item::Link {
                    target, evidence, ..
                } if target.name == "refunds-9c6f-x8vzt" => Some(evidence),
                _ => None,
            })
            .expect("endpoint link")
    });
    assert_eq!(evidence, "10.1.2.15, ready");
}

#[gpui_kit::test]
async fn a_service_no_longer_says_relationships_are_not_read(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = common::open_staging(cx).await;
    open_service(&shell, &mut cx, "checkout");
    let body = texts(&shell, &cx);
    assert!(
        !body.contains(&"Relationships from this kind are not read yet".to_string()),
        "{body:?}"
    );
    assert!(!body.contains(&"Owned by".to_string()), "{body:?}");
}

/// The Pods table, the Pod opened by keys: the details' last link is its owner.
async fn at_pod_from_table(
    cx: &mut TestAppContext,
) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    shell.update(&mut cx, |shell, cx| {
        let CatalogState::Ready(items) = shell.session().catalog() else {
            panic!("catalog not ready")
        };
        let pods = items
            .iter()
            .find(|r| r.plural == "pods")
            .expect("pods kind")
            .clone();
        shell.select(pods, cx);
    });
    cx.run_until_parked();
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(
        detail_name(&shell, &cx).as_deref(),
        Some("checkout-7d9f-abcde")
    );
    assert!(details_focused(&shell, &mut cx));
    (shell, cx, cluster)
}

#[gpui_kit::test]
async fn a_pod_from_its_table_leads_to_its_deployment(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = at_pod_from_table(cx).await;

    cx.simulate_keystrokes("up enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout-7d9f"));
    assert_eq!(selected(&shell, &cx), "replicasets");

    cx.simulate_keystrokes("up enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout"));
    assert_eq!(selected(&shell, &cx), "deployments");
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("checkout"));
    assert!(details_focused(&shell, &mut cx));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout-7d9f"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(
        detail_name(&shell, &cx).as_deref(),
        Some("checkout-7d9f-abcde")
    );
    assert_eq!(selected(&shell, &cx), "pods");
}

#[gpui_kit::test]
async fn an_owner_without_topology_opens(cx: &mut TestAppContext) {
    use kybernetra::catalog::Resource;
    use kybernetra::health::Health;
    use kybernetra_cluster::mock::MockConnector;
    use kybernetra_cluster::{ContextEntry, Source};

    let resource = |group: &str, kind: &str, plural: &str| Resource {
        group: group.into(),
        version: "v1".into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: plural.into(),
        short_names: vec![],
        namespaced: true,
    };
    let catalog = vec![
        resource("apps", "Deployment", "deployments"),
        resource("apps", "ReplicaSet", "replicasets"),
        resource("", "Pod", "pods"),
        resource("", "Service", "services"),
        resource("", "ConfigMap", "configmaps"),
        resource("apps", "StatefulSet", "statefulsets"),
    ];
    let cluster = MockCluster::new(catalog.clone());
    cluster.set_clock(common::RECEIVED);
    let find = |kind: &str| {
        catalog
            .iter()
            .find(|r| r.kind == kind)
            .unwrap_or_else(|| panic!("{kind}"))
            .clone()
    };
    let pod = ObjectRef {
        resource: find("Pod"),
        namespace: "payments".into(),
        name: "web-0".into(),
        uid: "p1".into(),
    };
    let statefulset = ObjectRef {
        resource: find("StatefulSet"),
        namespace: "payments".into(),
        name: "web".into(),
        uid: "s1".into(),
    };
    cluster.set_rows(
        "",
        "pods",
        vec![Row {
            name: "web-0".into(),
            namespace: Some("payments".into()),
            uid: "p1".into(),
            ..Default::default()
        }],
    );
    cluster.set_rows(
        "apps",
        "statefulsets",
        vec![Row {
            name: "web".into(),
            namespace: Some("payments".into()),
            uid: "s1".into(),
            health: Some(Health {
                ready: 1,
                desired: 1,
                status: "1/1".into(),
                level: Level::Good,
            }),
            ..Default::default()
        }],
    );
    cluster.set_facts(
        Kind::Pod,
        vec![Facts {
            object: pod,
            labels: Default::default(),
            owners: vec![Owner {
                uid: "s1".into(),
                group: "apps".into(),
                kind: "StatefulSet".into(),
                name: "web".into(),
            }],
            pod: Some(PodFacts {
                state: Some(PodState::default()),
                ..Default::default()
            }),
            service_selector: None,
            endpoint: None,
            claim: None,
        }],
    );
    cluster.set_others(vec![Facts {
        object: statefulset,
        labels: Default::default(),
        owners: vec![],
        pod: None,
        service_selector: None,
        endpoint: None,
        claim: None,
    }]);
    let context = ContextEntry {
        name: "owned".into(),
        cluster: "owned".into(),
        namespace: "payments".into(),
        source: Source::Demo,
        current: false,
    };
    let mut connector = MockConnector::new();
    connector.add(&context, cluster);
    let (shell, mut cx) =
        common::open_with(cx, vec![context], std::sync::Arc::new(connector)).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    shell.update(&mut cx, |shell, cx| {
        let CatalogState::Ready(items) = shell.session().catalog() else {
            panic!("catalog not ready")
        };
        let pods = items
            .iter()
            .find(|r| r.plural == "pods")
            .expect("pods kind")
            .clone();
        shell.select(pods, cx);
    });
    cx.run_until_parked();
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("web-0"));

    // The owner is the only link: no mounts, no Service selects it.
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("web"));
    assert_eq!(selected(&shell, &cx), "statefulsets");
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("web"));
    let panel = shell.read_with(&cx, |s, _| panel(s.session()).expect("panel"));
    let row = panel.row.expect("the StatefulSet row");
    assert_eq!(row.name, "web");
    assert_eq!(row.health.map(|h| (h.ready, h.desired)), Some((1, 1)));
    assert_eq!(
        texts(&shell, &cx),
        [
            "Relationships from this kind are not read yet",
            "Events",
            "No events. Clusters keep them only for a while, by default one hour.",
        ]
    );

    cx.simulate_keystrokes("y");
    cx.run_until_parked();
    assert!(
        shell.read_with(&cx, |s, cx| s.yaml_summary(cx).is_some()),
        "y opens the YAML of an owner without topology"
    );
}

#[gpui_kit::test]
async fn an_owner_that_went_says_missing(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_pod(cx, vec![]).await;
    cluster.set_facts(Kind::ReplicaSet, vec![]);
    cx.simulate_keystrokes("up enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout-7d9f"));
    assert_eq!(selected(&shell, &cx), "replicasets");
    let body = texts(&shell, &cx);
    assert!(
        body.contains(&"Missing: this object no longer exists".to_string()),
        "{body:?}"
    );
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn one_object_in_two_relationships_is_two_links(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_pod(cx, vec![]).await;
    let cm_uid = shell.read_with(&cx, |s, _| {
        let DetailState::Ready { snapshot, .. } = s.session().detail().expect("detail") else {
            panic!("not ready")
        };
        resolve(snapshot)
            .into_iter()
            .flat_map(|b| b.links)
            .find(|l| l.target.name == "checkout-config")
            .expect("the mounted ConfigMap")
            .target
            .uid
    });
    let DetailState::Ready { snapshot, .. } = with_source(&shell, &cx, |source| {
        source.owners = vec![Owner {
            uid: cm_uid,
            group: "".into(),
            kind: "ConfigMap".into(),
            name: "checkout-config".into(),
        }];
    }) else {
        unreachable!()
    };
    cluster.set_facts(Kind::Pod, vec![snapshot.source]);
    cx.simulate_resize(gpui_kit::size(px(640.), px(480.)));
    cx.simulate_keystrokes("r");
    cx.run_until_parked();

    let mounted = "link-ConfigMap checkout-config";
    let service = "link-Service checkout";
    let owned = "owner-ConfigMap checkout-config";
    let (active, edge) = cx.update(|_, cx| {
        let theme = cx.theme();
        (
            kybernetra_app::theme::selected(cx),
            theme.list_active_border,
        )
    });
    let accented = vec![Background::from(active), Background::from(edge)];
    let highlighted = |cx: &mut VisualTestContext| {
        [mounted, service, owned]
            .into_iter()
            .filter(|selector| fills(cx, selector) == accented)
            .collect::<Vec<_>>()
    };
    let inside = |cx: &mut VisualTestContext, inner: &'static str| {
        let list = cx.debug_bounds("details-items").expect("details list");
        let Some(item) = cx.debug_bounds(inner) else {
            return false;
        };
        item.top() >= list.top() && item.bottom() <= list.bottom()
    };

    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(highlighted(&mut cx), [mounted]);
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(highlighted(&mut cx), [service]);
    assert!(
        !inside(&mut cx, owned),
        "the owner link starts below the fold"
    );

    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(highlighted(&mut cx), [owned]);
    assert!(inside(&mut cx, owned), "Down scrolls to the owner link");

    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(highlighted(&mut cx), [service]);
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(highlighted(&mut cx), [mounted]);

    cx.simulate_keystrokes("down down down");
    cx.run_until_parked();
    assert_eq!(highlighted(&mut cx), [owned]);
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    assert_eq!(highlighted(&mut cx), [owned], "r keeps the highlight");

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout-config"));
    assert_eq!(selected(&shell, &cx), "configmaps");

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(
        detail_name(&shell, &cx).as_deref(),
        Some("checkout-7d9f-abcde")
    );
    assert_eq!(
        highlighted(&mut cx),
        [owned],
        "Back highlights the relation that was followed, not the first one"
    );
}

#[gpui_kit::test]
async fn an_owner_stands_after_the_relationships_and_before_events(cx: &mut TestAppContext) {
    let (shell, cx, _) = at_pod(cx, vec![]).await;
    let body = texts(&shell, &cx);
    let at = |text: &str| {
        body.iter()
            .position(|item| item == text)
            .unwrap_or_else(|| panic!("{text} missing: {body:?}"))
    };
    let owned = at("Owned by");
    assert!(owned > at("Mounts ConfigMaps"));
    assert!(owned > at("Selected by Services"));
    assert!(owned < at("Events"));
    assert_eq!(body[owned + 1], "link ReplicaSet checkout-7d9f");
}

#[gpui_kit::test]
async fn no_owner_no_heading(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout"));
    assert!(!texts(&shell, &cx).contains(&"Owned by".to_string()));
}

#[gpui_kit::test]
async fn an_owned_config_map_keeps_its_note(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_pod(cx, vec![]).await;
    let cm = shell.read_with(&cx, |s, _| {
        let DetailState::Ready { snapshot, .. } = s.session().detail().expect("detail") else {
            panic!("not ready")
        };
        resolve(snapshot)
            .into_iter()
            .flat_map(|b| b.links)
            .find(|l| l.target.name == "checkout-config")
            .expect("the mounted ConfigMap")
            .target
    });
    cluster.set_facts(
        Kind::ConfigMap,
        vec![Facts {
            object: cm,
            labels: Default::default(),
            owners: vec![Owner {
                uid: "d1".into(),
                group: "apps".into(),
                kind: "Deployment".into(),
                name: "checkout".into(),
            }],
            pod: None,
            service_selector: None,
            endpoint: None,
            claim: None,
        }],
    );
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout-config"));
    assert_eq!(
        texts(&shell, &cx),
        [
            "Relationships from this kind are not read yet",
            "Owned by",
            "link Deployment checkout",
            "Events",
            "No events. Clusters keep them only for a while, by default one hour.",
        ]
    );
}

#[gpui_kit::test]
async fn arrows_pass_an_owner_that_cannot_be_opened(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_pod(cx, vec![]).await;
    let DetailState::Ready { snapshot, .. } = with_source(&shell, &cx, |source| {
        source.owners = vec![Owner {
            uid: "n1".into(),
            group: "".into(),
            kind: "Node".into(),
            name: "node-a".into(),
        }];
    }) else {
        unreachable!()
    };
    cluster.set_facts(Kind::Pod, vec![snapshot.source]);
    cx.simulate_keystrokes("r");
    cx.run_until_parked();

    let items = shell.read_with(&cx, |s, _| body(s.session().detail().expect("detail")));
    assert!(items.contains(&Item::Note(
        Level::Neutral,
        "Node node-a cannot be opened from here".into()
    )));

    cx.simulate_keystrokes("down down down");
    cx.run_until_parked();
    assert_eq!(link_highlight(&shell, &cx).as_deref(), Some("checkout"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_click_on_the_picker_over_a_row_opens_nothing(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes(":");
    cx.simulate_input("zzz");

    // The picker floats over the first rows of the table.
    click(&mut cx, "picker-empty");
    cx.run_until_parked();

    assert!(picker_open(&shell, &cx), "a click inside keeps the picker");
    assert_eq!(detail_name(&shell, &cx), None);
    assert_eq!(reads(&cluster), 0);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_highlighted_row_stays_in_view(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let many: Vec<Row> = (0..80)
        .map(|i| Row {
            name: format!("app-{i:02}"),
            namespace: Some("payments".into()),
            uid: format!("uid-{i:02}"),
            ..Default::default()
        })
        .collect();
    cluster.set_rows("apps", "deployments", many);
    cx.run_until_parked();
    focus_table(&shell, &mut cx);

    cx.simulate_keystrokes("down");
    for _ in 0..60 {
        cx.simulate_keystrokes("down");
    }
    cx.run_until_parked();

    let viewport = cx.debug_bounds("rows").expect("rows container");
    let row = cx.debug_bounds("row-app-60").expect("row is rendered");
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("app-60"));
    assert!(
        row.top() >= viewport.top() && row.bottom() <= viewport.bottom(),
        "row {row:?} outside {viewport:?}"
    );
}

#[test]
fn unavailable_and_transient_branches_say_incomplete_and_keep_their_links() {
    use kybernetra::catalog::Resource;
    use kybernetra::topology::{
        Branch, Evidence, Facts, Issue, IssueKind, Link, Owner, Relation, Snapshot,
    };

    let resource = |group: &str, kind: &str, plural: &str| Resource {
        group: group.into(),
        version: "v1".into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: plural.into(),
        short_names: vec![],
        namespaced: true,
    };
    let object = |resource: Resource, name: &str| ObjectRef {
        resource,
        namespace: "ns".into(),
        name: name.into(),
        uid: format!("uid-{name}"),
    };
    let deployment = object(resource("apps", "Deployment", "deployments"), "web");
    let replica_set = object(resource("apps", "ReplicaSet", "replicasets"), "web-1");
    let snapshot = Snapshot {
        source: Facts {
            object: deployment.clone(),
            labels: BTreeMap::new(),
            owners: vec![],
            pod: None,
            service_selector: None,
            endpoint: None,
            claim: None,
        },
        inputs: vec![],
        events: Default::default(),
        pod_health: None,
    };
    let owner = Owner {
        uid: deployment.uid.clone(),
        group: "apps".into(),
        kind: "Deployment".into(),
        name: deployment.name.clone(),
    };
    let issue = |kind| Issue { target: None, kind };
    let state = |issues: Vec<Issue>, links: Vec<Link>| DetailState::Ready {
        snapshot: Box::new(snapshot.clone()),
        branches: vec![Branch {
            relation: Relation::Owns,
            links,
            issues,
        }],
    };
    let link = Link {
        target: replica_set,
        evidence: Evidence::Owner(owner),
    };

    let incomplete = kybernetra_app::topology::body(&state(
        vec![Issue {
            target: Some("web-2".into()),
            kind: IssueKind::MissingUid,
        }],
        vec![link.clone()],
    ));
    assert!(matches!(&incomplete[1], Item::Note(_, t) if t == "Incomplete: missing UID for web-2"));
    assert!(matches!(&incomplete[2], Item::Link { target, .. } if target.name == "web-1"));

    let transient = kybernetra_app::topology::body(&state(
        vec![issue(IssueKind::Transient)],
        vec![link.clone()],
    ));
    assert_eq!(
        transient.get(3),
        Some(&Item::Heading("Events".into())),
        "nothing else about the relationship: {transient:?}"
    );
    assert!(matches!(&transient[1], Item::Note(_, t) if t.starts_with("Incomplete")));
    assert!(matches!(&transient[2], Item::Link { label, .. } if label == "ReplicaSet web-1"));

    let unavailable =
        kybernetra_app::topology::body(&state(vec![issue(IssueKind::UnavailableKind)], vec![]));
    assert!(matches!(&unavailable[1], Item::Note(_, t) if t.starts_with("Unavailable")));
    assert!(
        !unavailable
            .iter()
            .any(|i| matches!(i, Item::Note(_, t) if t == "No matches")),
        "an unavailable kind is not an empty result"
    );
}

#[test]
fn an_owner_that_cannot_be_opened_is_a_neutral_note() {
    use kybernetra::topology::{Branch, Issue, Relation};

    let resource = |group: &str, kind: &str, plural: &str| kybernetra::catalog::Resource {
        group: group.into(),
        version: "v1".into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: plural.into(),
        short_names: vec![],
        namespaced: true,
    };
    let source = ObjectRef {
        resource: resource("", "ConfigMap", "configmaps"),
        namespace: "ns".into(),
        name: "web-config".into(),
        uid: "uid-web-config".into(),
    };
    let snapshot = Snapshot {
        source: Facts {
            object: source,
            labels: BTreeMap::new(),
            owners: vec![],
            pod: None,
            service_selector: None,
            endpoint: None,
            claim: None,
        },
        inputs: vec![],
        events: Default::default(),
        pod_health: None,
    };
    let state = DetailState::Ready {
        snapshot: Box::new(snapshot),
        branches: vec![Branch {
            relation: Relation::OwnedBy,
            links: vec![],
            issues: vec![
                Issue {
                    target: Some("Node node-a".into()),
                    kind: IssueKind::NotLinked,
                },
                Issue {
                    target: None,
                    kind: IssueKind::NotLinked,
                },
            ],
        }],
    };
    let items = body(&state);
    assert_eq!(
        items[0],
        Item::Note(
            Level::Neutral,
            "Relationships from this kind are not read yet".into()
        )
    );
    assert_eq!(items[1], Item::Heading("Owned by".into()));
    assert_eq!(
        items[2],
        Item::Note(
            Level::Neutral,
            "Node node-a cannot be opened from here".into()
        )
    );
    assert_eq!(
        items[3],
        Item::Note(
            Level::Neutral,
            "The owner cannot be opened from here".into()
        )
    );
    assert_eq!(items[4], Item::Heading("Events".into()));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn opening_an_object_scrolls_its_row_into_view(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let many: Vec<Row> = (0..80)
        .map(|i| Row {
            name: format!("app-{i:02}"),
            namespace: Some("payments".into()),
            uid: format!("uid-{i:02}"),
            ..Default::default()
        })
        .collect();
    cluster.set_rows("apps", "deployments", many);
    cx.run_until_parked();

    // Opened by API, as a link or Back would: no arrow key scrolled for it.
    let source = shell.read_with(&cx, |s, _| {
        let ListState::Ready(rows) = s.session().list() else {
            panic!("no rows")
        };
        let row = rows.iter().find(|r| r.name == "app-70").expect("row");
        s.session().object_ref(row).expect("ref")
    });
    shell.update(&mut cx, |shell, cx| {
        let origin = shell.origin().expect("origin");
        shell.open_object(origin, source, cx);
    });
    cx.run_until_parked();

    let viewport = cx.debug_bounds("rows").expect("rows container");
    let row = cx.debug_bounds("row-app-70").expect("row is rendered");
    assert!(
        row.top() >= viewport.top() && row.bottom() <= viewport.bottom(),
        "row {row:?} outside {viewport:?}"
    );
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_row_that_never_came_does_not_scroll_later(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let checkout = shell.read_with(&cx, |s, _| {
        let ListState::Ready(rows) = s.session().list() else {
            panic!("no rows")
        };
        rows.iter()
            .find(|r| r.name == "checkout")
            .expect("row")
            .clone()
    });
    let source = shell.read_with(&cx, |s, _| s.session().object_ref(&checkout).expect("ref"));
    shell.update(&mut cx, |shell, cx| {
        let origin = shell.origin().expect("origin");
        shell.open_object(origin, source, cx);
    });
    cx.run_until_parked();

    // The object disappears, and Back closes the panel on a row that is gone.
    let ledger = Row {
        name: "ledger".into(),
        namespace: Some("payments".into()),
        uid: "ledger-uid".into(),
        ..Default::default()
    };
    cluster.set_rows("apps", "deployments", vec![ledger]);
    cx.run_until_parked();
    shell.update(&mut cx, |shell, cx| {
        let origin = shell.origin().expect("origin");
        shell.back(origin, cx);
    });
    cx.run_until_parked();

    // The same UID returns far down a long table: nothing asked to scroll.
    let mut many: Vec<Row> = (0..80)
        .map(|i| Row {
            name: format!("app-{i:02}"),
            namespace: Some("payments".into()),
            uid: format!("uid-{i:02}"),
            ..Default::default()
        })
        .collect();
    many[70] = checkout;
    cluster.set_rows("apps", "deployments", many);
    cx.run_until_parked();

    let viewport = cx.debug_bounds("rows").expect("rows container");
    // Rows out of view are not built at all.
    let row = cx.debug_bounds("row-checkout");
    assert!(
        row.is_none_or(|row| row.bottom() > viewport.bottom()),
        "the table scrolled to a row nobody asked for: {row:?} in {viewport:?}"
    );
}

#[gpui_kit::test]
async fn arrows_work_right_after_choosing_a_context(cx: &mut TestAppContext) {
    // `open_staging` chooses the context; nothing here sets focus by hand.
    let (shell, mut cx, cluster) = common::open_staging(cx).await;

    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();

    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout"));
    assert!(reads(&cluster) > 0);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_visible_highlight_that_an_update_moves_is_followed(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let rows: Vec<Row> = (0..80)
        .map(|i| Row {
            name: format!("app-{i:02}"),
            namespace: Some("payments".into()),
            uid: format!("uid-{i:02}"),
            ..Default::default()
        })
        .collect();
    cluster.set_rows("apps", "deployments", rows.clone());
    cx.run_until_parked();
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down down");
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("app-01"));

    // The update sends the highlighted row to the bottom of the table.
    let mut moved = rows;
    let row = moved.remove(1);
    moved.push(row);
    cluster.set_rows("apps", "deployments", moved);
    cx.run_until_parked();

    let viewport = cx.debug_bounds("rows").expect("rows container");
    let row = cx.debug_bounds("row-app-01").expect("row is rendered");
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("app-01"));
    assert!(
        row.top() >= viewport.top() && row.bottom() <= viewport.bottom(),
        "row {row:?} outside {viewport:?}"
    );
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_table_the_user_scrolled_away_from_stays_put_when_rows_move(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let rows: Vec<Row> = (0..80)
        .map(|i| Row {
            name: format!("app-{i:02}"),
            namespace: Some("payments".into()),
            uid: format!("uid-{i:02}"),
            ..Default::default()
        })
        .collect();
    cluster.set_rows("apps", "deployments", rows.clone());
    cx.run_until_parked();
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down down");

    // The user wheels the table well away from the highlighted row.
    let viewport = cx.debug_bounds("rows").expect("rows container");
    cx.simulate_event(ScrollEvent {
        position: viewport.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-1500.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("row-app-01")
            .is_none_or(|r| r.bottom() < viewport.top()),
        "the wheel did not move the table"
    );

    // A new row at the top shifts the highlighted one down by one, far above the view.
    let mut moved = rows;
    moved.insert(
        0,
        Row {
            name: "app-aa".into(),
            namespace: Some("payments".into()),
            uid: "uid-aa".into(),
            ..Default::default()
        },
    );
    cluster.set_rows("apps", "deployments", moved);
    cx.run_until_parked();

    let row = cx.debug_bounds("row-app-01");
    assert!(
        row.is_none_or(|r| r.bottom() < viewport.top() || r.top() > viewport.bottom()),
        "the table jumped to a row the user could not see: {row:?}"
    );
}

#[gpui_kit::test]
async fn a_refused_link_click_leaves_focus_where_it_was(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    focus_table(&shell, &mut cx);

    // A click made from the panel as drawn, but a refresh is waiting for its
    // answer by the time it lands, so the session refuses to follow the link.
    let (origin, snapshot, (relation, target)) = shell.read_with(&cx, |s, _| {
        let session = s.session();
        let (relation, target) = panel(session)
            .expect("panel")
            .body
            .into_iter()
            .find_map(|item| match item {
                Item::Link {
                    relation, target, ..
                } => Some((relation, *target)),
                _ => None,
            })
            .expect("a link");
        (s.origin(), session.shown_detail(), (relation, target))
    });
    let _gate = cluster.hold_topology();
    shell.update(&mut cx, |shell, cx| {
        let origin = shell.origin().expect("origin");
        shell.refresh_detail(origin, cx);
    });
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.open_link(origin, snapshot, relation, target, window, cx);
    });

    assert!(
        !details_focused(&shell, &mut cx),
        "a click that navigated nowhere took the keys"
    );
    assert_eq!(
        detail_name(&shell, &cx).as_deref(),
        Some("checkout"),
        "nothing was followed"
    );
}

#[gpui_kit::test]
async fn cmd_r_with_the_picker_open_leaves_the_keys_working(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes(":");
    assert!(picker_open(&shell, &cx));
    let connects = cluster.connects();

    cx.simulate_keystrokes("cmd-r");
    cx.run_until_parked();
    assert!(cluster.connects() > connects, "Cmd-R retried the context");
    assert!(!picker_open(&shell, &cx));
    assert!(table_focused(&shell, &mut cx), "focus is back on the table");

    cx.simulate_keystrokes("down");
    assert!(row_highlight(&shell, &cx).is_some(), "arrows still work");
    cx.simulate_keystrokes(":");
    assert!(picker_open(&shell, &cx), "and `:` opens the picker again");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn dismissing_the_picker_from_the_sidebar_keeps_the_trail(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = at_replicaset(cx).await;
    cx.simulate_keystrokes(":");
    assert!(picker_open(&shell, &cx));

    click(&mut cx, "kind-configmaps");
    cx.run_until_parked();

    assert!(!picker_open(&shell, &cx));
    assert_eq!(
        selected(&shell, &cx),
        "replicasets",
        "the kind is unchanged"
    );
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout-7d9f"));
    assert_eq!(history(&shell, &cx), ["checkout"], "Back trail kept");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_nameless_row_ignores_enter_and_click(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cluster.set_rows(
        "apps",
        "deployments",
        vec![Row {
            name: String::new(),
            namespace: Some("payments".into()),
            uid: "d1".into(),
            ..Default::default()
        }],
    );
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let row = cx.debug_bounds("row-").unwrap();
    cx.simulate_click(row.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx), None);
    assert_eq!(reads(&cluster), 0);
}

fn numbered(n: usize) -> Vec<Row> {
    (0..n)
        .map(|i| Row {
            name: format!("app-{i:04}"),
            namespace: Some("payments".into()),
            uid: format!("uid-{i:04}"),
            ..Default::default()
        })
        .collect()
}

fn in_view(cx: &mut VisualTestContext, row: &'static str) -> bool {
    let viewport = cx.debug_bounds("rows").expect("rows container");
    cx.debug_bounds(row)
        .is_some_and(|row| row.top() >= viewport.top() && row.bottom() <= viewport.bottom())
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_large_table_builds_only_the_rows_in_view(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.set_rows("apps", "deployments", numbered(5000));
    cluster.set_rows("", "configmaps", numbered(5000));
    cx.run_until_parked();

    assert!(in_view(&mut cx, "row-app-0000"));
    assert!(cx.debug_bounds("row-app-4999").is_none(), "off screen");

    // Up with nothing highlighted goes to the last row, and shows it.
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("app-4999"));
    assert!(in_view(&mut cx, "row-app-4999"));

    // Another kind starts at its top, not where the last table was left, even
    // when its rows are in before an empty table is ever drawn.
    shell.update(&mut cx, |shell, cx| {
        let CatalogState::Ready(items) = shell.session().catalog() else {
            panic!("no catalog")
        };
        let pods = items.iter().find(|r| r.plural == "pods").expect("pods");
        assert!(shell.table_scroll().offset().y < px(0.), "scrolled down");
        shell.select(pods.clone(), cx);
        assert_eq!(shell.table_scroll().offset().y, px(0.));
    });
    click(&mut cx, "kind-configmaps");
    cx.run_until_parked();
    assert!(in_view(&mut cx, "row-app-0000"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn arrows_work_after_choosing_a_kind_in_the_sidebar(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.set_rows("", "configmaps", numbered(3));
    focus_table(&shell, &mut cx);

    click(&mut cx, "kind-configmaps");
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    cx.run_until_parked();

    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("app-0000"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn rows_stay_usable_when_only_watching_is_denied(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;

    cluster.deny_watch("apps", "deployments");
    cx.run_until_parked();

    assert!(cx.debug_bounds("stale-banner").is_some());
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("checkout"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_disconnect_before_the_first_list_does_not_drop_the_scroll(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let checkout = shell.read_with(&cx, |s, _| {
        let ListState::Ready(rows) = s.session().list() else {
            panic!("no rows")
        };
        rows.iter()
            .find(|r| r.name == "checkout")
            .expect("row")
            .clone()
    });
    let mut rows = numbered(80);
    rows[70] = checkout;
    cluster.set_rows("apps", "deployments", rows.clone());
    cx.run_until_parked();
    // To the Deployment at row 70, then on to its ReplicaSet.
    let source = shell.read_with(&cx, |s, _| s.session().object_ref(&rows[70]).expect("ref"));
    shell.update(&mut cx, |shell, cx| {
        let origin = shell.origin().expect("origin");
        shell.open_object(origin, source, cx);
    });
    cx.run_until_parked();
    focus(&shell, &mut cx, |s| s.details_focus());
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(selected(&shell, &cx), "replicasets");

    // Back relists Deployments, and the first answer is a failure.
    cluster.disconnect_next_watch("apps", "deployments", "HTTP 503");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cluster.set_rows("apps", "deployments", rows);
    cx.run_until_parked();

    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("checkout"));
    assert!(in_view(&mut cx, "row-checkout"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_snapshot_note_is_shown_only_with_a_snapshot(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("snapshot-note").is_some(),
        "with a snapshot"
    );

    // The next read is refused, so there is no snapshot to speak of.
    cluster.forbid("apps", "deployments");
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    assert!(
        texts(&shell, &cx)[0].starts_with("Access denied"),
        "{:?}",
        texts(&shell, &cx)
    );
    assert!(cx.debug_bounds("snapshot-note").is_none());
}

#[gpui_kit::test]
async fn retry_follows_a_namespace_the_context_moved_to(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let watched = |cluster: &MockCluster| cluster.watches().last().expect("a watch").1.clone();
    assert_eq!(watched(&cluster).as_deref(), Some("payments"));

    cluster.move_namespace("orders");
    cx.simulate_keystrokes("cmd-r");
    cx.run_until_parked();

    assert_eq!(watched(&cluster).as_deref(), Some("orders"));
    let namespace = shell.read_with(&cx, |s, _| s.navigation().unwrap().scope.title());
    assert_eq!(namespace, "orders");
}

/// A chosen namespace outlives a reconnect; choosing a context starts over.
#[gpui_kit::test]
async fn retry_keeps_a_chosen_namespace(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let watched = |cluster: &MockCluster| cluster.watches().last().expect("a watch").1.clone();
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes(":");
    cx.simulate_input("ns");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(watched(&cluster).as_deref(), Some("default"));

    cluster.move_namespace("orders");
    cx.simulate_keystrokes("cmd-r");
    cx.run_until_parked();
    assert_eq!(watched(&cluster).as_deref(), Some("default"));

    cx.update(|window, cx| shell.update(cx, |s, cx| s.choose_context(0, window, cx)));
    cx.run_until_parked();
    assert_eq!(watched(&cluster).as_deref(), Some("orders"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn an_open_panel_stays_inside_a_narrow_window(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = common::open_staging(cx).await;
    cx.simulate_resize(gpui_kit::size(px(600.), px(600.)));
    cx.run_until_parked();
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();

    let details = cx.debug_bounds("details").expect("details");
    assert!(details.right() <= px(600.), "{details:?} leaves the window");
    // And the table, where the keys go back to, is not squeezed away.
    let table = cx.debug_bounds("resource-table").expect("table");
    assert!(table.size.width >= px(100.), "{table:?}");
}

/// The rollout case: the highlighted object is replaced while being read.
#[gpui_kit::test]
async fn arrows_continue_from_where_a_removed_row_was(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    let show = |cx: &mut VisualTestContext, names: &[&str]| {
        let rows = names
            .iter()
            .map(|name| Row {
                name: (*name).into(),
                namespace: Some("payments".into()),
                uid: format!("uid-{name}"),
                ..Default::default()
            })
            .collect();
        cluster.set_rows("apps", "deployments", rows);
        cx.run_until_parked();
    };
    show(&mut cx, &["a", "b", "c", "d", "e"]);
    cx.simulate_keystrokes("down down down");

    show(&mut cx, &["a", "b", "d", "e"]);
    assert_eq!(row_highlight(&shell, &cx), None);
    // The place survives further draws without the row.
    show(&mut cx, &["a", "b", "d", "e", "f"]);
    cx.simulate_keystrokes("down");
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("d"));

    show(&mut cx, &["a", "b", "e", "f"]);
    cx.simulate_keystrokes("up");
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("b"));

    // The last row: there is nothing below, so Down takes the new last one.
    cx.simulate_keystrokes("down down");
    show(&mut cx, &["a", "b", "e"]);
    cx.simulate_keystrokes("down");
    assert_eq!(row_highlight(&shell, &cx).as_deref(), Some("e"));
}

#[gpui_kit::test]
async fn an_absent_optional_configmap_is_named_as_optional(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_replicaset(cx).await;
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let mut pod = shell.read_with(&cx, |s, _| match s.session().detail() {
        Some(DetailState::Ready { snapshot, .. }) => snapshot.source.clone(),
        other => panic!("{other:?}"),
    });
    let facts = pod.pod.as_mut().expect("a Pod has its spec facts");
    facts.optional_config_maps.insert("checkout-config".into());
    cluster.set_facts(Kind::Pod, vec![pod]);
    cluster.set_facts(Kind::ConfigMap, vec![]);
    cx.simulate_keystrokes("r");
    cx.run_until_parked();

    let shown = texts(&shell, &cx);
    assert!(
        shown.contains(&"Optional: checkout-config does not exist".to_string()),
        "{shown:?}"
    );
    assert!(!shown.iter().any(|text| text.starts_with("Missing:")));
}

/// Nothing else takes Tab, so it cannot carry the keys where they are lost.
#[gpui_kit::test]
async fn tab_keeps_the_keys_on_the_table_when_no_panel_is_open(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;

    cx.simulate_keystrokes("tab");
    assert!(table_focused(&shell, &mut cx));
    cx.simulate_keystrokes("shift-tab down");

    assert!(row_highlight(&shell, &cx).is_some());
}

#[gpui_kit::test]
async fn tab_reaches_the_details_panel_from_the_table(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(details_focused(&shell, &mut cx));

    cx.simulate_keystrokes("shift-tab");
    assert!(table_focused(&shell, &mut cx));
    cx.simulate_keystrokes("tab");
    assert!(details_focused(&shell, &mut cx));
}

#[gpui_kit::test]
async fn tab_keeps_the_keys_on_the_context_selector(cx: &mut TestAppContext) {
    let (contexts, connector) = kybernetra_cluster::mock::demo();
    let (shell, mut cx) = common::open_with(cx, contexts, std::sync::Arc::new(connector)).await;

    cx.simulate_keystrokes("tab down");

    assert_eq!(
        shell.read_with(&cx, |s, _| s.highlighted_context()),
        Some(1)
    );
}

/// The fills painted over `selector`, bottom first. GPUI paints a left border
/// as a second fill, clipped to the edge.
fn fills(cx: &mut VisualTestContext, selector: &'static str) -> Vec<Background> {
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.update(|window, _| {
        let area = bounds.scale(window.scale_factor());
        let quads = window.painted_quads().into_iter();
        quads
            .filter(|quad| quad.bounds == area)
            .map(|quad| quad.background)
            .collect()
    })
}

/// The table and the panel each keep a highlight; only one has the keys.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn only_the_side_with_the_keys_has_the_accented_highlight(cx: &mut TestAppContext) {
    let (_shell, mut cx) = common::open_shell(cx).await;
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    let (active, edge, muted) = cx.update(|_, cx| {
        let theme = cx.theme();
        (
            kybernetra_app::theme::selected(cx),
            theme.list_active_border,
            theme.muted,
        )
    });
    let accented = vec![Background::from(active), Background::from(edge)];
    let faded = vec![Background::from(muted)];
    let link = "link-ReplicaSet checkout-7d9f";

    assert_eq!(fills(&mut cx, link), accented);
    assert_eq!(fills(&mut cx, "row-checkout"), faded);

    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();

    assert_eq!(fills(&mut cx, "row-checkout"), accented);
    assert_eq!(fills(&mut cx, link), faded);
}

/// Only the table and the panel act on keys, so a click on neither moves them.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_click_on_empty_sidebar_space_leaves_the_keys_on_the_panel(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();

    let sidebar = cx.debug_bounds("sidebar").expect("sidebar");
    let empty = point(sidebar.center().x, sidebar.bottom() - px(5.));
    cx.simulate_click(empty, Modifiers::none());
    cx.run_until_parked();

    assert!(details_focused(&shell, &mut cx));
}

fn window_is_open(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.is_window_active())
}

/// However many links were followed, unlike Escape.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_panel_closes_at_once(cx: &mut TestAppContext) {
    for how in ["cmd-w", "tab cmd-w", "click"] {
        let (shell, mut cx, cluster) = at_replicaset(cx).await;
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        let pod = detail_name(&shell, &cx).expect("a Pod");
        assert_eq!(history(&shell, &cx).len(), 2);
        if how == "click" {
            click(&mut cx, "details-close");
        } else {
            cx.simulate_keystrokes(how);
        }
        cx.run_until_parked();
        assert_eq!(detail_name(&shell, &cx), None, "{how}");
        assert!(history(&shell, &cx).is_empty(), "{how}");
        assert!(table_focused(&shell, &mut cx), "{how}");
        assert_eq!(selected(&shell, &cx), "pods", "{how}");
        let row = shell.read_with(&cx, |s, _| s.highlighted_row().map(|r| r.name.clone()));
        assert_eq!(row, Some(pod), "{how}");
        assert_eq!(cluster.active_requests(), 1, "{how}: only the table's");
    }
}

#[gpui_kit::test]
async fn cmd_w_without_a_panel_does_nothing(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    cx.simulate_keystrokes("down");
    let before = row_highlight(&shell, &cx);
    cx.simulate_keystrokes("cmd-w cmd-w");
    cx.run_until_parked();
    assert!(window_is_open(&mut cx));
    assert_eq!(row_highlight(&shell, &cx), before);
    // Nor do arrows open one.
    cx.simulate_keystrokes("down up");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx), None);
}

/// The relationships are from when it was opened; how it is doing is not.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_panel_shows_the_live_state(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let status = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let row = panel(s.session()).unwrap().row?;
            Some(row.health?.status)
        })
    };
    assert_eq!(status(&cx).as_deref(), Some("Available"));
    assert!(cx.debug_bounds("details-status").is_some());
    let mut rows = shell.read_with(&cx, |s, _| match s.session().list() {
        ListState::Ready(rows) => rows.clone(),
        other => panic!("{other:?}"),
    });
    rows[0].health.as_mut().unwrap().status = "Unavailable".into();
    let reads_before = reads(&cluster);
    cluster.set_rows("apps", "deployments", rows.clone());
    cx.run_until_parked();
    assert_eq!(status(&cx).as_deref(), Some("Unavailable"));
    assert_eq!(reads(&cluster), reads_before, "nothing was read for it");
    rows.remove(0);
    cluster.set_rows("apps", "deployments", rows);
    cx.run_until_parked();
    assert_eq!(status(&cx), None);
    assert!(cx.debug_bounds("details-status").is_none());
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_long_trail_takes_one_line(cx: &mut TestAppContext) {
    let (_shell, mut cx, _) = at_replicaset(cx).await;
    let line = cx.debug_bounds("details-trail").unwrap().size.height;
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    cx.simulate_resize(gpui_kit::size(px(800.), px(600.)));
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let trail = cx.debug_bounds("details-trail").unwrap();
    assert_eq!(trail.size.height, line);
    assert!(trail.right() <= cx.debug_bounds("details").unwrap().right());
}

/// Bad news must not look like "Loading…".
#[gpui_kit::test]
async fn notes_in_the_panel_have_a_level(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let notes = |cx: &VisualTestContext| -> Vec<(Level, String)> {
        let body = shell.read_with(cx, |s, _| panel(s.session()).unwrap().body);
        body.into_iter()
            .filter_map(|item| match item {
                Item::Note(level, text) => Some((level, text)),
                _ => None,
            })
            .collect()
    };
    let gate = cluster.hold_topology();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(notes(&cx)[0].0, Level::Neutral, "loading");
    gate.release();
    cluster.set_rows("apps", "deployments", vec![]);
    cx.run_until_parked();
    let gone = notes(&cx);
    assert_eq!(gone[0].0, Level::Warning, "{gone:?}");
    let refused = body(&DetailState::Failed(
        shell.read_with(&cx, |s, _| s.session().detail().unwrap().source().clone()),
        TopologyError::Failure(Failure::Forbidden("cannot get it".into())),
    ));
    assert!(matches!(&refused[0], Item::Note(Level::Bad, _)));
}

/// Kubernetes allows 253 characters.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_very_long_name_leaves_room_for_the_relationships(cx: &mut TestAppContext) {
    let (_shell, mut cx, cluster) = common::open_staging(cx).await;
    cx.simulate_resize(gpui_kit::size(px(800.), px(600.)));
    cluster.set_rows(
        "apps",
        "deployments",
        vec![Row {
            name: "n".repeat(253),
            namespace: Some("payments".into()),
            uid: "u".into(),
            ..Default::default()
        }],
    );
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let items = cx.debug_bounds("details-items").unwrap();
    assert!(items.size.height >= px(160.), "{items:?}");
}

// ---- volume claims ---------------------------------------------------------

const LEDGER_POD_UID: &str = "ledger-5c4b-fghij.pods.core";
const LEDGER_CLAIM_UID: &str = "ledger-data.persistentvolumeclaims.core";

fn claim_evidence(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |s, _| {
        panel(s.session())
            .expect("panel")
            .body
            .into_iter()
            .find_map(|item| match item {
                Item::Link {
                    target, evidence, ..
                } if target.name == "ledger-data" => Some(evidence),
                _ => None,
            })
            .expect("claim link")
    })
}

#[gpui_kit::test]
async fn a_pod_shows_its_claims_and_leads_to_their_events(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let resource = catalog_resource(&shell, &cx, "persistentvolumeclaims");
    cluster.set_others(vec![claim_facts(
        resource,
        "ledger-data",
        LEDGER_CLAIM_UID,
        "Pending",
    )]);
    cluster.set_events(LEDGER_CLAIM_UID, vec![event("e", "ProvisioningFailed")]);
    open_pod_named(&shell, &mut cx, "ledger-5c4b-fghij");

    let body = texts(&shell, &cx);
    assert!(
        body.contains(&"Uses PersistentVolumeClaims".to_string()),
        "{body:?}"
    );
    assert!(
        body.contains(&"link PersistentVolumeClaim ledger-data".to_string()),
        "{body:?}"
    );
    assert_eq!(
        claim_evidence(&shell, &cx),
        "Pending, used at /var/lib/ledger"
    );

    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("ledger-data"));
    assert_eq!(selected(&shell, &cx), "persistentvolumeclaims");
    let body = texts(&shell, &cx);
    assert!(
        body.contains(&"Warning: ProvisioningFailed".to_string()),
        "{body:?}"
    );

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(
        detail_name(&shell, &cx).as_deref(),
        Some("ledger-5c4b-fghij")
    );
    assert_eq!(link_highlight(&shell, &cx).as_deref(), Some("ledger-data"));
}

#[gpui_kit::test]
async fn a_failed_mount_is_told_by_the_pods_events(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.set_events(LEDGER_POD_UID, vec![event("e", "FailedMount")]);
    open_pod_named(&shell, &mut cx, "ledger-5c4b-fghij");

    let body = texts(&shell, &cx);
    assert!(
        body.contains(&"Warning: FailedMount".to_string()),
        "{body:?}"
    );
    assert!(
        body.contains(&"link PersistentVolumeClaim ledger-data".to_string()),
        "{body:?}"
    );
    assert_eq!(
        claim_evidence(&shell, &cx),
        "Bound, used at /var/lib/ledger"
    );
}

#[gpui_kit::test]
async fn refused_claims_and_refused_events_hide_nothing_else(cx: &mut TestAppContext) {
    {
        let (shell, mut cx, cluster) = common::open_staging(cx).await;
        cluster.set_events(LEDGER_POD_UID, vec![event("e", "FailedMount")]);
        cluster.forbid("", "persistentvolumeclaims");
        open_pod_named(&shell, &mut cx, "ledger-5c4b-fghij");

        let body = texts(&shell, &cx);
        let at = body
            .iter()
            .position(|text| text == "Uses PersistentVolumeClaims")
            .expect("claims heading");
        assert_eq!(body[at + 1], "Access denied: cannot read ledger-data");
        assert!(!body.iter().any(|text| text == "No matches"));
        assert!(
            body.contains(&"Warning: FailedMount".to_string()),
            "{body:?}"
        );
    }

    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.forbid("", "events");
    open_pod_named(&shell, &mut cx, "ledger-5c4b-fghij");
    let body = texts(&shell, &cx);
    assert!(
        body.contains(&"link PersistentVolumeClaim ledger-data".to_string()),
        "{body:?}"
    );
    assert!(
        body.contains(&"Access denied: cannot list events".to_string()),
        "{body:?}"
    );
}

#[gpui_kit::test]
async fn a_claim_of_another_object_is_a_conflict(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    open_pod_named(&shell, &mut cx, "ledger-5c4b-fghij");
    let mut source = shell.read_with(&cx, |s, _| {
        let Some(DetailState::Ready { snapshot, .. }) = s.session().detail() else {
            panic!("detail not ready")
        };
        snapshot.source.clone()
    });
    let pod = source.pod.as_mut().expect("pod facts");
    pod.claims_by_volume.clear();
    pod.claims_by_volume.insert(
        "scratch".into(),
        kybernetra::topology::ClaimRef {
            name: "ledger-data".into(),
            ephemeral: true,
        },
    );
    cluster.set_facts(Kind::Pod, vec![source]);
    cx.simulate_keystrokes("r");
    cx.run_until_parked();

    let items = shell.read_with(&cx, |s, _| panel(s.session()).expect("panel").body);
    assert!(
        items.contains(&Item::Note(
            Level::Warning,
            "Conflict: ledger-data was not created for this Pod".into(),
        )),
        "{items:?}"
    );
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, Item::Link { target, .. } if target.name == "ledger-data")),
        "{items:?}"
    );
}

#[test]
fn a_transient_issue_with_a_name_says_which() {
    use kybernetra::topology::{Branch, ClaimLink, Facts, Issue, Link, Relation, Snapshot};

    let resource = |kind: &str, plural: &str| kybernetra::catalog::Resource {
        group: "".into(),
        version: "v1".into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: plural.into(),
        short_names: vec![],
        namespaced: true,
    };
    let snapshot = Snapshot {
        source: Facts {
            object: ObjectRef {
                resource: resource("Pod", "pods"),
                namespace: "payments".into(),
                name: "checkout".into(),
                uid: "p1".into(),
            },
            labels: BTreeMap::new(),
            owners: vec![],
            pod: None,
            service_selector: None,
            endpoint: None,
            claim: None,
        },
        inputs: vec![],
        events: Default::default(),
        pod_health: None,
    };
    let state = DetailState::Ready {
        snapshot: Box::new(snapshot),
        branches: vec![Branch {
            relation: Relation::Claims,
            links: vec![Link {
                target: ObjectRef {
                    resource: resource("PersistentVolumeClaim", "persistentvolumeclaims"),
                    namespace: "payments".into(),
                    name: "data-b".into(),
                    uid: "pvc-b".into(),
                },
                evidence: Evidence::Claim(ClaimLink {
                    state: "Bound".into(),
                    paths: ["/data".to_string()].into(),
                }),
            }],
            issues: vec![Issue {
                target: Some("data-a".into()),
                kind: IssueKind::Transient,
            }],
        }],
    };
    let items = body(&state);
    assert!(items.contains(&Item::Heading("Uses PersistentVolumeClaims".into())));
    assert!(items.contains(&Item::Note(
        Level::Warning,
        "Incomplete: data-a could not be read".into()
    )));
    assert!(
        items
            .iter()
            .any(|item| matches!(item, Item::Link { target, .. } if target.name == "data-b"))
    );
}

#[gpui_kit::test]
async fn a_refresh_keeps_the_claim_highlighted(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let resource = catalog_resource(&shell, &cx, "persistentvolumeclaims");
    cluster.set_others(vec![claim_facts(
        resource.clone(),
        "ledger-data",
        LEDGER_CLAIM_UID,
        "Pending",
    )]);
    open_pod_named(&shell, &mut cx, "ledger-5c4b-fghij");
    cx.simulate_keystrokes("down down");
    cx.run_until_parked();
    assert_eq!(link_highlight(&shell, &cx).as_deref(), Some("ledger-data"));

    cluster.set_others(vec![claim_facts(
        resource,
        "ledger-data",
        LEDGER_CLAIM_UID,
        "Bound",
    )]);
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    assert_eq!(link_highlight(&shell, &cx).as_deref(), Some("ledger-data"));
    assert_eq!(
        claim_evidence(&shell, &cx),
        "Bound, used at /var/lib/ledger"
    );
}

#[gpui_kit::test]
async fn retrying_the_same_namespace_keeps_the_claim_trail(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    open_pod_named(&shell, &mut cx, "ledger-5c4b-fghij");
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("ledger-data"));

    cluster.deny_watch("", "persistentvolumeclaims");
    cx.run_until_parked();
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_scope(Scope::one("payments"), window, cx)
    });
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("ledger-data"));

    let origin = shell.read_with(&cx, |shell, _| shell.origin().expect("origin"));
    shell.update(&mut cx, |shell, cx| {
        shell.back(origin, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        detail_name(&shell, &cx).as_deref(),
        Some("ledger-5c4b-fghij")
    );
    assert_eq!(link_highlight(&shell, &cx).as_deref(), Some("ledger-data"));
}

#[gpui_kit::test]
async fn a_recreated_claim_is_not_opened_by_the_old_link(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let resource = catalog_resource(&shell, &cx, "persistentvolumeclaims");
    open_pod_named(&shell, &mut cx, "ledger-5c4b-fghij");
    cluster.set_others(vec![claim_facts(
        resource,
        "ledger-data",
        "a-new-claim-uid",
        "Pending",
    )]);
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();

    let body = texts(&shell, &cx);
    assert!(
        body.first()
            .is_some_and(|text| text.starts_with("Replaced: a different object now has this name")),
        "{body:?}"
    );
    assert!(
        !body.iter().any(|text| text.contains("Pending, used at")),
        "{body:?}"
    );
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("ledger-data"));
}

// ---- events ----------------------------------------------------------------

const POD_UID: &str = "checkout-7d9f-abcde.pods.core";
const NO_EVENTS: &str = "No events. Clusters keep them only for a while, by default one hour.";

fn event(name: &str, reason: &str) -> ObjectEvent {
    ObjectEvent {
        name: name.into(),
        kind: "Warning".into(),
        reason: reason.into(),
        message: "sentinel-secret-value".into(),
        source: "kubelet".into(),
        container: Some("app".into()),
        first: Some(6_400_000_000),
        last: Some(9_700_900_000),
        count: 12,
    }
}

/// `checkout-7d9f-abcde` opened, with `events`.
async fn at_pod(
    cx: &mut TestAppContext,
    events: Vec<ObjectEvent>,
) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.set_events(POD_UID, events);
    open_pod(&shell, &mut cx);
    assert_eq!(
        shell.read_with(&cx, |s, _| s
            .session()
            .detail()
            .map(|d| d.source().uid.clone())),
        Some(POD_UID.into())
    );
    focus(&shell, &mut cx, |s| s.details_focus());
    (shell, cx, cluster)
}

#[test]
fn an_event_says_what_when_and_how_often() {
    let now = 10_000;
    let event = event("e", "BackOff");
    assert_eq!(event_title(&event), "Warning: BackOff");
    assert_eq!(
        event_facts(&event, now),
        "5m ago, 12 times over 1h, kubelet, container app"
    );
    let once = ObjectEvent {
        count: 1,
        ..event.clone()
    };
    assert_eq!(event_facts(&once, now), "5m ago, kubelet, container app");
    let timeless = ObjectEvent {
        first: None,
        last: None,
        count: 3,
        ..event.clone()
    };
    assert_eq!(
        event_facts(&timeless, now),
        "time unknown, 3 times, kubelet, container app"
    );
    let bare = ObjectEvent {
        last: Some(10_500_000_000),
        source: String::new(),
        container: None,
        ..once
    };
    assert_eq!(event_facts(&bare, now), "<1m ago");

    for (kind, reason, title) in [
        ("Warning", "", "Warning"),
        ("", "BackOff", "BackOff"),
        ("", "", "Event"),
    ] {
        let event = ObjectEvent {
            kind: kind.into(),
            reason: reason.into(),
            ..event.clone()
        };
        assert_eq!(event_title(&event), title);
    }
    assert_eq!(event_level(&event), Level::Warning);
    for kind in ["Normal", "Else"] {
        let kind = kind.into();
        let event = ObjectEvent {
            kind,
            ..event.clone()
        };
        assert_eq!(event_level(&event), Level::Neutral);
    }
}

/// The snapshot on screen with other `events`.
fn with_events(shell: &Entity<Shell>, cx: &VisualTestContext, events: Events) -> DetailState {
    shell.read_with(cx, |s, _| {
        let Some(DetailState::Ready { snapshot, .. }) = s.session().detail() else {
            panic!("not ready")
        };
        let snapshot = Snapshot {
            events,
            ..(**snapshot).clone()
        };
        let branches = resolve(&snapshot);
        DetailState::Ready {
            snapshot: Box::new(snapshot),
            branches,
        }
    })
}

#[gpui_kit::test]
async fn events_follow_the_relationships(cx: &mut TestAppContext) {
    let (shell, cx, _) = at_pod(cx, vec![]).await;
    let without = with_events(&shell, &cx, Events::default());
    let mut events = Events::default();
    events.add(vec![event("e.1", "First"), event("e.2", "Second")]);
    let with = with_events(&shell, &cx, events);
    assert_eq!(links(&with).len(), 3);
    assert_eq!(links(&with), links(&without));
    let in_order = links(&with);

    let (with, without) = (body(&with), body(&without));
    let heading = Item::Heading("Events".into());
    let start = with.iter().position(|item| *item == heading).unwrap();
    let shown = with.iter().filter_map(|item| match item {
        Item::Link {
            relation, target, ..
        } => Some((*relation, (**target).clone())),
        _ => None,
    });
    assert_eq!(in_order, shown.collect::<Vec<_>>());
    assert_eq!(with[..start], without[..start], "links stay where they are");
    assert_eq!(with[start], Item::Heading("Events".into()));
    let names: Vec<_> = with[start + 1..]
        .iter()
        .map_while(|item| match item {
            Item::Event(event) => Some(event.name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(names, ["e.2", "e.1"]);
}

#[gpui_kit::test]
async fn refused_failed_and_no_events_differ(cx: &mut TestAppContext) {
    let (shell, cx, _) = at_pod(cx, vec![]).await;
    let notes = |events: Events| -> Vec<(Level, String)> {
        let items = body(&with_events(&shell, &cx, events));
        let heading = Item::Heading("Events".into());
        let start = items.iter().position(|i| *i == heading).unwrap();
        items[start..]
            .iter()
            .take_while(|item| **item != Item::Heading("Labels".into()))
            .filter_map(|item| match item {
                Item::Note(level, text) => Some((*level, text.clone())),
                _ => None,
            })
            .collect()
    };
    let read = |count: usize, issue| Events {
        newest: vec![event("e", "BackOff"); count],
        older: 0,
        issue,
    };
    let texts = [
        (None, Level::Neutral, NO_EVENTS),
        (
            Some(IssueKind::Forbidden),
            Level::Bad,
            "Access denied: cannot list events",
        ),
        (
            Some(IssueKind::UnavailableKind),
            Level::Neutral,
            "Unavailable: this cluster does not serve events",
        ),
        (
            Some(IssueKind::Transient),
            Level::Warning,
            "Incomplete: some events could not be read",
        ),
    ];
    for (issue, level, text) in texts {
        assert_eq!(notes(read(0, issue)), [(level, text.to_string())]);
    }
    let partial = notes(read(1, Some(IssueKind::Transient)));
    assert_eq!(partial.len(), 1);
    assert!(partial[0].1.starts_with("Incomplete"), "{partial:?}");
    assert!(notes(read(1, None)).is_empty());
    for (older, text) in [
        (1, "1 older event is not shown"),
        (3, "3 older events are not shown"),
    ] {
        let events = Events {
            older,
            ..read(1, None)
        };
        assert_eq!(notes(events), [(Level::Neutral, text.to_string())]);
    }
}

#[gpui_kit::test]
async fn refused_events_keep_the_links_on_screen(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_pod(cx, vec![event("e", "BackOff")]).await;
    // The one text under Events, and all the others.
    let split = |mut texts: Vec<String>| {
        let events = texts.iter().position(|text| text == "Events").unwrap();
        (texts.remove(events + 1), texts)
    };
    let (event, before) = split(texts(&shell, &cx));
    assert_eq!(event, "Warning: BackOff");

    cluster.forbid("", "events");
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    let (refused, after) = split(texts(&shell, &cx));
    assert_eq!(refused, "Access denied: cannot list events");
    assert_eq!(after, before);
    assert_eq!(after.iter().filter(|t| t.starts_with("link ")).count(), 3);
    cx.simulate_keystrokes("down");
    assert_eq!(
        link_highlight(&shell, &cx).as_deref(),
        Some("checkout-config")
    );
}

#[gpui_kit::test]
async fn debug_of_the_panel_hides_messages(cx: &mut TestAppContext) {
    let (shell, cx, _) = at_pod(cx, vec![event("e", "BackOff")]).await;
    let text = shell.read_with(&cx, |s, _| format!("{:?}", panel(s.session())));
    assert!(text.contains("BackOff"), "{text}");
    assert!(!text.contains("sentinel"), "{text}");

    let stopped = ContainerState {
        last: Some(Ended {
            message: Quoted("sentinel-secret-value".into()),
            ..killed("OOMKilled")
        }),
        ..container("app", Now::Unknown)
    };
    let state = PodState {
        containers: vec![stopped],
        ..Default::default()
    };
    let text = format!("{:?}", body(&with_state(&shell, &cx, Some(state))));
    assert!(text.contains("OOMKilled"), "{text}");
    assert!(!text.contains("sentinel"), "{text}");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_long_message_stays_in_a_narrow_panel(cx: &mut TestAppContext) {
    let long = ObjectEvent {
        message: "x".repeat(1024),
        ..event("long", "Unhealthy")
    };
    let (_shell, mut cx, _) = at_pod(cx, vec![long]).await;
    cx.simulate_resize(gpui_kit::size(px(640.), px(480.)));
    cx.run_until_parked();
    let row = cx.debug_bounds("event-long").expect("the event is drawn");
    let details = cx.debug_bounds("details").unwrap();
    assert!(row.size.height > px(100.), "{row:?}");
    assert!(row.right() <= details.right(), "{row:?} {details:?}");
    let message = cx.debug_bounds("event-message-long").unwrap();
    assert!(
        message.right() <= details.right(),
        "{message:?} {details:?}"
    );
}

fn details_offset(shell: &Entity<Shell>, cx: &VisualTestContext) -> gpui_kit::Pixels {
    shell.read_with(cx, |s, _| s.details_scroll().offset().y)
}

fn offers_scrolling(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    let keys = cx.update(|window, cx| shell.read(cx).key_bar(window, cx));
    keys.iter().any(|(_, text)| *text == "Scroll")
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn page_keys_reach_the_last_event(cx: &mut TestAppContext) {
    let events = (0..50).map(|i| ObjectEvent {
        last: Some(i),
        ..event(&format!("e.{i:02}"), "BackOff")
    });
    let (shell, mut cx, _) = at_pod(cx, events.collect()).await;
    cx.simulate_resize(gpui_kit::size(px(640.), px(480.)));
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    let link = link_highlight(&shell, &cx);
    assert!(link.is_some());
    assert!(offers_scrolling(&shell, &mut cx));
    let list = cx.debug_bounds("details-items").unwrap();
    assert!(
        list.size.height >= px(80.),
        "no room to read an event: {list:?}"
    );
    let below = |cx: &mut VisualTestContext| {
        let list = cx.debug_bounds("details-items").unwrap();
        cx.debug_bounds("event-e.00").unwrap().bottom() > list.bottom()
    };
    assert!(below(&mut cx), "the last one starts out of view");

    let mut pages = 0;
    while below(&mut cx) && pages < 100 {
        cx.simulate_keystrokes("pagedown");
        cx.run_until_parked();
        pages += 1;
    }
    assert!(pages > 1 && !below(&mut cx), "{pages} pages");
    // Labels follow the events.
    let mut end = px(f32::MAX);
    for _ in 0..100 {
        if details_offset(&shell, &cx) == end {
            break;
        }
        end = details_offset(&shell, &cx);
        cx.simulate_keystrokes("pagedown");
        cx.run_until_parked();
    }
    cx.simulate_keystrokes("pagedown");
    cx.run_until_parked();
    assert_eq!(details_offset(&shell, &cx), end, "it stops at the end");
    assert_eq!(link_highlight(&shell, &cx), link);

    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("pageup");
    cx.run_until_parked();
    assert_eq!(details_offset(&shell, &cx), end, "the table has the keys");

    focus(&shell, &mut cx, |s| s.details_focus());
    // More than came down: that began at the link, below the state of the Pod.
    for _ in 0..100 {
        if details_offset(&shell, &cx) == px(0.) {
            break;
        }
        cx.simulate_keystrokes("pageup");
        cx.run_until_parked();
    }
    assert_eq!(details_offset(&shell, &cx), px(0.));
}

#[gpui_kit::test]
async fn a_panel_that_fits_offers_no_scrolling(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = at_pod(cx, vec![]).await;
    cx.simulate_resize(gpui_kit::size(px(1200.), px(2400.)));
    cx.run_until_parked();
    assert!(!offers_scrolling(&shell, &mut cx));
}

// ---- the state of a Pod ----------------------------------------------------

const AT: i64 = 10_000;

fn condition(kind: &str, status: &str) -> Condition {
    Condition {
        kind: kind.into(),
        status: status.into(),
        reason: String::new(),
        message: Quoted::default(),
        since: None,
    }
}

fn container(name: &str, now: Now) -> ContainerState {
    ContainerState {
        name: name.into(),
        kind: ContainerKind::Regular,
        sidecar: false,
        ready: false,
        restarts: 0,
        now,
        last: None,
        image: String::new(),
        image_id: String::new(),
        resources: Default::default(),
    }
}

/// Killed two minutes ago after 40 s.
fn killed(reason: &str) -> Ended {
    Ended {
        reason: reason.into(),
        message: Quoted::default(),
        exit_code: Some(137),
        signal: None,
        started: Some(AT - 160),
        finished: Some(AT - 120),
    }
}

fn waiting(reason: &str) -> Now {
    Now::Waiting {
        reason: reason.into(),
        message: Quoted::default(),
    }
}

/// The title, and then each line; a message stands in quotes.
fn said(item: &StateItem) -> Vec<String> {
    let lines = state_lines(item, AT).into_iter().map(|line| match line {
        Line::Facts(text) => text,
        Line::Message(text) => format!("{text:?}"),
    });
    [state_title(item)].into_iter().chain(lines).collect()
}

fn of_condition(condition: &Condition) -> StateItem {
    StateItem::Condition(condition.clone())
}

fn of_container(container: &ContainerState) -> StateItem {
    StateItem::Container(container.clone())
}

#[test]
fn a_condition_says_what_why_and_since_when() {
    let full = Condition {
        reason: "Unschedulable".into(),
        message: Quoted("0/3 nodes are available".into()),
        since: Some(9_700),
        ..condition("PodScheduled", "False")
    };
    let title = "PodScheduled: False";
    assert_eq!(
        said(&of_condition(&full)),
        [
            title,
            "Unschedulable, since 5m ago",
            "\"0/3 nodes are available\""
        ]
    );
    let bare = Condition {
        message: Quoted::default(),
        ..full
    };
    let unexplained = Condition {
        reason: String::new(),
        ..bare.clone()
    };
    assert_eq!(said(&of_condition(&unexplained)), [title, "since 5m ago"]);
    let undated = Condition {
        since: None,
        ..bare
    };
    assert_eq!(said(&of_condition(&undated)), [title, "Unschedulable"]);
    let neither = condition("PodScheduled", "False");
    assert_eq!(said(&of_condition(&neither)), [title]);
}

#[test]
fn a_container_says_how_it_is_and_why_it_stopped() {
    let ended = |reason: &str, exit_code, signal| {
        Now::Ended(Ended {
            exit_code,
            signal,
            started: None,
            finished: None,
            ..killed(reason)
        })
    };
    let running = Now::Running { since: Some(9_700) };
    for (now, expected) in [
        (Now::NotStarted, vec!["app: Not started"]),
        (Now::Unknown, vec!["app: State unknown"]),
        (waiting(""), vec!["app: Waiting"]),
        (waiting("CrashLoopBackOff"), vec!["app: CrashLoopBackOff"]),
        (
            running.clone(),
            vec!["app: Running", "not ready, since 5m ago"],
        ),
        (
            ended("OOMKilled", Some(137), Some(9)),
            vec!["app: OOMKilled", "Stopped: exit code 137, signal 9"],
        ),
        (
            ended("", Some(137), Some(9)),
            vec!["app: Signal 9", "Stopped: exit code 137, signal 9"],
        ),
        (
            ended("", Some(1), None),
            vec!["app: Exit code 1", "Stopped: exit code 1"],
        ),
        (
            ended("", None, None),
            vec!["app: Stopped", "Stopped: exit code unknown"],
        ),
    ] {
        assert_eq!(said(&of_container(&container("app", now))), expected);
    }

    for (kind, sidecar, restarts, facts) in [
        (ContainerKind::Regular, false, 0, "not ready, since 5m ago"),
        (
            ContainerKind::Regular,
            false,
            1,
            "not ready, since 5m ago, 1 restart",
        ),
        (ContainerKind::Init, false, 0, "init, since 5m ago"),
        (
            ContainerKind::Init,
            true,
            14,
            "sidecar, not ready, since 5m ago, 14 restarts",
        ),
        (
            ContainerKind::Ephemeral,
            false,
            0,
            "ephemeral, since 5m ago",
        ),
    ] {
        let container = ContainerState {
            kind,
            sidecar,
            restarts,
            ..container("app", running.clone())
        };
        assert_eq!(said(&of_container(&container))[1], facts);
    }
    let ready = ContainerState {
        ready: true,
        ..container("app", running)
    };
    assert_eq!(said(&of_container(&ready))[1], "since 5m ago");

    let crashing = ContainerState {
        restarts: 14,
        last: Some(Ended {
            message: Quoted("panic".into()),
            ..killed("OOMKilled")
        }),
        ..container(
            "app",
            Now::Waiting {
                reason: "CrashLoopBackOff".into(),
                message: Quoted("back-off 5m0s".into()),
            },
        )
    };
    assert_eq!(
        said(&of_container(&crashing)),
        [
            "app: CrashLoopBackOff",
            "14 restarts",
            "\"back-off 5m0s\"",
            "Last stopped: OOMKilled, exit code 137, 2m ago, ran for <1m",
            "\"panic\"",
        ]
    );
    let unknown = |reason: &str| Ended {
        exit_code: None,
        started: None,
        ..killed(reason)
    };
    let twice = ContainerState {
        last: Some(unknown("OOMKilled")),
        ..container("app", Now::Ended(unknown("Error")))
    };
    assert_eq!(
        said(&of_container(&twice)),
        [
            "app: Error",
            "Stopped: exit code unknown, 2m ago",
            "Last stopped: OOMKilled, exit code unknown, 2m ago",
        ]
    );
    assert_eq!(
        state_level(&of_container(&twice), "Running"),
        Level::Warning
    );
}

#[test]
fn an_unknown_state_still_says_why_it_last_stopped() {
    let app = of_container(&ContainerState {
        restarts: 3,
        last: Some(killed("Error")),
        ..container("app", Now::Unknown)
    });
    assert_eq!(
        said(&app),
        [
            "app: State unknown",
            "3 restarts",
            "Last stopped: Error, exit code 137, 2m ago, ran for <1m",
        ]
    );
    assert_eq!(state_level(&app, "Running"), Level::Neutral);
}

#[test]
fn levels_of_a_pod_that_failed_and_one_that_finished() {
    use Level::{Bad, Good, Neutral, Warning};
    for kind in [
        "PodScheduled",
        "Initialized",
        "ContainersReady",
        "Ready",
        "PodReadyToStartContainers",
    ] {
        for (status, level) in [("True", Good), ("False", Warning), ("Unknown", Warning)] {
            assert_eq!(
                state_level(&of_condition(&condition(kind, status)), "Running"),
                level
            );
        }
        let finished = Condition {
            reason: "PodCompleted".into(),
            ..condition(kind, "False")
        };
        assert_eq!(state_level(&of_condition(&finished), "Running"), Neutral);
    }
    for (kind, status, level) in [
        ("DisruptionTarget", "True", Warning),
        ("DisruptionTarget", "False", Neutral),
        ("example.com/gate", "False", Neutral),
        ("example.com/gate", "True", Neutral),
    ] {
        assert_eq!(
            state_level(&of_condition(&condition(kind, status)), "Running"),
            level
        );
    }

    let ended = |exit_code| {
        Now::Ended(Ended {
            exit_code,
            ..killed("Error")
        })
    };
    let running = Now::Running { since: None };
    for (now, level) in [
        (Now::NotStarted, Neutral),
        (Now::Unknown, Neutral),
        (waiting(""), Neutral),
        (waiting("ContainerCreating"), Neutral),
        (waiting("PodInitializing"), Neutral),
        (waiting("ImagePullBackOff"), Bad),
        (running.clone(), Warning),
        (ended(Some(0)), Neutral),
        (ended(Some(1)), Bad),
        (ended(None), Warning),
    ] {
        assert_eq!(
            state_level(&of_container(&container("app", now)), "Running"),
            level
        );
    }
    for (kind, sidecar, ready, level) in [
        (ContainerKind::Regular, false, true, Good),
        (ContainerKind::Init, true, true, Good),
        (ContainerKind::Init, true, false, Warning),
        (ContainerKind::Init, false, false, Neutral),
        (ContainerKind::Ephemeral, false, false, Neutral),
    ] {
        let container = ContainerState {
            kind,
            sidecar,
            ready,
            ..container("app", running.clone())
        };
        assert_eq!(state_level(&of_container(&container), "Running"), level);
    }
}

/// The snapshot on screen, of a Pod in this `state`.
fn with_state(
    shell: &Entity<Shell>,
    cx: &VisualTestContext,
    state: Option<PodState>,
) -> DetailState {
    let DetailState::Ready {
        mut snapshot,
        branches,
    } = with_events(shell, cx, Events::default())
    else {
        unreachable!()
    };
    snapshot.source.pod.as_mut().expect("a Pod").state = state;
    DetailState::Ready { snapshot, branches }
}

#[gpui_kit::test]
async fn a_pod_reason_may_be_missing_or_unknown(cx: &mut TestAppContext) {
    let (shell, cx, _) = at_pod(cx, vec![]).await;
    let first = |phase: &str, reason: &str, message: &str| {
        let state = PodState {
            phase: phase.into(),
            reason: reason.into(),
            message: Quoted(message.into()),
            ..Default::default()
        };
        match body(&with_state(&shell, &cx, Some(state))).remove(0) {
            Item::State(level, item) => Some((said(&item), level)),
            Item::Heading(_) => None,
            other => panic!("{other:?}"),
        }
    };
    let said = |lines: &[&str], level| {
        let lines = lines.iter().map(|line| line.to_string());
        Some((lines.collect::<Vec<_>>(), level))
    };
    assert_eq!(first("Running", "", ""), None);
    assert_eq!(
        first("Running", "", "low"),
        said(&["Pod status", "\"low\""], Level::Neutral)
    );
    assert_eq!(
        first("Running", "Other", ""),
        said(&["Other"], Level::Neutral)
    );
    assert_eq!(first("Failed", "Other", ""), said(&["Other"], Level::Bad));
    for phase in ["Failed", "Running"] {
        assert_eq!(
            first(phase, "Evicted", "low"),
            said(&["Evicted", "\"low\""], Level::Bad)
        );
    }
}

#[gpui_kit::test]
async fn the_state_comes_before_the_links(cx: &mut TestAppContext) {
    let (shell, cx, _) = at_pod(cx, vec![]).await;
    let evicted = with_state(
        &shell,
        &cx,
        Some(PodState {
            phase: "Failed".into(),
            reason: "Evicted".into(),
            conditions: vec![condition("Ready", "False")],
            containers: vec![container("app", Now::Unknown)],
            ..Default::default()
        }),
    );
    let titles: Vec<_> = body(&evicted)
        .iter()
        .take(6)
        .map(|item| match item {
            Item::Heading(text) => text.clone(),
            Item::State(_, item) => state_title(item),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        titles,
        [
            "Evicted",
            "Conditions",
            "Ready: False",
            "Containers",
            "app: State unknown",
            "Mounts ConfigMaps"
        ]
    );
    assert_eq!(links(&evicted), links(&with_state(&shell, &cx, None)));
    assert_eq!(links(&evicted).len(), 3);
}

#[gpui_kit::test]
async fn a_pod_without_a_state_says_so(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = at_pod(cx, vec![]).await;
    let items = body(&with_state(&shell, &cx, None));
    let text = "Incomplete: the state of this Pod could not be read";
    assert_eq!(items[0], Item::Note(Level::Warning, text.into()));
    assert_eq!(items[1], Item::Heading("Mounts ConfigMaps".into()));

    let items = body(&with_state(&shell, &cx, Some(PodState::default())));
    assert_eq!(items[0], Item::Heading("Conditions".into()));
    let text = "No conditions reported";
    assert_eq!(items[1], Item::Note(Level::Neutral, text.into()));

    focus_table(&shell, &mut cx);
    shell.update(&mut cx, |shell, cx| {
        let CatalogState::Ready(items) = shell.session().catalog() else {
            panic!("catalog not ready")
        };
        let found = items.iter().find(|r| r.plural == "deployments");
        let deployments = found.unwrap().clone();
        shell.select(deployments, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let texts = texts(&shell, &cx);
    assert_eq!(texts[0], "Pod health");
    assert!(texts.iter().any(|text| text == "Owns ReplicaSets"));
}

/// Gives the opened Pod this `state` the next time it is read.
fn set_state(
    shell: &Entity<Shell>,
    cx: &VisualTestContext,
    cluster: &MockCluster,
    state: PodState,
) {
    let DetailState::Ready { snapshot, .. } = with_state(shell, cx, Some(state)) else {
        unreachable!()
    };
    cluster.set_facts(Kind::Pod, vec![snapshot.source]);
}

/// Ten containers that each say a lot, in a small window.
async fn at_long_pod(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    let (shell, mut cx, cluster) = at_pod(cx, vec![]).await;
    let containers = (0..10).map(|ix| ContainerState {
        last: Some(Ended {
            message: Quoted("x".repeat(1024)),
            ..killed("Error")
        }),
        ..container(&format!("c{ix}"), waiting("CrashLoopBackOff"))
    });
    let state = PodState {
        containers: containers.collect(),
        ..Default::default()
    };
    set_state(&shell, &cx, &cluster, state);
    cx.simulate_resize(gpui_kit::size(px(640.), px(480.)));
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    (shell, cx)
}

/// Whether the ConfigMap's link is wholly in view.
fn link_in_view(cx: &mut VisualTestContext) -> bool {
    let list = cx.debug_bounds("details-items").unwrap();
    let link = cx.debug_bounds("link-ConfigMap checkout-config").unwrap();
    link.top() >= list.top() && link.bottom() <= list.bottom()
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_link_below_a_long_state_can_be_reached(cx: &mut TestAppContext) {
    let (shell, mut cx) = at_long_pod(cx).await;
    let list = cx.debug_bounds("details-items").unwrap();
    let link = cx.debug_bounds("link-ConfigMap checkout-config").unwrap();
    assert!(link.top() > list.bottom(), "it starts out of view");
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_eq!(
        link_highlight(&shell, &cx).as_deref(),
        Some("checkout-config")
    );
    assert!(link_in_view(&mut cx));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_long_message_can_be_read_to_its_end(cx: &mut TestAppContext) {
    let (_shell, mut cx) = at_long_pod(cx).await;
    let details = cx.debug_bounds("details").unwrap();
    let mut above = px(f32::MIN);
    for ix in 0..10 {
        let row: &'static str = format!("container-c{ix}").leak();
        let message: &'static str = format!("container-message-c{ix}").leak();
        let row = cx.debug_bounds(row).unwrap();
        let message = cx.debug_bounds(message).unwrap();
        assert!(message.size.height > px(100.), "{message:?}");
        assert!(message.top() >= row.top() && message.bottom() <= row.bottom());
        assert!(message.left() >= details.left() && message.right() <= details.right());
        assert!(row.top() >= above, "over the one before it");
        above = row.bottom();
    }
    let below = |cx: &mut VisualTestContext| {
        let list = cx.debug_bounds("details-items").unwrap();
        cx.debug_bounds("container-message-c9").unwrap().bottom() > list.bottom()
    };
    assert!(below(&mut cx));
    let mut pages = 0;
    while below(&mut cx) && pages < 100 {
        cx.simulate_keystrokes("pagedown");
        cx.run_until_parked();
        pages += 1;
    }
    assert!(!below(&mut cx), "{pages} pages");
}

#[gpui_kit::test]
async fn refresh_reads_the_state_again(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_pod(cx, vec![]).await;
    let of = |now| PodState {
        containers: vec![container("app", now)],
        ..Default::default()
    };
    let has = |shell: &Entity<Shell>, cx: &VisualTestContext, title: &str| {
        texts(shell, cx).iter().any(|text| text == title)
    };
    set_state(&shell, &cx, &cluster, of(waiting("CrashLoopBackOff")));
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    assert!(has(&shell, &cx, "app: CrashLoopBackOff"));

    set_state(&shell, &cx, &cluster, of(Now::Running { since: None }));
    assert!(has(&shell, &cx, "app: CrashLoopBackOff"), "a snapshot");
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    assert!(has(&shell, &cx, "app: Running"));
    assert!(!has(&shell, &cx, "app: CrashLoopBackOff"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn refresh_keeps_the_link_when_the_list_above_it_grows(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_pod(cx, vec![]).await;
    cx.simulate_resize(gpui_kit::size(px(640.), px(480.)));
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    let highlighted = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, _| s.highlighted_link().map(|l| l.uid.clone()))
    };
    let link = highlighted(&cx).expect("a link");
    assert!(link_in_view(&mut cx));

    let state = |conditions: usize| PodState {
        conditions: (0..conditions)
            .map(|ix| Condition {
                message: Quoted("x".repeat(1024)),
                ..condition(&format!("Gate{ix}"), "False")
            })
            .collect(),
        ..Default::default()
    };
    for conditions in [6, 0] {
        set_state(&shell, &cx, &cluster, state(conditions));
        cx.simulate_keystrokes("r");
        cx.run_until_parked();
        assert_eq!(highlighted(&cx).as_ref(), Some(&link));
        assert!(link_in_view(&mut cx), "{conditions} conditions");
    }
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let opened = shell.read_with(&cx, |s, _| {
        s.session().detail().map(|d| d.source().uid.clone())
    });
    assert_eq!(opened, Some(link));
}

/// The kubelet stops the sandbox of a finished Pod, and the sidecars with it.
#[test]
fn a_pod_that_succeeded_needs_no_attention() {
    let sandbox = of_condition(&condition("PodReadyToStartContainers", "False"));
    assert_eq!(state_level(&sandbox, "Running"), Level::Warning);
    assert_eq!(state_level(&sandbox, "Succeeded"), Level::Neutral);
    let scheduled = of_condition(&condition("PodScheduled", "True"));
    assert_eq!(state_level(&scheduled, "Succeeded"), Level::Good);

    let stopped = |kind, sidecar, exit_code| {
        let ended = Ended {
            exit_code,
            ..killed("Error")
        };
        of_container(&ContainerState {
            kind,
            sidecar,
            ..container("proxy", Now::Ended(ended))
        })
    };
    let sidecar = |exit_code| stopped(ContainerKind::Init, true, exit_code);
    assert_eq!(state_level(&sidecar(Some(143)), "Failed"), Level::Bad);
    assert_eq!(
        state_level(&sidecar(Some(143)), "Succeeded"),
        Level::Neutral
    );
    assert_eq!(state_level(&sidecar(None), "Succeeded"), Level::Warning);

    // Nothing stops the others from outside, so theirs is a failure of their own.
    for kind in [
        ContainerKind::Ephemeral,
        ContainerKind::Regular,
        ContainerKind::Init,
    ] {
        let failed = stopped(kind, false, Some(1));
        assert_eq!(state_level(&failed, "Succeeded"), Level::Bad, "{kind:?}");
        let done = stopped(kind, false, Some(0));
        assert_eq!(state_level(&done, "Succeeded"), Level::Neutral, "{kind:?}");
    }
}

// ---- what a Pod was given ----------------------------------------------------

fn amounts(of: &[(&str, &str)]) -> BTreeMap<String, String> {
    let amounts = of.iter().map(|(k, v)| (k.to_string(), v.to_string()));
    amounts.collect()
}

#[test]
fn a_container_says_what_it_runs_and_what_it_may_use() {
    let said = |container: &ContainerState| -> Vec<String> {
        let lines = container_setup(container).into_iter();
        lines
            .map(|line| match line {
                Line::Facts(text) => text,
                Line::Message(text) => panic!("{text}"),
            })
            .collect()
    };
    let full = ContainerState {
        image: "registry.example/app:v2".into(),
        image_id: "registry.example/app@sha256:0a".into(),
        resources: Resources {
            requests: amounts(&[("memory", "128Mi"), ("cpu", "100m")]),
            limits: amounts(&[("memory", "256Mi")]),
        },
        ..container("app", Now::Unknown)
    };
    assert_eq!(
        said(&full),
        [
            "Image: registry.example/app:v2",
            "Image ID: registry.example/app@sha256:0a",
            "Requests: cpu 100m, memory 128Mi",
            "Limits: memory 256Mi",
        ]
    );
    let not_pulled = ContainerState {
        image_id: String::new(),
        resources: Resources::default(),
        ..full
    };
    assert_eq!(
        said(&not_pulled),
        [
            "Image: registry.example/app:v2",
            "Requests: none",
            "Limits: none"
        ]
    );
}

/// The snapshot on screen with its source changed by `edit`.
fn with_source(
    shell: &Entity<Shell>,
    cx: &VisualTestContext,
    edit: impl FnOnce(&mut Facts),
) -> DetailState {
    shell.read_with(cx, |s, _| {
        let Some(DetailState::Ready { snapshot, .. }) = s.session().detail() else {
            panic!("not ready")
        };
        let mut snapshot = snapshot.clone();
        edit(&mut snapshot.source);
        let branches = resolve(&snapshot);
        DetailState::Ready { snapshot, branches }
    })
}

#[gpui_kit::test]
async fn resources_of_the_whole_pod_are_said_only_where_set(cx: &mut TestAppContext) {
    let (shell, cx, _) = at_pod(cx, vec![]).await;
    let whole = |text: &String| text.starts_with("Whole Pod");
    assert!(!texts(&shell, &cx).iter().any(whole));

    let state = PodState {
        resources: Resources {
            limits: amounts(&[("memory", "1Gi")]),
            ..Default::default()
        },
        ..Default::default()
    };
    let items = body(&with_state(&shell, &cx, Some(state)));
    let heading = Item::Heading("Containers".into());
    let at = items.iter().position(|item| *item == heading).unwrap();
    let text = "Whole Pod: requests none; limits memory 1Gi";
    assert_eq!(items[at + 1], Item::Note(Level::Neutral, text.into()));
}

#[gpui_kit::test]
async fn labels_and_annotations_come_last(cx: &mut TestAppContext) {
    let (shell, cx, _) = at_pod(cx, vec![event("e", "BackOff")]).await;
    let items = |labels: &[(&str, &str)], annotations: &[(&str, &str)]| {
        let state = with_source(&shell, &cx, |source| {
            source.labels = amounts(labels);
            source.pod.as_mut().unwrap().annotations = annotations
                .iter()
                .map(|(key, value)| (key.to_string(), Quoted(value.to_string())))
                .collect();
        });
        body(&state)
    };
    let without = items(&[], &[]);
    assert!(matches!(without.last(), Some(Item::Event(_))));

    let with = items(
        &[("b", "2"), ("a", "1")],
        &[("x.example/k", "sentinel-secret-value")],
    );
    assert!(!format!("{with:?}").contains("sentinel"));
    assert_eq!(with[..without.len()], without, "all else stays in place");
    let note = |text: &str| Item::Note(Level::Neutral, text.into());
    let annotation = StateItem::Annotation {
        key: "x.example/k".into(),
        value: Quoted("sentinel-secret-value".into()),
    };
    assert_eq!(
        said(&annotation),
        ["x.example/k", "\"sentinel-secret-value\""]
    );
    assert_eq!(
        with[without.len()..],
        [
            Item::Heading("Labels".into()),
            note("a=1"),
            note("b=2"),
            Item::Heading("Annotations".into()),
            Item::State(Level::Neutral, Box::new(annotation)),
        ]
    );
}

/// The Node and IP of the opened Pod's row, and the labels of its identity.
fn placed(shell: &Entity<Shell>, cx: &VisualTestContext) -> ([String; 2], Vec<&'static str>) {
    shell.read_with(cx, |s, _| {
        let panel = panel(s.session()).expect("a panel");
        let row = panel.row.expect("it is listed");
        let cell = |title: &str| {
            let mut cells = row.extra.iter().filter(|(column, _)| column.title == title);
            let cell = cells.next().expect(title).1.to_string();
            assert!(cells.next().is_none(), "{title} twice");
            cell
        };
        let labels = panel.identity.iter().map(|(label, _)| *label).collect();
        ([cell("Node"), cell("IP")], labels)
    })
}

/// What the next read of the Pod says of its place.
fn at_node(node: &str, ip: &str) -> PodState {
    PodState {
        node: node.into(),
        ip: ip.into(),
        qos: "Burstable".into(),
        ..Default::default()
    }
}

#[gpui_kit::test]
async fn a_pod_that_is_not_listed_yet_has_its_node_and_address(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_pod(cx, vec![]).await;
    set_state(&shell, &cx, &cluster, at_node("node-s", "10.9.9.9"));
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    let (row, labels) = placed(&shell, &cx);
    assert_eq!(row, ["node-b", "10.1.2.11"], "the row's, as it is live");
    assert_eq!(labels, ["QoS", "Namespace", "UID"]);

    shell.update(&mut cx, |shell, cx| {
        let CatalogState::Ready(items) = shell.session().catalog() else {
            panic!("catalog not ready")
        };
        let found = items.iter().find(|r| r.plural == "deployments");
        let deployments = found.unwrap().clone();
        shell.select(deployments, cx);
    });
    cx.run_until_parked();
    focus_table(&shell, &mut cx);
    // Following a link lists its kind as well, and that may take a while.
    cluster.silence_next_watch("", "pods");
    for _ in ["Deployment", "ReplicaSet", "Pod"] {
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
    }
    assert_eq!(
        detail_name(&shell, &cx).as_deref(),
        Some("checkout-7d9f-abcde")
    );
    let identity = |cx: &VisualTestContext| {
        shell.read_with(cx, |s, _| {
            let panel = panel(s.session()).unwrap();
            assert!(panel.row.is_none());
            panel.identity
        })
    };
    let own = |label, value: &str| (label, value.to_string());
    assert_eq!(
        identity(&cx),
        [
            own("Node", "node-s"),
            own("IP", "10.9.9.9"),
            own("QoS", "Burstable"),
            own("Namespace", "payments"),
            own("UID", POD_UID),
        ]
    );
    set_state(&shell, &cx, &cluster, at_node("", ""));
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    assert_eq!(identity(&cx)[0].0, "QoS");
}

/// The Pod's row alone, with this Node and IP.
fn set_row(
    shell: &Entity<Shell>,
    cx: &mut VisualTestContext,
    cluster: &MockCluster,
    at: [&str; 2],
) {
    let mut row = shell.read_with(cx, |s, _| {
        let rows = s.session().rows().iter();
        rows.clone().find(|row| row.uid == POD_UID).unwrap().clone()
    });
    for (title, value) in ["Node", "IP"].into_iter().zip(at) {
        let mut columns = row.extra.columns.iter();
        let ix = columns.position(|c| c.title == title).unwrap();
        row.extra.cells[ix] = value.into();
    }
    cluster.set_rows("", "pods", vec![row]);
    cx.run_until_parked();
}

#[gpui_kit::test]
async fn a_stale_row_gives_way_to_the_snapshot(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_pod(cx, vec![]).await;
    let (old, new) = (["node-old", "10.1.1.1"], ["node-s", "10.9.9.9"]);
    let nothing = ["", ""];
    for (stale, row, snapshot, shown) in [
        (true, nothing, new, new),
        (true, old, new, new),
        (true, old, nothing, old),
        (false, old, new, old),
        (false, nothing, new, new),
        (false, nothing, nothing, nothing),
    ] {
        set_state(&shell, &cx, &cluster, at_node(snapshot[0], snapshot[1]));
        set_row(&shell, &mut cx, &cluster, row);
        if stale {
            cluster.disconnect("", "pods", "timed out");
            cx.run_until_parked();
        }
        cx.simulate_keystrokes("r");
        cx.run_until_parked();
        let case = format!("stale {stale}, row {row:?}, snapshot {snapshot:?}");
        let (cells, labels) = placed(&shell, &cx);
        assert_eq!(cells, shown, "{case}");
        assert_eq!(labels, ["QoS", "Namespace", "UID"], "{case}");
    }

    // Opened only after the connection was lost.
    set_state(&shell, &cx, &cluster, at_node(new[0], new[1]));
    cx.simulate_keystrokes("cmd-w");
    set_row(&shell, &mut cx, &cluster, nothing);
    cluster.disconnect("", "pods", "timed out");
    cx.run_until_parked();
    assert!(detail_name(&shell, &cx).is_none());
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(placed(&shell, &cx).0, new);
}

#[gpui_kit::test]
async fn a_row_being_read_again_gives_way_to_the_snapshot(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_pod(cx, vec![]).await;
    let (old, new) = (["node-old", "10.1.1.1"], ["node-s", "10.9.9.9"]);
    let newer = ["node-new", "10.2.2.2"];
    set_state(&shell, &cx, &cluster, at_node(new[0], new[1]));
    set_row(&shell, &mut cx, &cluster, old);
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    assert_eq!(placed(&shell, &cx).0, old, "it is live");

    let refresh = |cx: &mut VisualTestContext| {
        cluster.silence_next_watch("", "pods");
        focus_table(&shell, cx);
        // Held since the panel, it would do nothing here.
        let keystroke = Keystroke::parse("r").unwrap();
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.simulate_keystrokes("r");
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            assert!(s.session().is_refreshing());
            assert!(matches!(s.session().list(), ListState::Ready(_)));
        });
        assert_eq!(placed(&shell, cx).0, new);
    };
    let refreshing =
        |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.session().is_refreshing());
    refresh(&mut cx);
    focus(&shell, &mut cx, |s| s.details_focus());
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    assert!(refreshing(&cx));
    assert_eq!(placed(&shell, &cx).0, new);

    set_row(&shell, &mut cx, &cluster, newer);
    assert!(!refreshing(&cx));
    assert_eq!(placed(&shell, &cx).0, newer);

    refresh(&mut cx);
    cluster.disconnect("", "pods", "timed out");
    cx.run_until_parked();
    assert!(!refreshing(&cx));
    assert_eq!(placed(&shell, &cx).0, new);
}

/// The texts themselves are measured: what is around them is as wide as the panel.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn long_words_wrap_inside_a_narrow_panel(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = at_pod(cx, vec![]).await;
    let app = ContainerState {
        image: "registry.example/app:v2".into(),
        image_id: "i".repeat(300),
        ..container("app", Now::Running { since: None })
    };
    let place = |line: &Line| matches!(line, Line::Facts(text) if text.starts_with("Image ID"));
    let before = state_lines(&of_container(&app), AT).len();
    let ix = before + container_setup(&app).iter().position(place).unwrap();
    let key = "k".repeat(300);
    let DetailState::Ready { snapshot, .. } = with_source(&shell, &cx, |source| {
        let pod = source.pod.as_mut().unwrap();
        pod.state.as_mut().unwrap().containers = vec![app];
        pod.annotations = vec![(key.clone(), Quoted("v".repeat(1024)))];
    }) else {
        unreachable!()
    };
    cluster.set_facts(Kind::Pod, vec![snapshot.source]);
    cx.simulate_resize(gpui_kit::size(px(640.), px(480.)));
    cx.simulate_keystrokes("r");
    cx.run_until_parked();

    let details = cx.debug_bounds("details").unwrap();
    let image: &'static str = format!("container-line-{ix}-app").leak();
    let entry: &'static str = format!("annotation-{key}").leak();
    let title: &'static str = format!("annotation-title-{key}").leak();
    let value: &'static str = format!("annotation-message-{key}").leak();
    for (text, around, height) in [
        (image, "container-app", 60.),
        (title, entry, 60.),
        (value, entry, 100.),
    ] {
        let short = &text[..text.len().min(24)];
        let text = cx.debug_bounds(text).expect(short);
        let around = cx.debug_bounds(around).unwrap();
        assert!(text.size.height > px(height), "{short}: {text:?}");
        assert!(text.left() >= details.left() && text.right() <= details.right());
        assert!(text.top() >= around.top() && text.bottom() <= around.bottom());
    }
    for text in [image, value] {
        cx.simulate_keystrokes("pageup pageup pageup pageup pageup pageup pageup pageup");
        cx.run_until_parked();
        let places = |cx: &mut VisualTestContext| {
            let list = cx.debug_bounds("details-items").unwrap();
            (cx.debug_bounds(text).unwrap().bottom(), list)
        };
        let (end, list) = places(&mut cx);
        assert!(end > list.bottom(), "it starts out of view");
        for _ in 0..100 {
            let (end, list) = places(&mut cx);
            if end > list.bottom() {
                cx.simulate_keystrokes("pagedown");
                cx.run_until_parked();
            }
        }
        // Not scrolled past either: its last line is on screen.
        let (end, list) = places(&mut cx);
        assert!(end > list.top() && end <= list.bottom(), "{end:?} {list:?}");
    }
}

// ---- workload health -------------------------------------------------------

fn health_state(health: PodHealth) -> DetailState {
    let resource = kybernetra::catalog::Resource {
        group: "apps".into(),
        version: "v1".into(),
        kind: "Deployment".into(),
        singular: "deployment".into(),
        plural: "deployments".into(),
        short_names: vec![],
        namespaced: true,
    };
    let snapshot = Snapshot {
        source: Facts {
            object: ObjectRef {
                resource,
                namespace: "payments".into(),
                name: "web".into(),
                uid: "d1".into(),
            },
            labels: BTreeMap::new(),
            owners: vec![],
            pod: None,
            service_selector: None,
            endpoint: None,
            claim: None,
        },
        inputs: vec![],
        events: Default::default(),
        pod_health: Some(health),
    };
    DetailState::Ready {
        snapshot: Box::new(snapshot),
        branches: vec![],
    }
}

fn health_items(health: PodHealth) -> Vec<Item> {
    body(&health_state(health))
}

fn summary(desired: u32, active: u32, ready: u32, level: Level) -> PodSummary {
    PodSummary {
        desired,
        active,
        ready,
        reasons: vec![],
        left_out: vec![],
        rollout: None,
        level,
    }
}

#[test]
fn pod_health_texts_cover_every_known_state() {
    let cases = [
        (
            summary(0, 0, 0, Level::Neutral),
            "Scaled to 0",
            Level::Neutral,
        ),
        (
            summary(0, 2, 2, Level::Neutral),
            "2 of 2 Pods ready, 0 desired",
            Level::Neutral,
        ),
        (
            summary(3, 3, 3, Level::Good),
            "3 of 3 Pods ready",
            Level::Good,
        ),
        (
            summary(3, 4, 3, Level::Warning),
            "3 of 4 Pods ready, 3 desired",
            Level::Warning,
        ),
        (
            summary(3, 0, 0, Level::Neutral),
            "No Pods, 3 desired",
            Level::Neutral,
        ),
        (
            summary(3, 3, 0, Level::Bad),
            "0 of 3 Pods ready",
            Level::Bad,
        ),
    ];
    for (summary, text, level) in cases {
        let items = health_items(PodHealth::Known(summary));
        assert_eq!(items[0], Item::Heading("Pod health".into()));
        assert_eq!(items[1], Item::Note(level, text.into()), "{items:?}");
    }

    let mut detailed = summary(3, 4, 3, Level::Warning);
    detailed.reasons = vec![("CrashLoopBackOff".into(), 2)];
    detailed.left_out = vec![("Terminating".into(), 1), ("Evicted".into(), 2)];
    detailed.rollout = Some("Updating".into());
    let items = health_items(PodHealth::Known(detailed));
    assert_eq!(
        &items[..5],
        [
            Item::Heading("Pod health".into()),
            Item::Note(Level::Warning, "3 of 4 Pods ready, 3 desired".into()),
            Item::Note(Level::Neutral, "2 CrashLoopBackOff".into()),
            Item::Note(
                Level::Neutral,
                "Not counted: 1 Terminating, 2 Evicted".into()
            ),
            Item::Note(Level::Neutral, "Deployment: Updating".into()),
        ]
    );

    let mut scaled_with_crash = summary(0, 1, 0, Level::Neutral);
    scaled_with_crash.reasons = vec![("CrashLoopBackOff".into(), 1)];
    let items = health_items(PodHealth::Known(scaled_with_crash));
    assert_eq!(
        items[1],
        Item::Note(Level::Neutral, "0 of 1 Pods ready, 0 desired".into())
    );
    assert_eq!(
        items[2],
        Item::Note(Level::Neutral, "1 CrashLoopBackOff".into())
    );
}

#[test]
fn unknown_pod_health_names_the_list_that_was_not_read() {
    let cases = [
        (
            PodHealth::Unknown(Kind::Pod, Unread::Forbidden),
            "Unknown: Pods may not be read",
        ),
        (
            PodHealth::Unknown(Kind::ReplicaSet, Unread::Forbidden),
            "Unknown: ReplicaSets may not be read",
        ),
        (
            PodHealth::Unknown(Kind::Pod, Unread::Incomplete),
            "Unknown: not all Pods could be read",
        ),
        (
            PodHealth::Unknown(Kind::ReplicaSet, Unread::Incomplete),
            "Unknown: not all ReplicaSets could be read",
        ),
        (
            PodHealth::Unknown(Kind::Pod, Unread::UnavailableKind),
            "Unknown: this cluster does not serve Pods",
        ),
        (
            PodHealth::Unknown(Kind::ReplicaSet, Unread::UnavailableKind),
            "Unknown: this cluster does not serve ReplicaSets",
        ),
        (
            PodHealth::Unknown(Kind::Pod, Unread::Changed),
            "Unknown: Pods changed while they were read. Press r",
        ),
    ];
    for (health, text) in cases {
        let items = health_items(health);
        assert_eq!(items[0], Item::Heading("Pod health".into()));
        assert_eq!(items[1], Item::Note(Level::Warning, text.into()));
    }
}

#[test]
fn health_is_first_and_the_lines_are_notes_not_links() {
    use kybernetra::topology::{Branch, Link};

    let mut state = health_state(PodHealth::Known(summary(1, 1, 1, Level::Good)));
    let target = ObjectRef {
        resource: kybernetra::catalog::Resource {
            group: "apps".into(),
            version: "v1".into(),
            kind: "ReplicaSet".into(),
            singular: "replicaset".into(),
            plural: "replicasets".into(),
            short_names: vec![],
            namespaced: true,
        },
        namespace: "payments".into(),
        name: "web-1".into(),
        uid: "rs1".into(),
    };
    let owner = Owner {
        uid: "d1".into(),
        group: "apps".into(),
        kind: "Deployment".into(),
        name: "web".into(),
    };
    {
        let DetailState::Ready { branches, .. } = &mut state else {
            unreachable!()
        };
        branches.push(Branch {
            relation: Relation::Owns,
            links: vec![Link {
                target: target.clone(),
                evidence: Evidence::Owner(owner),
            }],
            issues: vec![],
        });
    }
    let items = body(&state);
    assert_eq!(items[0], Item::Heading("Pod health".into()));
    assert_eq!(
        items[1],
        Item::Note(Level::Good, "1 of 1 Pods ready".into())
    );
    assert_eq!(items[2], Item::Heading("Owns ReplicaSets".into()));
    assert!(matches!(&items[3], Item::Link { target: t, .. } if t.name == "web-1"));
    assert_eq!(
        links(&state),
        vec![(Relation::Owns, target)],
        "notes are not part of the arrow order"
    );
}

fn open_deployment_named(shell: &Entity<Shell>, cx: &mut VisualTestContext, name: &str) {
    shell.update(cx, |shell, cx| {
        let CatalogState::Ready(items) = shell.session().catalog() else {
            panic!("catalog not ready")
        };
        let deployments = items
            .iter()
            .find(|r| r.plural == "deployments")
            .expect("deployments kind")
            .clone();
        shell.select(deployments, cx);
    });
    cx.run_until_parked();
    let source: ObjectRef = shell.read_with(cx, |s, _| {
        let ListState::Ready(rows) = s.session().list() else {
            panic!("no rows")
        };
        let row = rows
            .iter()
            .find(|row| row.name == name)
            .unwrap_or_else(|| panic!("deployment {name}"));
        s.session().object_ref(row).expect("deployment ref")
    });
    shell.update(cx, |shell, cx| {
        let origin = shell.origin().expect("origin");
        shell.open_object(origin, source, cx);
    });
    cx.run_until_parked();
    focus(shell, cx, |s| s.details_focus());
}

fn pod_facts_ready(shell: &Entity<Shell>, cx: &VisualTestContext, name: &str) -> Facts {
    let resource = catalog_resource(shell, cx, "pods");
    Facts {
        object: ObjectRef {
            resource,
            namespace: "payments".into(),
            name: name.into(),
            uid: format!("{name}.pods.core"),
        },
        labels: BTreeMap::from([("app".to_string(), "refunds".to_string())]),
        owners: vec![Owner {
            uid: "refunds-9c6f.replicasets.apps".into(),
            group: "apps".into(),
            kind: "ReplicaSet".into(),
            name: "refunds-9c6f".into(),
        }],
        pod: Some(PodFacts {
            state: Some(PodState {
                phase: "Running".into(),
                conditions: vec![Condition {
                    kind: "Ready".into(),
                    status: "True".into(),
                    reason: String::new(),
                    message: Quoted(String::new()),
                    since: None,
                }],
                ..Default::default()
            }),
            ..Default::default()
        }),
        service_selector: None,
        endpoint: None,
        claim: None,
    }
}

#[gpui_kit::test]
async fn refreshing_a_workload_updates_health_and_keeps_the_link_highlight(
    cx: &mut TestAppContext,
) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    open_deployment_named(&shell, &mut cx, "refunds");
    let before = texts(&shell, &cx);
    assert_eq!(before[0], "Pod health");
    assert_eq_contains(&before, "1 of 2 Pods ready");
    assert_eq_contains(&before, "1 CrashLoopBackOff");
    assert_eq_contains(&before, "Deployment: Degraded");

    cx.simulate_keystrokes("down");
    assert_eq!(link_highlight(&shell, &cx).as_deref(), Some("refunds-9c6f"));

    let mut rows = shell.read_with(&cx, |s, _| {
        let ListState::Ready(rows) = s.session().list() else {
            panic!("no rows")
        };
        rows.clone()
    });
    let deployment = rows
        .iter_mut()
        .find(|row| row.name == "refunds")
        .expect("refunds row");
    deployment.health = Some(Health {
        ready: 2,
        desired: 2,
        status: "Available".into(),
        level: Level::Good,
    });
    cluster.set_rows("apps", "deployments", rows);
    cluster.set_facts(
        Kind::Pod,
        vec![
            pod_facts_ready(&shell, &cx, "refunds-9c6f-h2kqp"),
            pod_facts_ready(&shell, &cx, "refunds-9c6f-x8vzt"),
        ],
    );

    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    let after = texts(&shell, &cx);
    assert_eq!(after[0], "Pod health");
    assert_eq_contains(&after, "2 of 2 Pods ready");
    assert!(!after.iter().any(|text| text.contains("CrashLoopBackOff")));
    assert_eq!(link_highlight(&shell, &cx).as_deref(), Some("refunds-9c6f"));
}

fn assert_eq_contains(texts: &[String], expected: &str) {
    assert!(
        texts.iter().any(|text| text == expected),
        "expected {expected:?} in {texts:?}"
    );
}

#[gpui_kit::test]
async fn back_shows_the_health_of_the_object_returned_to(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = common::open_staging(cx).await;
    open_deployment_named(&shell, &mut cx, "refunds");
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("refunds-9c6f"));
    let replica_set = texts(&shell, &cx);
    assert_eq_contains(&replica_set, "1 of 2 Pods ready");
    assert_eq_contains(&replica_set, "1 CrashLoopBackOff");
    assert!(
        !replica_set
            .iter()
            .any(|text| text.starts_with("Deployment:"))
    );

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(detail_name(&shell, &cx).as_deref(), Some("refunds"));
    let deployment = texts(&shell, &cx);
    assert_eq_contains(&deployment, "1 of 2 Pods ready");
    assert_eq_contains(&deployment, "1 CrashLoopBackOff");
    assert_eq_contains(&deployment, "Deployment: Degraded");
}
