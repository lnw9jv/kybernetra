//! Searching, filtering and sorting the table, and copying from it.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui_kit::{
    ClipboardItem, Entity, Focusable as _, KeyUpEvent, Keystroke, Modifiers, MouseButton,
    TestAppContext, VisualTestContext, px, size,
};
use kybernetra::columns::{Column, Extra};
use kybernetra::health::{Health, Level};
use kybernetra::session::Row;
use kybernetra_app::shell::Shell;
use kybernetra_app::table_tools::Tool;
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

fn pod(name: &str, status: &str, created: i64, app: &str) -> Row {
    let restarts = [("Restarts", true)].map(|(title, number)| Column::new(title, number));
    Row {
        name: name.into(),
        namespace: Some("payments".into()),
        uid: format!("uid-{name}"),
        created: Some(created),
        health: Some(Health {
            ready: 1,
            desired: 1,
            status: status.into(),
            level: Level::Neutral,
        }),
        extra: Extra {
            columns: restarts.into(),
            cells: vec![name.len().to_string()],
        },
        labels: Some(Arc::new(BTreeMap::from([("app".into(), app.into())]))),
    }
}

fn pods() -> Vec<Row> {
    vec![
        pod("nginx-a", "Running", 300, "web"),
        pod("nginx-b", "Pending", 100, "web"),
        pod("redis-long-name", "Running", 200, "cache"),
    ]
}

/// On the Pods of [`pods`], with the keys in the table.
async fn open(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.set_rows("", "pods", pods());
    keys(&mut cx, ": p o enter");
    assert_eq!(shown(&shell, &cx).len(), 3);
    (shell, cx, cluster)
}

fn shown(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |shell, _| {
        let rows = shell.visible_rows().into_iter();
        rows.map(|row| row.name.clone()).collect()
    })
}

fn query(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |shell, cx| {
        shell.search_input().read(cx).value().to_string()
    })
}

fn searching(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        let input = shell.read(cx).search_input().clone();
        input.focus_handle(cx).is_focused(window)
    })
}

fn in_table(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| shell.read(cx).table_focus().is_focused(window))
}

fn highlighted(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| Some(shell.highlighted_row()?.name.clone()))
}

fn opened(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| {
        Some(shell.session().detail()?.source().name.clone())
    })
}

fn menu(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<(Tool, Vec<String>, usize)> {
    shell.read_with(cx, |shell, _| {
        let (tool, titles, at) = shell.table_menu()?;
        Some((tool, titles.into_iter().map(String::from).collect(), at))
    })
}

fn clipboard(cx: &mut VisualTestContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|item| item.text())
}

const ALL: [&str; 3] = ["nginx-a", "nginx-b", "redis-long-name"];

/// Nothing done to the rows on screen makes their data look newer.
#[gpui_kit::test]
async fn filtering_and_repainting_leave_the_time_alone(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let received = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.session().received(""));
    assert_eq!(received(&cx), Some(common::RECEIVED));
    // Whatever were read from now on would have another time.
    cluster.set_clock(common::RECEIVED + 600);
    keys(&mut cx, "s down down enter s down enter"); // by status, then the other way
    assert_eq!(
        shown(&shell, &cx),
        ["nginx-b", "nginx-a", "redis-long-name"]
    );
    assert_eq!(received(&cx), Some(common::RECEIVED), "sorted");
    keys(&mut cx, "/");
    type_in(&mut cx, "nginx");
    assert_eq!(shown(&shell, &cx), ["nginx-b", "nginx-a"]);
    assert_eq!(received(&cx), Some(common::RECEIVED), "searched");
    keys(&mut cx, "enter f down enter");
    assert_eq!(shown(&shell, &cx).len(), 1);
    assert_eq!(received(&cx), Some(common::RECEIVED), "by status");
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(received(&cx), Some(common::RECEIVED), "drawn again");
    cluster.set_rows("", "pods", pods());
    cx.run_until_parked();
    assert_eq!(received(&cx), Some(common::RECEIVED + 600), "new data");
}

#[gpui_kit::test]
async fn typing_narrows_the_table_and_asks_the_cluster_nothing(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let asked = (cluster.watches().len(), cluster.active_requests());
    keys(&mut cx, "/");
    assert!(searching(&shell, &mut cx));
    // Each of these does something in the table.
    type_in(&mut cx, "nginx n y f s c / : ?");
    assert_eq!(query(&shell, &cx), "nginx n y f s c / : ?");
    assert!(shown(&shell, &cx).is_empty() && menu(&shell, &cx).is_none());
    assert!(shell.read_with(&cx, |shell, _| shell.picker().is_none()
        && shell.namespace_menu().is_none()));
    keys(&mut cx, "escape");
    assert_eq!(
        (query(&shell, &cx).as_str(), shown(&shell, &cx).len()),
        ("", 3)
    );
    assert!(searching(&shell, &mut cx), "one step at a time");

    for (text, names) in [
        ("NGINX", vec!["nginx-a", "nginx-b"]),
        (" -b", vec!["nginx-b"]),
        (" app=web", vec!["nginx-b"]),
        (" app=cache", vec![]),
    ] {
        type_in(&mut cx, text);
        assert_eq!(shown(&shell, &cx), names, "after {text:?}");
    }
    // An update is filtered too, while typing.
    keys(&mut cx, "escape");
    type_in(&mut cx, "app=web");
    let mut rows = pods();
    rows[0].labels = None;
    rows.push(pod("nginx-c", "Running", 0, "web"));
    cluster.set_rows("", "pods", rows);
    cx.run_until_parked();
    assert_eq!(shown(&shell, &cx), ["nginx-b", "nginx-c"]);
    assert!(searching(&shell, &mut cx) && query(&shell, &cx) == "app=web");

    keys(&mut cx, "escape escape");
    assert!(in_table(&shell, &mut cx));
    assert_eq!(shown(&shell, &cx).len(), 4);
    let now = (cluster.watches().len(), cluster.active_requests());
    assert_eq!(now, asked);
}

#[gpui_kit::test]
async fn pasted_text_searches_too(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    cx.write_to_clipboard(ClipboardItem::new_string("redis".into()));
    keys(&mut cx, "/ cmd-v");
    assert_eq!(shown(&shell, &cx), ["redis-long-name"]);
}

/// The table keeps what Enter left it with, and Escape there takes it back.
#[gpui_kit::test]
async fn enter_goes_to_the_table_and_opens_nothing(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    keys(&mut cx, "down");
    keys(&mut cx, "/");
    type_in(&mut cx, "nginx");
    // Held down it goes on repeating in the table, where it opens a row.
    hold(&mut cx, "enter enter enter");
    assert!(in_table(&shell, &mut cx));
    assert_eq!(opened(&shell, &cx), None);
    up(&mut cx, "enter");
    assert_eq!(shown(&shell, &cx).len(), 2);
    keys(&mut cx, "enter");
    assert_eq!(opened(&shell, &cx).as_deref(), Some("nginx-a"));
    keys(&mut cx, "escape");
    assert_eq!(shown(&shell, &cx).len(), 2, "back to the same rows");
    keys(&mut cx, "escape");
    assert_eq!(
        (query(&shell, &cx).as_str(), shown(&shell, &cx).len()),
        ("", 3)
    );
}

/// Whatever Escape closed, held down it takes no filter away.
#[gpui_kit::test]
async fn a_held_escape_leaves_the_filter(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    keys(&mut cx, "/");
    type_in(&mut cx, "nginx");
    keys(&mut cx, "enter down");
    // YAML, the panel, the picker, and the menus.
    for closes in ["y", "enter", ":", "f", "s", "c", "n"] {
        keys(&mut cx, closes);
        assert!(!in_table(&shell, &mut cx), "{closes}");
        hold(&mut cx, "escape escape escape");
        assert!(in_table(&shell, &mut cx), "{closes}");
        assert_eq!(shown(&shell, &cx).len(), 2, "{closes}");
        up(&mut cx, "escape");
    }
    keys(&mut cx, "escape");
    assert_eq!(shown(&shell, &cx).len(), 3);
    // Nor does it go on from emptying the field to leaving it.
    keys(&mut cx, "/");
    type_in(&mut cx, "x");
    hold(&mut cx, "escape escape");
    assert!(searching(&shell, &mut cx) && query(&shell, &cx).is_empty());
}

/// Of `?`, Shift may come up first, and what repeats then is `/`.
#[gpui_kit::test]
async fn a_held_question_mark_opens_no_search(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    hold(&mut cx, "? / /");
    assert!(!searching(&shell, &mut cx));
    up(&mut cx, "/");
    keys(&mut cx, "/");
    assert!(searching(&shell, &mut cx));
}

#[gpui_kit::test]
async fn a_status_is_chosen_from_a_menu(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let offers = |titles: &[&str], at| {
        let titles = titles.iter().map(|title| title.to_string()).collect();
        Some((Tool::Status, titles, at))
    };
    keys(&mut cx, "f");
    assert_eq!(
        menu(&shell, &cx),
        offers(&["Any status", "Pending", "Running"], 0)
    );
    keys(&mut cx, "down");
    assert_eq!(shown(&shell, &cx).len(), 3, "only highlighted");
    keys(&mut cx, "down");
    hold(&mut cx, "enter enter");
    up(&mut cx, "enter");
    assert_eq!(shown(&shell, &cx), ["nginx-a", "redis-long-name"]);
    assert_eq!(opened(&shell, &cx), None);
    keys(&mut cx, "/");
    type_in(&mut cx, "nginx");
    assert_eq!(shown(&shell, &cx), ["nginx-a"]);
    keys(&mut cx, "enter");

    // It stays in force and on offer when its last row is gone.
    let pending = |name| pod(name, "Pending", 0, "web");
    cluster.set_rows("", "pods", vec![pending("nginx-a")]);
    cx.run_until_parked();
    assert!(shown(&shell, &cx).is_empty());
    keys(&mut cx, "f");
    assert_eq!(
        menu(&shell, &cx),
        offers(&["Any status", "Pending", "Running"], 2)
    );
    keys(&mut cx, "escape");
    cluster.set_rows("", "pods", pods());
    cx.run_until_parked();
    assert_eq!(shown(&shell, &cx), ["nginx-a"]);
    keys(&mut cx, "escape");
    assert_eq!(shown(&shell, &cx), ALL);

    // ConfigMaps have none.
    keys(&mut cx, ": c m enter f");
    assert_eq!(menu(&shell, &cx), None);
}

/// Cmd-R shows the same again; another kind, scope or context is another list.
#[gpui_kit::test]
async fn filters_last_as_long_as_the_list_is_the_same_one(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    let filter = |cx: &mut VisualTestContext| {
        keys(cx, "/");
        type_in(cx, "nginx");
        keys(cx, "enter");
    };
    let state = |cx: &VisualTestContext| {
        let sort = shell.read_with(cx, |shell, _| {
            let rows = shell.visible_rows();
            rows.first().map(|row| row.name.clone())
        });
        (query(&shell, cx), shown(&shell, cx).len(), sort)
    };
    keys(&mut cx, "s down down enter s down enter"); // by name, then the other way
    filter(&mut cx);
    let filtered = state(&cx);
    assert_eq!(filtered.1, 2);
    keys(&mut cx, "cmd-r");
    assert_eq!(state(&cx), filtered);
    keys(&mut cx, "down enter y escape escape");
    assert_eq!(state(&cx), filtered, "nor do other views change it");

    keys(&mut cx, "n up up enter"); // all namespaces
    let (text, count, _) = state(&cx);
    assert_eq!((text.as_str(), count > 2), ("", true));
    filter(&mut cx);
    keys(&mut cx, ": c m enter");
    let (text, count, _) = state(&cx);
    assert_eq!((text.as_str(), count > 0), ("", true));
    keys(&mut cx, "/");
    type_in(&mut cx, "nothing");
    keys(&mut cx, "enter cmd-k down enter");
    let context = shell.read_with(&cx, |shell, _| {
        shell.session().target().unwrap().context.clone()
    });
    assert_ne!(context, "staging");
    assert_eq!(query(&shell, &cx), "");
}

/// Another kind, by a link, and back: the filter was of the table that was left.
#[gpui_kit::test]
async fn a_link_to_another_kind_drops_the_filter(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = common::open_staging(cx).await;
    keys(&mut cx, "/");
    type_in(&mut cx, "checkout");
    keys(&mut cx, "enter down enter down enter");
    let kind = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            shell.navigation().unwrap().selected.plural.clone()
        })
    };
    assert_eq!(
        (kind(&cx).as_str(), query(&shell, &cx).as_str()),
        ("replicasets", "")
    );
    keys(&mut cx, "escape");
    assert_eq!(
        (kind(&cx).as_str(), query(&shell, &cx).as_str()),
        ("deployments", "")
    );
}

#[gpui_kit::test]
async fn arrows_start_at_the_ends_when_a_filter_hides_the_highlight(cx: &mut TestAppContext) {
    for (key, name) in [("down", "nginx-a"), ("up", "nginx-b")] {
        let (shell, mut cx, _) = open(cx).await;
        keys(&mut cx, "up"); // the last
        assert_eq!(highlighted(&shell, &cx).as_deref(), Some("redis-long-name"));
        keys(&mut cx, "/");
        type_in(&mut cx, "nginx");
        keys(&mut cx, "enter");
        assert_eq!(highlighted(&shell, &cx), None);
        keys(&mut cx, "enter y c");
        assert_eq!((opened(&shell, &cx), menu(&shell, &cx)), (None, None));
        assert!(shell.read_with(&cx, |shell, cx| shell.yaml_summary(cx).is_none()));
        keys(&mut cx, key);
        assert_eq!(highlighted(&shell, &cx).as_deref(), Some(name));
        // Nothing to go to.
        keys(&mut cx, "/");
        type_in(&mut cx, "zzz");
        keys(&mut cx, "enter down up");
        assert_eq!(highlighted(&shell, &cx), None);
        keys(&mut cx, "escape");
        assert_eq!(
            highlighted(&shell, &cx).as_deref(),
            Some(name),
            "still there"
        );
    }
}

/// Unlike one that a filter hides, a deleted row gives its place to the next.
#[gpui_kit::test]
async fn a_deleted_row_leaves_its_place_among_the_sorted_ones(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    keys(&mut cx, "s down down down down down enter down down"); // youngest first
    assert_eq!(
        shown(&shell, &cx),
        ["nginx-a", "redis-long-name", "nginx-b"]
    );
    assert_eq!(highlighted(&shell, &cx).as_deref(), Some("redis-long-name"));
    let left = pods().into_iter().take(2).collect();
    cluster.set_rows("", "pods", left);
    cx.run_until_parked();
    keys(&mut cx, "down");
    assert_eq!(highlighted(&shell, &cx).as_deref(), Some("nginx-b"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_heading_or_the_menu_sorts(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cx.simulate_resize(size(px(1_200.), px(600.)));
    let by_age = ["nginx-a", "redis-long-name", "nginx-b"];
    let backwards = ["nginx-b", "redis-long-name", "nginx-a"];
    for expected in [by_age, backwards, ALL, by_age] {
        click(&mut cx, "sort-age");
        assert_eq!(shown(&shell, &cx), expected);
    }
    keys(&mut cx, "s");
    let (tool, titles, at) = menu(&shell, &cx).unwrap();
    assert_eq!((tool, at), (Tool::Sort, 5));
    assert_eq!(
        titles,
        [
            "As listed",
            "Name",
            "Ready",
            "Status",
            "Restarts",
            "Age \u{2191}"
        ]
    );
    keys(&mut cx, "up enter");
    // As numbers: 7, 7 and 15.
    assert_eq!(shown(&shell, &cx), ALL);
    keys(&mut cx, "s enter");
    assert_eq!(shown(&shell, &cx)[0], "redis-long-name");

    // The server fails to print the column for a while.
    let mut rows = pods();
    rows.iter_mut().for_each(|row| row.extra = Extra::default());
    cluster.set_rows("", "pods", rows);
    cx.run_until_parked();
    assert_eq!(shown(&shell, &cx), ALL);
    cluster.set_rows("", "pods", pods());
    cx.run_until_parked();
    assert_eq!(shown(&shell, &cx)[0], "redis-long-name");
    // The keys act on what is on screen.
    keys(&mut cx, "down enter");
    assert_eq!(opened(&shell, &cx).as_deref(), Some("redis-long-name"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_size_or_time_in_words_does_not_sort(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cx.simulate_resize(size(px(1_200.), px(600.)));
    let row = |name: &str, cell: &str| Row {
        extra: Extra {
            columns: [Column::new("Capacity", false)].into(),
            cells: vec![cell.into()],
        },
        health: None,
        ..pod(name, "", 0, "x")
    };
    cluster.set_rows("", "configmaps", vec![row("b", "9Gi"), row("a", "10Gi")]);
    keys(&mut cx, ": c m enter");
    assert!(cx.debug_bounds("row-capacity-a").is_some());
    assert!(cx.debug_bounds("sort-capacity").is_none());
    keys(&mut cx, "s");
    let (_, titles, _) = menu(&shell, &cx).unwrap();
    assert_eq!(titles, ["As listed", "Name", "Age"]);
}

/// A custom resource may give two columns one title, or one the title of ours.
#[gpui_kit::test]
async fn columns_of_one_title_are_told_apart_in_the_menu(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let row = |name: &str, cells: [&str; 4]| Row {
        extra: Extra {
            columns: ["X", "Y", "X", "Namespace"]
                .map(|title| Column::new(title, false))
                .into(),
            cells: cells.map(String::from).into(),
        },
        health: None,
        ..pod(name, "", 0, "x")
    };
    let rows = vec![row("a", ["1", "", "2", "n"]), row("b", ["2", "", "1", "m"])];
    cluster.set_rows("", "configmaps", rows);
    keys(&mut cx, ": c m enter s");
    let titles = |cx: &VisualTestContext| menu(&shell, cx).unwrap().1;
    let one = [
        "As listed",
        "Name",
        "X (1)",
        "Y",
        "X (2)",
        "Namespace",
        "Age",
    ];
    assert_eq!(titles(&cx), one);
    keys(&mut cx, "down down down down enter");
    assert_eq!(shown(&shell, &cx), ["b", "a"], "by the second");
    let said = |cx: &VisualTestContext| shell.read_with(cx, |shell, _| shell.sorted_by());
    assert_eq!(said(&cx).as_deref(), Some("X (2) \u{2191}"));
    keys(&mut cx, "s");
    assert_eq!(titles(&cx)[4], "X (2) \u{2191}");
    keys(&mut cx, "escape n");
    // With all namespaces the table has a Namespace column of its own.
    keys(&mut cx, "up up up up up enter s");
    let all = titles(&cx);
    assert_eq!(all[1], "Namespace (1)", "{all:?}");
    assert!(all.iter().any(|title| title == "Namespace (2)"), "{all:?}");
}

/// The server may print one namespace and not another, whose rows then come first.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn rows_without_columns_hide_no_status(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cx.simulate_resize(size(px(1_200.), px(600.)));
    let row = |name: &str, status: Option<&str>| Row {
        extra: Extra {
            columns: status
                .map(|_| Column::new("Status", false))
                .into_iter()
                .collect(),
            cells: status.map(String::from).into_iter().collect(),
        },
        health: None,
        ..pod(name, "", 0, "x")
    };
    let bare = row("bare", None);
    let rows = vec![
        bare.clone(),
        row("b", Some("Ready")),
        row("a", Some("Lost")),
    ];
    cluster.set_rows("", "configmaps", rows);
    keys(&mut cx, ": c m enter");
    for selector in ["table-status", "sort-status", "row-status-a"] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector}");
    }
    keys(&mut cx, "f");
    let (tool, titles, _) = menu(&shell, &cx).expect("a menu");
    assert_eq!(tool, Tool::Status);
    assert_eq!(titles, ["Any status", "Lost", "Ready"]);
    keys(&mut cx, "down down enter");
    assert_eq!(shown(&shell, &cx), ["b"]);
    keys(&mut cx, "escape");
    click(&mut cx, "sort-status");
    assert_eq!(shown(&shell, &cx), ["a", "b", "bare"]);

    // Where no row has the column there is nothing to filter by.
    cluster.set_rows("", "configmaps", vec![bare]);
    cx.run_until_parked();
    assert!(cx.debug_bounds("table-status").is_none());
    keys(&mut cx, "f");
    assert_eq!(menu(&shell, &cx), None);
}

/// The button goes down on one row and comes up where another has moved.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_click_that_an_update_cuts_in_two_opens_nothing(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let at = cx.debug_bounds("row-nginx-a").unwrap().center();
    let (left, none) = (MouseButton::Left, Modifiers::none());
    let mut recreated = pods();
    recreated[0].uid = "another".into();
    let swapped = vec![pods().remove(1), pods().remove(0)];
    let removed = pods().split_off(1);
    for rows in [swapped, removed, recreated] {
        cluster.set_rows("", "pods", pods());
        cx.run_until_parked();
        cx.simulate_mouse_down(at, left, none);
        cluster.set_rows("", "pods", rows);
        cx.run_until_parked();
        cx.simulate_mouse_up(at, left, none);
        cx.run_until_parked();
        assert_eq!(opened(&shell, &cx), None);
    }
    cluster.set_rows("", "pods", pods());
    cx.run_until_parked();
    cx.simulate_click(at, none);
    cx.run_until_parked();
    assert_eq!(opened(&shell, &cx).as_deref(), Some("nginx-a"));
}

#[gpui_kit::test]
async fn a_field_of_the_highlighted_row_is_copied(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
    keys(&mut cx, "c");
    assert_eq!(menu(&shell, &cx), None, "no row");
    keys(&mut cx, "s down down down down down enter down down"); // youngest first
    for (go, text) in [
        ("c enter", "redis-long-name"),
        ("c down enter", "payments"),
        ("c down down enter", "uid-redis-long-name"),
    ] {
        keys(&mut cx, go);
        assert_eq!(clipboard(&mut cx).as_deref(), Some(text), "{go}");
        assert!(in_table(&shell, &mut cx) && opened(&shell, &cx).is_none());
    }
    // The row goes while the menu is open.
    keys(&mut cx, "c");
    cluster.set_rows("", "pods", vec![pods().remove(0)]);
    cx.run_until_parked();
    keys(&mut cx, "enter");
    assert_eq!(menu(&shell, &cx), None);
    assert_eq!(clipboard(&mut cx).as_deref(), Some("uid-redis-long-name"));

    // A Node has no namespace, and one without a UID none to copy.
    keys(&mut cx, ": n o enter down c");
    let (_, titles, _) = menu(&shell, &cx).unwrap();
    assert_eq!(titles.len(), 2, "{titles:?}");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn everything_is_there_for_the_mouse(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    let before = cx.debug_bounds("row-nginx-a");
    click(&mut cx, "search-field");
    assert!(searching(&shell, &mut cx));
    assert_eq!(
        cx.debug_bounds("row-nginx-a"),
        before,
        "the table stays put"
    );
    type_in(&mut cx, "nginx");
    click(&mut cx, "table-status");
    let (button, below) = (
        cx.debug_bounds("table-status").unwrap(),
        cx.debug_bounds("table-menu").unwrap(),
    );
    assert!(below.top() >= button.bottom());
    click(&mut cx, "tool-1");
    assert_eq!(shown(&shell, &cx), ["nginx-b"]);
    assert!(in_table(&shell, &mut cx));
    click(&mut cx, "search-clear");
    assert_eq!(
        (query(&shell, &cx).as_str(), shown(&shell, &cx)),
        ("", vec!["nginx-b".into()])
    );
    assert!(in_table(&shell, &mut cx), "the keys stay");
    click(&mut cx, "table-status");
    click(&mut cx, "tool-0");
    assert_eq!(shown(&shell, &cx), ALL);
    // A click outside only closes the menu.
    click(&mut cx, "table-sort");
    click(&mut cx, "row-nginx-a");
    assert_eq!((menu(&shell, &cx), opened(&shell, &cx)), (None, None));
    // With a panel beside it, in the narrowest window, all of it stays inside.
    keys(&mut cx, "down enter");
    cx.simulate_resize(size(px(640.), px(480.)));
    cx.run_until_parked();
    let table = cx.debug_bounds("resource-table").unwrap();
    for part in [
        "search-field",
        "table-status",
        "table-sort",
        "table-copy",
        "sort-name",
    ] {
        let part = cx.debug_bounds(part).expect(part);
        assert!(part.right() <= table.right(), "{part:?} {table:?}");
    }
}

/// In the field Cmd-W is no key of the table, and Tab leads back to it.
#[gpui_kit::test]
async fn the_field_leaves_the_panel_alone(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = open(cx).await;
    keys(&mut cx, "down enter tab /");
    keys(&mut cx, "cmd-w");
    assert!(opened(&shell, &cx).is_some() && searching(&shell, &mut cx));
    keys(&mut cx, "tab");
    assert!(!searching(&shell, &mut cx));
    keys(&mut cx, "tab tab tab");
    assert!(!searching(&shell, &mut cx), "Tab never stops there");
}

/// A namespace without an answer still says so over the rows that match.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn no_match_is_not_an_empty_list_and_hides_no_trouble(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    assert!(cx.debug_bounds("list-message").is_none());
    keys(&mut cx, "/");
    type_in(&mut cx, "zzz");
    assert!(cx.debug_bounds("list-message").is_some());
    cluster.disconnect("", "pods", "gone");
    cx.run_until_parked();
    assert!(cx.debug_bounds("stale-banner").is_some());
    keys(&mut cx, "escape");
    assert_eq!(shown(&shell, &cx), ALL, "the last known ones");
    assert!(cx.debug_bounds("list-message").is_none());
}

/// A long table shows the highlighted row again, wherever a sort has put it.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_sort_brings_the_highlight_into_view(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = open(cx).await;
    let many = (0..300).map(|n| pod(&format!("pod-{n:03}"), "Running", n, "x"));
    cluster.set_rows("", "pods", many.collect());
    cx.run_until_parked();
    keys(&mut cx, "down");
    assert_eq!(highlighted(&shell, &cx).as_deref(), Some("pod-000"));
    keys(&mut cx, "s up enter s down down down down down enter"); // youngest first
    assert_eq!(shown(&shell, &cx)[0], "pod-299");
    cx.run_until_parked();
    assert!(cx.debug_bounds("row-pod-000").is_some(), "the last row now");
    // Without a highlight on screen a filter starts at the top.
    keys(&mut cx, "/");
    type_in(&mut cx, "pod-2");
    assert!(cx.debug_bounds("row-pod-299").is_some());
}

async fn open_events(
    cx: &mut TestAppContext,
    rows: Vec<Row>,
) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.set_rows("", "events", rows);
    keys(&mut cx, ": e v enter");
    (shell, cx, cluster)
}

fn type_menu(titles: &[&str], at: usize) -> Option<(Tool, Vec<String>, usize)> {
    let titles = titles.iter().map(|title| title.to_string()).collect();
    Some((Tool::Status, titles, at))
}

#[gpui_kit::test]
async fn demo_endpoint_slices_are_searched_by_service_label(cx: &mut TestAppContext) {
    let (shell, mut cx, _cluster) = common::open_staging(cx).await;
    keys(&mut cx, ": e p s enter");
    assert_eq!(
        shown(&shell, &cx),
        [
            "checkout-7d9f",
            "ledger-5c4b",
            "notifier-58cc",
            "refunds-9c6f"
        ]
    );
    keys(&mut cx, "/");
    type_in(&mut cx, "kubernetes.io/service-name=refunds");
    assert_eq!(shown(&shell, &cx), ["refunds-9c6f"]);
}

#[gpui_kit::test]
async fn events_are_filtered_by_type(cx: &mut TestAppContext) {
    let rows = vec![
        common::event("cart.1", "payments", Some("Warning")),
        common::event("checkout.2", "payments", Some("Normal")),
    ];
    let (shell, mut cx, cluster) = open_events(cx, rows).await;
    assert_eq!(shown(&shell, &cx), ["cart.1", "checkout.2"]);
    let asked = cluster.watches();

    keys(&mut cx, "f");
    assert_eq!(
        menu(&shell, &cx),
        type_menu(&["Any type", "Normal", "Warning"], 0)
    );
    keys(&mut cx, "down enter");
    assert_eq!(shown(&shell, &cx), ["checkout.2"]);
    keys(&mut cx, "f down enter");
    assert_eq!(shown(&shell, &cx), ["cart.1"]);
    keys(&mut cx, "escape");
    assert_eq!(shown(&shell, &cx), ["cart.1", "checkout.2"]);
    assert_eq!(cluster.watches(), asked);
}

#[gpui_kit::test]
async fn the_key_help_names_the_type(cx: &mut TestAppContext) {
    let rows = vec![common::event("cart.1", "payments", Some("Warning"))];
    let (shell, mut cx, _) = open_events(cx, rows).await;
    let has = |cx: &mut VisualTestContext, key: (&str, &str)| {
        let keys = cx.update(|window, cx| shell.read(cx).key_bar(window, cx));
        keys.contains(&key)
    };
    assert!(has(&mut cx, ("f", "Type")));
    assert!(!has(&mut cx, ("f", "Status")));
    keys(&mut cx, ": p o enter");
    assert!(has(&mut cx, ("f", "Status")));
    assert!(!has(&mut cx, ("f", "Type")));
}

#[gpui_kit::test]
async fn a_type_stays_in_force_as_a_status_does(cx: &mut TestAppContext) {
    let rows = vec![
        common::event("cart.1", "payments", Some("Warning")),
        common::event("checkout.2", "payments", Some("Normal")),
    ];
    let (shell, mut cx, cluster) = open_events(cx, rows).await;
    let filtered = |cx: &mut VisualTestContext| {
        let keys = cx.update(|window, cx| shell.read(cx).key_bar(window, cx));
        keys.contains(&("esc", "Clear filters"))
    };

    keys(&mut cx, "f down enter");
    assert_eq!(shown(&shell, &cx), ["checkout.2"]);
    keys(&mut cx, "r");
    assert_eq!(shown(&shell, &cx), ["checkout.2"]);
    keys(&mut cx, "cmd-r");
    assert_eq!(shown(&shell, &cx), ["checkout.2"]);

    cluster.set_rows(
        "",
        "events",
        vec![common::event("cart.1", "payments", Some("Warning"))],
    );
    cx.run_until_parked();
    assert!(shown(&shell, &cx).is_empty());
    keys(&mut cx, "f");
    assert_eq!(
        menu(&shell, &cx),
        type_menu(&["Any type", "Warning", "Normal"], 2)
    );
    keys(&mut cx, "up up enter");
    assert_eq!(shown(&shell, &cx), ["cart.1"]);

    // Another kind drops it.
    keys(&mut cx, "f down enter");
    assert!(filtered(&mut cx));
    keys(&mut cx, ": p o enter");
    assert!(!filtered(&mut cx));
    keys(&mut cx, ": e v enter");
    assert!(!filtered(&mut cx));

    // Another scope drops it.
    keys(&mut cx, "f down enter");
    assert!(filtered(&mut cx));
    keys(&mut cx, "n up up enter");
    assert!(!filtered(&mut cx));

    // Another context drops it.
    keys(&mut cx, "f down enter");
    assert!(filtered(&mut cx));
    keys(&mut cx, "cmd-k down enter");
    assert!(!filtered(&mut cx));
}

#[gpui_kit::test]
async fn types_of_all_namespaces_whose_columns_differ(cx: &mut TestAppContext) {
    for bare in [None, Some("Reason")] {
        let mut first = common::event("default-bare.1", "default", None);
        if let Some(title) = bare {
            first.extra = Extra {
                columns: [Column::new(title, false)].into(),
                cells: vec!["BackOff".into()],
            };
        }
        let rows = vec![
            first,
            common::event("payments-warning.1", "payments", Some("Warning")),
            common::event("payments-normal.1", "payments", Some("Normal")),
        ];
        let (shell, mut cx, _) = open_events(cx, rows).await;
        keys(&mut cx, "n up up enter");
        assert_eq!(shown(&shell, &cx).len(), 3, "{bare:?}");
        keys(&mut cx, "f");
        assert_eq!(
            menu(&shell, &cx),
            type_menu(&["Any type", "Normal", "Warning"], 0),
            "{bare:?}"
        );
        keys(&mut cx, "down down enter");
        assert_eq!(shown(&shell, &cx), ["payments-warning.1"], "{bare:?}");
        keys(&mut cx, "f up up enter");
        assert_eq!(shown(&shell, &cx).len(), 3, "{bare:?}");
    }
}

#[gpui_kit::test]
async fn events_without_a_type_offer_any_type_and_the_active_one(cx: &mut TestAppContext) {
    let bare = common::event("bare.1", "payments", None);
    let (shell, mut cx, cluster) = open_events(cx, vec![bare.clone()]).await;
    keys(&mut cx, "f");
    assert_eq!(menu(&shell, &cx), type_menu(&["Any type"], 0));
    keys(&mut cx, "escape");
    assert_eq!(shown(&shell, &cx), ["bare.1"]);

    cluster.set_rows(
        "",
        "events",
        vec![
            common::event("cart.1", "payments", Some("Warning")),
            common::event("checkout.2", "payments", Some("Normal")),
        ],
    );
    cx.run_until_parked();
    keys(&mut cx, "f down down enter");
    assert_eq!(shown(&shell, &cx), ["cart.1"]);

    let active = || type_menu(&["Any type", "Warning"], 1);
    cluster.set_rows("", "events", vec![]);
    cx.run_until_parked();
    assert!(shown(&shell, &cx).is_empty());
    keys(&mut cx, "f");
    assert_eq!(menu(&shell, &cx), active());
    keys(&mut cx, "escape");

    cluster.set_rows("", "events", vec![bare]);
    cx.run_until_parked();
    assert!(shown(&shell, &cx).is_empty());
    keys(&mut cx, "f");
    assert_eq!(menu(&shell, &cx), active());
    keys(&mut cx, "up enter");
    assert_eq!(shown(&shell, &cx), ["bare.1"]);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_narrow_window_filters_by_type_too(cx: &mut TestAppContext) {
    let long = |name: &str, kind: &str| {
        let mut row = common::event(name, "payments", Some(kind));
        row.extra.cells[0] = "2026-01-01".into();
        row
    };
    let warning = long(&"w".repeat(80), "Warning");
    let normal = long(&"n".repeat(80), "Normal");
    let (shell, mut cx, _) = open_events(cx, vec![warning, normal]).await;

    cx.simulate_resize(size(px(1_600.), px(600.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("sort-type").is_some());

    cx.simulate_resize(size(px(640.), px(480.)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("sort-type").is_none(),
        "the Type column is gone"
    );
    keys(&mut cx, "f down enter");
    assert_eq!(shown(&shell, &cx), ["n".repeat(80)]);
}

#[gpui_kit::test]
async fn a_type_that_is_not_of_an_event_is_no_filter(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = common::open_staging(cx).await;
    keys(&mut cx, ": s v c enter");
    keys(&mut cx, "f");
    assert_eq!(menu(&shell, &cx), None);
    let keys = cx.update(|window, cx| shell.read(cx).key_bar(window, cx));
    assert!(!keys.iter().any(|(key, _)| *key == "f"));
}
