//! The sidebar's groups.

mod common;

use gpui_kit::{Modifiers, TestAppContext, VisualTestContext};

fn keys(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split_whitespace() {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
    }
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn has(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn groups_open_and_close(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = common::open_staging(cx).await;
    for kind in [
        "kind-deployments",
        "kind-services",
        "kind-configmaps",
        "kind-nodes",
    ] {
        assert!(has(&mut cx, kind), "{kind}");
    }
    assert!(has(&mut cx, "group-a.example"));
    assert!(!has(&mut cx, "kind-widgets (a.example)"), "starts closed");
    click(&mut cx, "group-a.example");
    assert!(has(&mut cx, "kind-widgets (a.example)"));
    assert!(!has(&mut cx, "kind-widgets (b.example)"));
    click(&mut cx, "group-Workloads");
    assert!(!has(&mut cx, "kind-deployments"));
    let selected = shell.read_with(&cx, |s, _| s.navigation().unwrap().selected.plural.clone());
    assert_eq!(selected, "deployments", "only out of sight");
    // The keys stay on the table.
    keys(&mut cx, "down");
    assert!(shell.read_with(&cx, |s, _| s.highlighted_row().is_some()));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn going_to_a_kind_opens_its_group(cx: &mut TestAppContext) {
    let (_shell, mut cx, _) = common::open_staging(cx).await;
    // With the picker, also to the kind already on screen.
    click(&mut cx, "group-Workloads");
    keys(&mut cx, ": d e p l enter");
    assert!(has(&mut cx, "kind-deployments"));
    // By a link, and back.
    click(&mut cx, "group-Config");
    keys(&mut cx, ": p o enter down down enter down enter");
    assert!(has(&mut cx, "kind-configmaps"));
    click(&mut cx, "group-Workloads");
    assert!(!has(&mut cx, "kind-pods"));
    keys(&mut cx, "escape");
    assert!(has(&mut cx, "kind-pods"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn groups_stay_as_they_are_in_another_context(cx: &mut TestAppContext) {
    let (contexts, connector) = kybernetra_cluster::mock::demo();
    let other = connector.cluster(&contexts[1]).unwrap();
    other.delay(std::time::Duration::ZERO);
    let connector = std::sync::Arc::new(connector);
    let (_shell, mut cx) = common::open_with(cx, contexts, connector).await;
    keys(&mut cx, "enter");
    click(&mut cx, "group-Workloads");
    click(&mut cx, "group-a.example");
    keys(&mut cx, "cmd-k down enter");
    assert!(has(&mut cx, "group-slow.example"), "the other context");
    assert!(!has(&mut cx, "kind-deployments"));
    assert!(has(&mut cx, "kind-widgets (a.example)"));
}
