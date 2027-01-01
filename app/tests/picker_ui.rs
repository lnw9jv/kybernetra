mod common;

use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};
use kybernetra_app::shell::Shell;

fn focus_table(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let handle = shell.read(cx).table_focus().clone();
        handle.focus(window, cx);
    });
}

fn plural_and_group(shell: &Entity<Shell>, cx: &VisualTestContext) -> (String, String) {
    shell.read_with(cx, |shell, _| {
        let selected = &shell.navigation().expect("connected").selected;
        (selected.plural.clone(), selected.group.clone())
    })
}

fn picker_open(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |shell, _| shell.picker().is_some())
}

fn highlighted_group(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| {
        shell
            .picker()
            .and_then(|picker| picker.highlighted())
            .map(|resource| resource.group.clone())
    })
}

fn deployments() -> (String, String) {
    ("deployments".into(), "apps".into())
}

#[gpui_kit::test]
async fn colon_opens_picker(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    focus_table(&shell, &mut cx);

    cx.simulate_keystrokes(":");

    assert!(picker_open(&shell, &cx));
    assert_eq!(plural_and_group(&shell, &cx), deployments());
}

#[gpui_kit::test]
async fn shifted_semicolon_opens_picker(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    focus_table(&shell, &mut cx);

    // How macOS reports a typed colon: key `;` with shift, producing `:`.
    cx.simulate_keystrokes("shift-;->:");

    assert!(picker_open(&shell, &cx));
}

#[gpui_kit::test]
async fn typed_cm_enter_opens_configmaps(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    focus_table(&shell, &mut cx);

    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    cx.simulate_keystrokes("enter");

    assert!(!picker_open(&shell, &cx));
    shell.read_with(&cx, |shell, _| {
        let nav = shell.navigation().expect("connected");
        assert_eq!(nav.selected.plural, "configmaps");
        assert_eq!(nav.context, "staging (demo)");
        assert_eq!(nav.request_namespaces(), [Some("payments")]);
    });
    let focused = cx.update(|window, cx| shell.read(cx).table_focus().is_focused(window));
    assert!(focused, "a confirmed kind change focuses the table");
}

#[gpui_kit::test]
async fn arrows_preview_and_escape_cancels(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    focus_table(&shell, &mut cx);

    cx.simulate_keystrokes(":");
    cx.simulate_input("wd");
    assert_eq!(highlighted_group(&shell, &cx).as_deref(), Some("a.example"));
    cx.simulate_keystrokes("down");
    assert_eq!(highlighted_group(&shell, &cx).as_deref(), Some("b.example"));
    assert_eq!(plural_and_group(&shell, &cx), deployments());
    cx.simulate_keystrokes("up");
    assert_eq!(highlighted_group(&shell, &cx).as_deref(), Some("a.example"));
    cx.simulate_keystrokes("escape");

    assert!(!picker_open(&shell, &cx));
    assert_eq!(plural_and_group(&shell, &cx), deployments());
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn click_selects_row(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    focus_table(&shell, &mut cx);

    cx.simulate_keystrokes(":");
    cx.simulate_input("wd");
    let row = cx
        .debug_bounds("suggestion-1")
        .expect("second suggestion is rendered");
    cx.simulate_click(row.center(), Modifiers::none());

    assert!(!picker_open(&shell, &cx));
    assert_eq!(
        plural_and_group(&shell, &cx),
        ("widgets".into(), "b.example".into())
    );
}

#[gpui_kit::test]
async fn colon_in_query_is_text(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    focus_table(&shell, &mut cx);

    cx.simulate_keystrokes(":");
    cx.simulate_keystrokes(":");

    assert!(picker_open(&shell, &cx));
    let query = shell.read_with(&cx, |shell, cx| {
        shell
            .picker_input()
            .map(|input| input.read(cx).value().to_string())
    });
    assert_eq!(query.as_deref(), Some(":"));
}

#[gpui_kit::test]
async fn reopens_after_cancel(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    focus_table(&shell, &mut cx);

    cx.simulate_keystrokes(":");
    cx.simulate_keystrokes("escape");
    assert!(!picker_open(&shell, &cx));
    cx.simulate_keystrokes(":");

    assert!(picker_open(&shell, &cx));
}

#[gpui_kit::test]
async fn focus_moving_away_closes_picker(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    focus_table(&shell, &mut cx);

    cx.simulate_keystrokes(":");
    // Focus moves without a click or a key the picker handles.
    focus_table(&shell, &mut cx);

    assert!(!picker_open(&shell, &cx));
    assert_eq!(plural_and_group(&shell, &cx), deployments());
    cx.simulate_keystrokes(":");
    assert!(picker_open(&shell, &cx), "`:` opens a fresh picker");
}

#[gpui_kit::test]
async fn colon_works_right_after_launch(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;

    cx.simulate_keystrokes(":");

    assert!(picker_open(&shell, &cx));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn sidebar_click_closes_open_picker_without_navigating(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;

    cx.simulate_keystrokes(":");
    cx.simulate_input("wd");
    let row = cx
        .debug_bounds("kind-configmaps")
        .expect("sidebar row is rendered");
    cx.simulate_click(row.center(), Modifiers::none());

    assert!(!picker_open(&shell, &cx), "the click dismisses the picker");
    assert_eq!(plural_and_group(&shell, &cx), deployments(), "and no more");
    cx.simulate_keystrokes(":");
    assert!(
        picker_open(&shell, &cx),
        "keyboard still works after a click"
    );
    cx.simulate_keystrokes("escape");

    // The next click is an ordinary one.
    cx.simulate_click(row.center(), Modifiers::none());
    assert_eq!(
        plural_and_group(&shell, &cx),
        ("configmaps".into(), "".into())
    );
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn table_click_closes_open_picker(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;

    cx.simulate_keystrokes(":");
    cx.simulate_input("wd");
    let table = cx
        .debug_bounds("resource-table")
        .expect("resource table is rendered");
    cx.simulate_click(table.center(), Modifiers::none());

    assert!(
        !picker_open(&shell, &cx),
        "an outside click dismisses the picker"
    );
    assert_eq!(plural_and_group(&shell, &cx), deployments());
    cx.simulate_keystrokes(":");
    assert!(
        picker_open(&shell, &cx),
        "keyboard still works after the click"
    );
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn tabbing_out_closes_picker(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;

    for key in ["tab", "shift-tab"] {
        focus_table(&shell, &mut cx);
        cx.simulate_keystrokes(":");
        cx.simulate_input("wd");
        cx.simulate_keystrokes(key);

        assert!(
            !picker_open(&shell, &cx),
            "{key} moves focus out and closes the picker"
        );
        assert_eq!(plural_and_group(&shell, &cx), deployments(), "{key}");

        // Gone from the screen too, or the next Tab would take the keys into it.
        cx.run_until_parked();
        assert!(cx.debug_bounds("picker").is_none(), "{key} leaves it drawn");
        cx.simulate_keystrokes("tab :");
        assert!(
            picker_open(&shell, &cx),
            "{key}, then tab: the keys are lost"
        );
        cx.simulate_keystrokes("escape");
    }
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn escape_cancels_after_clicking_picker_padding(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    cx.simulate_keystrokes(":");
    cx.simulate_input("wd");

    let picker = cx.debug_bounds("picker").expect("picker is rendered");
    let inside_padding = picker.origin + gpui_kit::point(gpui_kit::px(4.), gpui_kit::px(4.));
    cx.simulate_click(inside_padding, Modifiers::default());
    assert!(picker_open(&shell, &cx), "clicking inside keeps the picker");
    cx.simulate_input("x");
    let query = shell.read_with(&cx, |shell, cx| {
        shell.picker_input().unwrap().read(cx).value().to_string()
    });
    assert_eq!(query, "wdx", "typing still reaches the query");

    cx.simulate_keystrokes("escape");
    assert!(!picker_open(&shell, &cx));
    assert_eq!(plural_and_group(&shell, &cx), deployments());
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn escape_cancels_after_clicking_no_match_text(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    cx.simulate_keystrokes(":");
    cx.simulate_input("zzz");

    let empty = cx.debug_bounds("picker-empty").expect("no-match row");
    cx.simulate_click(empty.center(), Modifiers::default());
    assert!(picker_open(&shell, &cx), "clicking inside keeps the picker");

    cx.simulate_keystrokes("escape");
    assert!(!picker_open(&shell, &cx));
    assert_eq!(plural_and_group(&shell, &cx), deployments());
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn escape_cancels_after_right_clicking_inside_picker(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    cx.simulate_keystrokes(":");
    cx.simulate_input("zzz");

    let empty = cx
        .debug_bounds("picker-empty")
        .expect("no-match row")
        .center();
    cx.simulate_mouse_down(empty, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(empty, MouseButton::Right, Modifiers::default());
    assert!(
        picker_open(&shell, &cx),
        "right-clicking inside keeps the picker"
    );

    cx.simulate_keystrokes("escape");
    assert!(!picker_open(&shell, &cx));
    assert_eq!(plural_and_group(&shell, &cx), deployments());
}

fn picker_plurals(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |shell, _| {
        shell
            .picker()
            .map(|picker| picker.matches().iter().map(|r| r.plural.clone()).collect())
            .unwrap_or_default()
    })
}

#[gpui_kit::test]
async fn demo_aliases_open_rs_and_svc(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    focus_table(&shell, &mut cx);

    // `s` reaches the new Service kind, and Escape leaves the view alone.
    cx.simulate_keystrokes(":");
    cx.simulate_input("s");
    assert!(picker_plurals(&shell, &cx).contains(&"services".to_string()));
    cx.simulate_keystrokes("escape");
    assert!(!picker_open(&shell, &cx));
    assert_eq!(plural_and_group(&shell, &cx), deployments());

    cx.simulate_keystrokes(":");
    cx.simulate_input("rs");
    assert_eq!(picker_plurals(&shell, &cx), ["replicasets"]);
    cx.simulate_keystrokes("enter");
    assert_eq!(
        plural_and_group(&shell, &cx),
        ("replicasets".into(), "apps".into())
    );

    cx.simulate_keystrokes(":");
    cx.simulate_input("svc");
    assert_eq!(picker_plurals(&shell, &cx), ["services"]);
    cx.simulate_keystrokes("enter");
    assert_eq!(
        plural_and_group(&shell, &cx),
        ("services".into(), String::new())
    );
    shell.read_with(&cx, |shell, _| {
        let nav = shell.navigation().expect("connected");
        assert_eq!(nav.context, "staging (demo)");
        assert_eq!(nav.request_namespaces(), [Some("payments")]);
    });
}

#[gpui_kit::test]
async fn endpointslices_are_reached_by_eps(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    focus_table(&shell, &mut cx);

    cx.simulate_keystrokes(":");
    cx.simulate_input("eps");
    assert_eq!(picker_plurals(&shell, &cx), ["endpointslices"]);
    cx.simulate_keystrokes("enter");
    assert_eq!(
        plural_and_group(&shell, &cx),
        ("endpointslices".into(), "discovery.k8s.io".into())
    );
    shell.read_with(&cx, |shell, _| {
        let nav = shell.navigation().expect("connected");
        assert_eq!(nav.request_namespaces(), [Some("payments")]);
    });
}

#[gpui_kit::test]
async fn an_empty_catalog_opens_no_picker_that_could_not_close(cx: &mut TestAppContext) {
    use kybernetra_cluster::mock::{MockCluster, MockConnector};
    use kybernetra_cluster::{ContextEntry, Source};
    let entry = ContextEntry {
        name: "bare".into(),
        cluster: "bare".into(),
        namespace: "payments".into(),
        source: Source::Demo,
        current: false,
    };
    let mut connector = MockConnector::new();
    connector.add(&entry, MockCluster::new(vec![]));
    let (shell, mut cx) = common::open_with(cx, vec![entry], std::sync::Arc::new(connector)).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    focus_table(&shell, &mut cx);

    cx.simulate_keystrokes(":");

    assert!(!picker_open(&shell, &cx), "Escape could not have closed it");
}

/// Looking a name up in another app must not throw away what was typed.
#[gpui_kit::test]
async fn switching_to_another_app_keeps_the_picker_and_its_query(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes(":");
    cx.simulate_input("wi");

    cx.deactivate_window();
    cx.run_until_parked();
    assert!(picker_open(&shell, &cx));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.simulate_input("d");

    let query = shell.read_with(&cx, |shell, cx| {
        shell
            .picker_input()
            .map(|input| input.read(cx).value().to_string())
    });
    assert_eq!(query.as_deref(), Some("wid"));
}

fn highlighted_row(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| {
        shell.highlighted_row().map(|row| row.name.clone())
    })
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn arrows_work_after_a_sidebar_click_dismisses_the_picker(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    cx.simulate_keystrokes("down");

    cx.simulate_keystrokes(":");
    let row = cx.debug_bounds("kind-pods").expect("sidebar row");
    cx.simulate_click(row.center(), Modifiers::none());
    assert!(!picker_open(&shell, &cx));
    cx.simulate_keystrokes("down");

    assert_eq!(highlighted_row(&shell, &cx).as_deref(), Some("ledger"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn arrows_work_after_a_click_on_empty_sidebar_space(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    cx.simulate_keystrokes("down");

    let sidebar = cx.debug_bounds("sidebar").expect("sidebar");
    let empty = point(sidebar.center().x, sidebar.bottom() - px(5.));
    cx.simulate_click(empty, Modifiers::none());
    cx.simulate_keystrokes("down");

    assert_eq!(highlighted_row(&shell, &cx).as_deref(), Some("ledger"));
}

/// The click that only dismissed the picker is used up; the next one is not.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_click_after_a_dismissal_on_empty_space_is_not_lost(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;

    cx.simulate_keystrokes(":");
    let table = cx.debug_bounds("resource-table").expect("table");
    let empty = point(table.right() - px(5.), table.bottom() - px(5.));
    cx.simulate_click(empty, Modifiers::none());
    assert!(!picker_open(&shell, &cx));

    let row = cx.debug_bounds("kind-pods").expect("sidebar row");
    cx.simulate_click(row.center(), Modifiers::none());

    assert_eq!(plural_and_group(&shell, &cx).0, "pods");
}

/// Centred as it opens. The list gets shorter while a name is typed, and the
/// query must not move under the eyes.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_picker_opens_in_the_middle_and_stays_there(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    focus_table(&shell, &mut cx);
    for (width, height) in [(800., 600.), (1_200., 900.), (1_600., 1_000.)] {
        cx.simulate_resize(gpui_kit::size(px(width), px(height)));
        cx.simulate_keystrokes(":");
        cx.run_until_parked();
        let opened = cx.debug_bounds("picker").unwrap();
        let off = opened.center() - point(px(width / 2.), px(height / 2.));
        assert!(off.x.abs() <= px(1.), "{width}: {off:?}");
        assert!(off.y.abs() <= px(8.), "{height}: {off:?}");
        for typed in ["wd", "zzz"] {
            cx.simulate_input(typed);
            cx.run_until_parked();
            let now = cx.debug_bounds("picker").unwrap();
            assert_eq!(now.origin, opened.origin, "after {typed}");
        }
        cx.simulate_keystrokes("escape");
    }
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn namespace_selection_changes_the_watch(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    focus_table(&shell, &mut cx);
    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    cx.simulate_keystrokes("enter");
    cx.simulate_keystrokes(":");
    cx.simulate_input("ns");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(cluster.watches().last(), Some(&("namespaces".into(), None)));
    cx.simulate_keystrokes("down enter");
    assert_eq!(
        cluster.watches().last(),
        Some(&("configmaps".into(), Some("default".into())))
    );
    cx.simulate_keystrokes(":");
    cx.simulate_input("ns");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let row = cx.debug_bounds("row-payments").unwrap();
    common::click_at(&mut cx, row.center(), 1);
    assert_eq!(
        cluster.watches().last(),
        Some(&("configmaps".into(), Some("payments".into())))
    );
}
