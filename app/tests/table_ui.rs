//! The table's columns: what they say and what gives way.

mod common;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{TestAppContext, VisualTestContext, px, size};
use kybernetra::catalog::Resource;
use kybernetra::columns::{Column, Extra};
use kybernetra::health::{Health, Level};
use kybernetra::session::{ListState, Row};
use kybernetra::table_view::{TableView, extra_column};
use kybernetra_app::table::{Cells, cells, heading, layout, show_age};

fn resource(group: &str, kind: &str, plural: &str) -> Resource {
    Resource {
        group: group.into(),
        version: "v1".into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: plural.into(),
        short_names: vec![],
        namespaced: true,
    }
}

fn row(name: &str, health: Option<Health>) -> Row {
    Row {
        name: name.into(),
        namespace: Some("payments".into()),
        uid: format!("u-{name}"),
        created: Some(0),
        health,
        ..Row::default()
    }
}

fn health(ready: u32, status: &str, level: Level) -> Health {
    Health {
        ready,
        desired: 2,
        status: status.into(),
        level,
    }
}

#[test]
fn cells_say_what_is_known() {
    let pods = resource("", "Pod", "pods");
    let known = row("a", Some(health(1, "Running", Level::Warning)));
    assert_eq!(
        cells(&known, &pods, true, 7_200),
        Cells {
            name: "a".into(),
            ready: Some("1/2".into()),
            status: Some("Running".into()),
            age: "2h".into(),
        }
    );
    let unknown = cells(&row("a", None), &pods, true, 0);
    assert_eq!(unknown.ready.as_deref(), Some("\u{2014}"));
    assert_eq!(unknown.status.as_deref(), Some("\u{2014}"));
    let config = cells(
        &row("a", None),
        &resource("", "ConfigMap", "configmaps"),
        true,
        0,
    );
    assert_eq!((config.ready, config.status), (None, None));
}

#[test]
fn a_name_or_uid_that_is_missing_is_still_said() {
    let pods = resource("", "Pod", "pods");
    let name = |row: &Row, opens| cells(row, &pods, opens, 0).name;
    assert_eq!(name(&Row::default(), true), "Incomplete: missing name");
    let bare = Row {
        name: "a".into(),
        ..Row::default()
    };
    assert_eq!(name(&bare, true), "a (Incomplete: missing UID)");
    assert_eq!(name(&bare, false), "a");
}

#[test]
fn the_heading_counts_warning_and_bad() {
    let pods = resource("", "Pod", "pods");
    let rows = [
        row("a", Some(health(2, "Running", Level::Good))),
        row("b", Some(health(1, "Running", Level::Warning))),
        row("c", Some(health(0, "Error", Level::Bad))),
        row("d", Some(health(0, "Pending", Level::Neutral))),
    ];
    let kinds = [pods.clone()];
    assert_eq!(
        heading(&pods, &kinds, &rows),
        ("Pods".into(), 4, Some("2 not ready".into()))
    );
    assert_eq!(heading(&pods, &kinds, &rows[..1]).2, None);
}

#[test]
fn a_table_without_ready_and_status_has_room_for_ages() {
    assert!(show_age(px(200.), false));
    assert!(!show_age(px(419.), true));
    assert!(show_age(px(420.), true));
}

fn keys(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn age_gives_way_before_the_name(cx: &mut TestAppContext) {
    let (_shell, mut cx, _cluster) = common::open_staging(cx).await;
    cx.simulate_resize(size(px(800.), px(600.)));
    keys(&mut cx, ": p o enter");
    assert!(cx.debug_bounds("row-age-checkout-7d9f-abcde").is_some());
    keys(&mut cx, "down enter");
    assert!(cx.debug_bounds("details").is_some());
    assert!(cx.debug_bounds("row-age-checkout-7d9f-abcde").is_none());
    let table = cx.debug_bounds("resource-table").unwrap();
    let status = cx.debug_bounds("row-status-checkout-7d9f-abcde").unwrap();
    assert!(status.right() <= table.right());
    let name = cx.debug_bounds("row-name-checkout-7d9f-abcde").unwrap();
    assert!(name.size.width >= px(140.), "{:?}", name.size.width);
}

/// Ages would stand still in a quiet namespace.
#[gpui_kit::test]
async fn ages_move_without_an_update(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let drawn = Rc::new(Cell::new(0));
    let count = drawn.clone();
    let _watch = cx.update(|_, cx| cx.observe(&shell, move |_, _| count.set(count.get() + 1)));
    let connects = cluster.connects();
    cx.executor().advance_clock(Duration::from_secs(61));
    cx.run_until_parked();
    assert_eq!(drawn.get(), 1);
    assert_eq!(cluster.connects(), connects);
}

#[gpui_kit::test]
async fn a_row_stays_put_when_its_state_changes(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    keys(&mut cx, "down down");
    let rows = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| match shell.session().list() {
            ListState::Ready(rows) => rows.clone(),
            other => panic!("{other:?}"),
        })
    };
    let mut changed = rows(&cx);
    changed[1].health = Some(health(0, "Unavailable", Level::Bad));
    cluster.set_rows("apps", "deployments", changed.clone());
    cx.run_until_parked();
    assert_eq!(rows(&cx), changed);
    let highlighted = shell.read_with(&cx, |shell, _| {
        shell.highlighted_row().map(|row| row.name.clone())
    });
    assert_eq!(highlighted.as_deref(), Some("ledger"));
}

/// The words that tell what is wrong are the long ones.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_wide_table_gives_status_more_room(cx: &mut TestAppContext) {
    let (_shell, mut cx, cluster) = common::open_staging(cx).await;
    keys(&mut cx, ": p o enter");
    let config = Some(health(0, "CreateContainerConfigError", Level::Bad));
    cluster.set_rows("", "pods", vec![row("checkout-7d9f-abcde", config)]);
    cx.run_until_parked();
    let width = |cx: &mut VisualTestContext, window| {
        cx.simulate_resize(size(px(window), px(800.)));
        cx.run_until_parked();
        let cell = cx.debug_bounds("row-status-checkout-7d9f-abcde").unwrap();
        cell.size.width
    };
    // `CreateContainerConfigError` takes 169 px, and its symbol 15.
    assert!(width(&mut cx, 1_160.) >= px(186.));
    assert!(width(&mut cx, 800.) >= px(144.));
    // A creation time at the Unix epoch produces a five-digit day count.
    let age = cx.debug_bounds("row-age-checkout-7d9f-abcde").unwrap();
    assert!(age.size.width >= px(48.));
    assert!(age.right() <= cx.debug_bounds("resource-table").unwrap().right());
}

#[test]
fn a_node_says_what_is_known_of_it() {
    let nodes = resource("", "Node", "nodes");
    let node = row("a", Some(health(1, "Ready", Level::Good)));
    let said = cells(&node, &nodes, false, 0);
    assert_eq!((said.ready, said.status), (None, Some("Ready".into())));
    let short = [row("a", Some(health(1, "DiskPressure", Level::Warning)))];
    let kinds = [nodes.clone()];
    assert_eq!(
        heading(&nodes, &kinds, &short).2.as_deref(),
        Some("1 with problems")
    );
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn node_columns_give_way_before_the_name(cx: &mut TestAppContext) {
    let (_shell, mut cx, _cluster) = common::open_staging(cx).await;
    keys(&mut cx, ": n o d e s enter");
    for (width, version, roles) in [
        (800., true, false),
        (1_000., true, true),
        (1_200., true, true),
    ] {
        cx.simulate_resize(size(px(width), px(600.)));
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("row-version-node-a").is_some(), version);
        assert_eq!(cx.debug_bounds("row-roles-node-a").is_some(), roles);
        assert!(cx.debug_bounds("row-ip-node-a").is_some());
        let name = cx.debug_bounds("row-name-node-a").unwrap();
        assert!(
            name.size.width >= px(180.),
            "{width}: {:?}",
            name.size.width
        );
        let table = cx.debug_bounds("resource-table").unwrap();
        let age = cx.debug_bounds("row-age-node-a").unwrap();
        assert!(age.right() <= table.right(), "{width}");
        assert!(cx.debug_bounds("row-pods-node-a").unwrap().right() < age.left());
    }
}

fn with_cells(name: &str, cells: [&str; 3]) -> Row {
    let columns = [("Short", false), ("Long", false), ("Data", true)];
    Row {
        extra: Extra {
            columns: columns.map(|(t, number)| Column::new(t, number)).into(),
            cells: cells.map(String::from).into(),
        },
        ..row(name, None)
    }
}

#[test]
fn columns_are_as_wide_as_their_cells_and_the_name_comes_first() {
    let widgets = resource("a.example", "Widget", "widgets");
    let long = "x".repeat(200);
    let rows = [
        with_cells("a", ["1", &long, "7"]),
        with_cells("b", ["1", "", "70000000"]),
    ];
    let extra = |table, rows: &[Row]| layout(px(table), Some(&widgets), rows, false).extra;
    let wide = extra(1_000., &rows);
    assert_eq!(
        wide.iter().map(|(ix, _)| *ix).collect::<Vec<_>>(),
        [0, 1, 2]
    );
    assert!(wide[0].1 < px(50.), "{wide:?}");
    // One long cell takes only what the others and the name leave.
    let taken: f32 = wide.iter().map(|(_, w)| f32::from(*w) + 10.).sum();
    assert!(
        wide[1].1 > px(500.) && taken <= 1_000. - 26. - 46. - 110.,
        "{wide:?}"
    );
    assert!(wide[2].1 >= px(56.), "{wide:?}");
    // What has no room gives way to what has.
    let narrow = extra(300., &rows);
    assert_eq!(narrow.iter().map(|(ix, _)| *ix).collect::<Vec<_>>(), [0]);
    // Names of Pods differ at the end, so a whole one goes before any column.
    let cell = "c".repeat(30);
    let named = [with_cells(&"n".repeat(45), [&cell, &cell, &cell])];
    let left: f32 = extra(628., &named)
        .iter()
        .map(|(_, w)| f32::from(*w) + 10.)
        .sum();
    assert!(628. - 26. - 46. - left >= 45. * 7.3, "{left}");
    let thai = [with_cells(
        "a",
        ["\u{e01}\u{e01}\u{e01}\u{e01}\u{e01}\u{e01}", "", ""],
    )];
    assert!(
        extra(1_000., &thai)[0].1 <= px(48.),
        "by letters, not bytes"
    );
    assert!(extra(1_000., &[]).is_empty());
}

/// While a custom resource definition changes, one namespace may have the old columns
/// and another the new. What is under a title is what the table sorts by.
#[test]
fn a_cell_is_under_its_own_title_in_every_namespace() {
    let widgets = resource("a.example", "Widget", "widgets");
    let of = |name: &str, cells: &[(&str, &str)]| Row {
        extra: Extra {
            columns: cells.iter().map(|(t, _)| Column::new(t, false)).collect(),
            cells: cells.iter().map(|(_, cell)| cell.to_string()).collect(),
        },
        ..row(name, None)
    };
    let long = "Running".repeat(5);
    let rows = [
        of("bare", &[]),
        of("old", &[("Phase", "Lost"), ("X", "1"), ("X", "2")]),
        of(
            "new",
            &[("X", "3"), ("New", "?"), ("Phase", &long), ("X", "4")],
        ),
        of("less", &[("X", "5")]),
        of("same", &[("Phase", "Idle"), ("X", "6"), ("X", "0")]),
    ];
    let table = layout(px(1_000.), Some(&widgets), &rows, false);
    let under = |ix| rows.each_ref().map(|row| table.cell(row, ix));
    assert_eq!(
        under(0),
        [None, Some("Lost"), Some(&*long), None, Some("Idle")]
    );
    assert_eq!(under(1), [None, Some("1"), Some("3"), Some("5"), Some("6")]);
    assert_eq!(under(2), [None, Some("2"), Some("4"), None, Some("0")]);
    assert!(table.extra[0].1 > px(200.) && table.extra[1].1 < px(50.));

    for ix in 0..3 {
        let mut view = TableView::default();
        view.set_sort(extra_column(&rows[1], ix).map(|by| (by, false)));
        view.rebuild(&rows);
        let shown = (0..rows.len()).filter_map(|at| view.source_index(at));
        let said: Vec<_> = shown.filter_map(|at| under(ix)[at]).collect();
        assert!(said.len() >= 3 && said.is_sorted(), "{said:?}");
    }
}

/// They fit whatever the window, and never push the name or the ages out.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_columns_of_a_service_show_in_the_table_and_its_details(cx: &mut TestAppContext) {
    let (_shell, mut cx, _cluster) = common::open_staging(cx).await;
    cx.simulate_resize(size(px(1_000.), px(600.)));
    keys(&mut cx, ": s v c enter");
    let table = cx.debug_bounds("resource-table").unwrap();
    let ip = cx.debug_bounds("row-cluster-ip-checkout").unwrap();
    let ports = cx.debug_bounds("row-port(s)-checkout").unwrap();
    let age = cx.debug_bounds("row-age-checkout").unwrap();
    assert!(ip.right() < ports.left() && ports.right() < age.left());
    assert!(age.right() <= table.right());
    keys(&mut cx, "down enter");
    let table = cx.debug_bounds("resource-table").unwrap();
    let age = cx.debug_bounds("row-age-checkout").unwrap();
    assert!(age.right() <= table.right());
    assert!(cx.debug_bounds("property-cluster-ip").is_some());
}

/// Long names wrap in the details, and there may be many of them.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn long_cells_leave_room_for_the_relationships(cx: &mut TestAppContext) {
    let (_shell, mut cx, cluster) = common::open_staging(cx).await;
    cx.simulate_resize(size(px(800.), px(600.)));
    keys(&mut cx, ": p o enter");
    keys(&mut cx, "down enter");
    let long = "ip-10-0-12-34.ap-southeast-1.compute.internal ".repeat(6);
    let mut pod = with_cells("checkout-7d9f-abcde", [&long, &long, &long]);
    pod.uid = "checkout-7d9f-abcde.pods.core".into();
    cluster.set_rows("", "pods", vec![pod]);
    cx.run_until_parked();
    let details = cx.debug_bounds("details").unwrap();
    let properties = cx.debug_bounds("details-properties").unwrap();
    assert!(properties.size.height <= px(184.));
    assert!(details.bottom() - properties.bottom() >= px(150.));
}
