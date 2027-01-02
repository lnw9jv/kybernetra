mod common;

use std::sync::Arc;

use gpui_kit::{TestAppContext, VisualTestContext};
use kybernetra::cluster::{Access, Restriction};
use kybernetra_app::yaml::Stage;
use kybernetra_cluster::mock;
use kybernetra_cluster::settings::Store;

fn keys(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        cx.simulate_modifiers_change(gpui_kit::Modifiers::none());
    }
}

#[gpui_kit::test]
async fn a_read_only_build_blocks_every_write(cx: &mut TestAppContext) {
    let (contexts, connector) = mock::demo();
    let cluster = connector.cluster(&contexts[0]).expect("staging cluster");
    cluster.set_clock(common::RECEIVED);
    let (shell, mut cx) =
        common::open_with_store(cx, contexts, Arc::new(connector), Store::temp()).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();

    assert_eq!(
        shell.read_with(&cx, |s, _| s.access().clone()),
        Access::Restricted(Restriction::Build)
    );
    assert_eq!(
        shell.read_with(&cx, |s, _| s.policy_text()),
        "This build of Kybernetra is read-only."
    );
    assert!(cx.debug_bounds("sidebar-policy-action").is_none());
    assert!(cx.debug_bounds("sidebar-production-action").is_none());

    // `e` in the YAML view makes no draft.
    keys(&mut cx, "down y");
    keys(&mut cx, "e");
    assert_eq!(
        shell.read_with(&cx, |s, cx| s.yaml_summary(cx).unwrap().stage),
        Stage::View
    );
    keys(&mut cx, "escape");

    // `t` in a Pod's details opens no picker of containers.
    keys(&mut cx, ": p o enter down enter");
    keys(&mut cx, "t");
    let (containers, status) = shell
        .read_with(&cx, |s, _| s.picking())
        .expect("refused picker");
    assert!(containers.is_empty());
    assert!(status.is_some());
    keys(&mut cx, "escape");

    // Cmd-L changes nothing either.
    keys(&mut cx, "cmd-l");
    assert_eq!(
        shell.read_with(&cx, |s, _| s.access().clone()),
        Access::Restricted(Restriction::Build)
    );
    // Nor does Cmd-P mark the cluster.
    keys(&mut cx, "cmd-p");
    assert!(!shell.read_with(&cx, |s, _| s.production()));
    assert_eq!(cluster.dry_runs(), 0);
    assert_eq!(cluster.applies(), 0);
    assert!(cluster.exec_requests().is_empty());
}
