mod common;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use kybernetra::session::Failure;
use kybernetra::topology::TopologyError;
use kybernetra_app::shell::Shell;
use kybernetra_app::yaml::YamlSummary;
use kybernetra_cluster::mock::MockCluster;
use serde_json::json;

fn keys(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
    }
}

fn open_kind(cx: &mut VisualTestContext, query: &str) {
    cx.simulate_keystrokes(":");
    cx.simulate_input(query);
    keys(cx, "enter");
}

fn shown(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<YamlSummary> {
    shell.read_with(cx, |s, cx| s.yaml_summary(cx))
}

fn text(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shown(shell, cx).expect("the YAML view is open").text
}

/// The ConfigMaps table of the staging demo with its first row highlighted.
async fn config_maps(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    open_kind(&mut cx, "cm");
    keys(&mut cx, "down");
    (shell, cx, cluster)
}

fn set_config_map(cluster: &MockCluster, kind: &str, data: serde_json::Value) {
    cluster.set_manifest(
        "",
        "configmaps",
        "checkout-config",
        json!({"apiVersion": "v1", "kind": kind, "data": data,
            "metadata": {"name": "checkout-config", "namespace": "payments"}}),
    );
}

#[gpui_kit::test]
async fn y_on_a_row_shows_its_yaml_and_escape_goes_back(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = config_maps(cx).await;
    keys(&mut cx, "y");
    let view = shown(&shell, &cx).expect("open");
    for part in ["staging (demo)", "payments", "ConfigMap checkout-config"] {
        assert!(view.header.contains(part), "{}", view.header);
    }
    assert!(view.text.contains("name: checkout-config"), "{}", view.text);
    assert!(!view.text.contains("uid"), "{}", view.text);
    keys(&mut cx, "escape");
    assert_eq!(shown(&shell, &cx), None);
    assert!(cx.update(|window, cx| shell.read(cx).table_focus().is_focused(window)));
}

#[gpui_kit::test]
async fn y_in_the_details_panel_returns_to_it(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = common::open_staging(cx).await;
    open_kind(&mut cx, "deploy");
    keys(&mut cx, "down enter y");
    assert!(text(&shell, &cx).contains("kind: Deployment"));
    keys(&mut cx, "escape");
    assert_eq!(shown(&shell, &cx), None);
    assert!(cx.update(|window, cx| shell.read(cx).details_focus().is_focused(window)));
}

#[gpui_kit::test]
async fn a_cluster_scoped_kind_without_a_panel_opens_too(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = common::open_staging(cx).await;
    open_kind(&mut cx, "nodes");
    keys(&mut cx, "down y");
    let view = shown(&shell, &cx).expect("open");
    assert!(view.header.contains("cluster-wide"), "{}", view.header);
    assert!(view.text.contains("name: node-a"), "{}", view.text);
}

#[gpui_kit::test]
async fn y_without_a_highlighted_row_does_nothing(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = common::open_staging(cx).await;
    open_kind(&mut cx, "cm");
    keys(&mut cx, "y");
    assert_eq!(shown(&shell, &cx), None);
}

#[gpui_kit::test]
async fn typing_changes_nothing_and_colon_opens_no_picker(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = config_maps(cx).await;
    keys(&mut cx, "y");
    let before = text(&shell, &cx);
    keys(&mut cx, ": x enter backspace delete tab cmd-x");
    assert_eq!(text(&shell, &cx), before);
    assert!(shell.read_with(&cx, |s, _| s.picker().is_none()));
}

/// The keys of the view must stay letters in the editor's own search field.
#[gpui_kit::test]
async fn letters_typed_into_the_search_are_not_commands(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = config_maps(cx).await;
    keys(&mut cx, "y");
    let reads = cluster.manifest_reads();
    keys(&mut cx, "cmd-f r v :");
    assert_eq!(cluster.manifest_reads(), reads);
    keys(&mut cx, "escape");
    assert!(shown(&shell, &cx).is_some(), "the search closes first");
    keys(&mut cx, "escape");
    assert_eq!(shown(&shell, &cx), None);
}

#[gpui_kit::test]
async fn r_reads_the_object_again(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = config_maps(cx).await;
    keys(&mut cx, "y");
    set_config_map(&cluster, "ConfigMap", json!({"new": "value"}));
    keys(&mut cx, "r");
    assert!(text(&shell, &cx).contains("new: value"));
}

#[gpui_kit::test]
async fn a_failed_read_says_why_and_r_tries_again(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = config_maps(cx).await;
    let status = |shell: &Entity<Shell>, cx: &VisualTestContext| shown(shell, cx).unwrap().status;
    let denied = Failure::Forbidden("cannot read configmaps in payments".into());
    cluster.fail_next_manifest(TopologyError::Failure(denied));
    keys(&mut cx, "y");
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some("Access denied: cannot read configmaps in payments")
    );
    keys(&mut cx, "r");
    assert_eq!(status(&shell, &cx), None);
    cluster.fail_next_manifest(TopologyError::Replaced);
    keys(&mut cx, "r");
    assert_eq!(
        status(&shell, &cx).as_deref(),
        Some("Replaced: a different object now has this name")
    );
    assert_eq!(text(&shell, &cx), "", "the old text is gone");
}

#[gpui_kit::test]
async fn a_secret_is_hidden_until_v(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = config_maps(cx).await;
    set_config_map(&cluster, "Secret", json!({"password": "aHVudGVyMg=="}));
    let hidden = |cx: &VisualTestContext| !text(&shell, cx).contains("aHVudGVyMg");
    keys(&mut cx, "y");
    assert!(hidden(&cx));
    keys(&mut cx, "v");
    assert!(!hidden(&cx));
    keys(&mut cx, "v");
    assert!(hidden(&cx));
    // Reading again starts hidden.
    keys(&mut cx, "v r");
    assert!(hidden(&cx));
}

#[gpui_kit::test]
async fn leaving_cancels_the_read_and_keeps_the_keys(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = config_maps(cx).await;
    let idle = cluster.active_requests();
    let _gate = cluster.hold_manifest();
    keys(&mut cx, "y");
    assert_eq!(
        shown(&shell, &cx).unwrap().status.as_deref(),
        Some("Loading\u{2026}")
    );
    assert_eq!(cluster.active_requests(), idle + 1);
    keys(&mut cx, "escape");
    assert_eq!(cluster.active_requests(), idle);
    keys(&mut cx, "y cmd-r");
    assert_eq!(shown(&shell, &cx), None);
    assert!(cx.update(|window, cx| shell.read(cx).table_focus().is_focused(window)));
    keys(&mut cx, "down y cmd-k down enter");
    assert_eq!(shown(&shell, &cx), None);
    assert_eq!(cluster.active_requests(), 0);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_view_opens_reveals_and_closes_by_mouse(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = config_maps(cx).await;
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        let bounds = cx.debug_bounds(selector).expect("drawn");
        cx.simulate_click(bounds.center(), gpui_kit::Modifiers::none());
        cx.run_until_parked();
    };
    keys(&mut cx, "enter");
    click(&mut cx, "details-yaml");
    assert!(shown(&shell, &cx).is_some());
    assert!(
        cx.debug_bounds("yaml-reveal").is_none(),
        "only for a Secret"
    );
    click(&mut cx, "yaml-close");
    assert_eq!(shown(&shell, &cx), None);
    set_config_map(&cluster, "Secret", json!({"password": "aHVudGVyMg=="}));
    click(&mut cx, "details-yaml");
    click(&mut cx, "yaml-reveal");
    assert!(text(&shell, &cx).contains("aHVudGVyMg"));
}

/// The keys belong to the whole view, not only to the text in it.
#[gpui_kit::test]
async fn the_keys_work_after_tab(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = config_maps(cx).await;
    set_config_map(&cluster, "Secret", json!({"password": "aHVudGVyMg=="}));
    keys(&mut cx, "y tab v");
    assert!(text(&shell, &cx).contains("aHVudGVyMg"));
    let reads = cluster.manifest_reads();
    keys(&mut cx, "tab r");
    assert_eq!(cluster.manifest_reads(), reads + 1);
    keys(&mut cx, "tab escape");
    assert_eq!(shown(&shell, &cx), None);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn escape_works_after_a_click_beside_the_text(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = config_maps(cx).await;
    keys(&mut cx, "y");
    let note = cx.debug_bounds("yaml-status").expect("drawn").center();
    cx.simulate_click(note, gpui_kit::Modifiers::none());
    keys(&mut cx, "escape");
    assert_eq!(shown(&shell, &cx), None);
}
