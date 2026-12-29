mod common;

use gpui_kit::TestAppContext;
use kybernetra::catalog::Resource;
use kybernetra::session::{CatalogState, ListState};

fn find(items: &[Resource], group: &str, plural: &str) -> Resource {
    items
        .iter()
        .find(|r| r.group == group && r.plural == plural)
        .cloned()
        .expect("fixture kind exists")
}

#[gpui_kit::test]
async fn shell_starts_in_staging_payments_deployments(cx: &mut TestAppContext) {
    let (shell, cx) = common::open_shell(cx).await;
    shell.read_with(&cx, |shell, _| {
        let nav = shell.navigation().expect("connected");
        assert_eq!(nav.context, "staging (demo)");
        assert_eq!(nav.request_namespaces(), [Some("payments")]);
        assert_eq!(nav.selected.plural, "deployments");
    });
}

#[gpui_kit::test]
async fn sidebar_select_updates_table_rows(cx: &mut TestAppContext) {
    let (shell, mut cx) = common::open_shell(cx).await;
    let configmaps = shell.read_with(&cx, |shell, _| match shell.session().catalog() {
        CatalogState::Ready(items) => find(items, "", "configmaps"),
        other => panic!("catalog not ready: {other:?}"),
    });
    shell.update(&mut cx, |shell, cx| shell.select(configmaps, cx));
    cx.run_until_parked();

    shell.read_with(&cx, |shell, _| {
        let nav = shell.navigation().expect("connected");
        assert_eq!(nav.selected.plural, "configmaps");
        assert_eq!(nav.request_namespaces(), [Some("payments")]);
        assert_eq!(nav.context, "staging (demo)");
        let ListState::Ready(rows) = shell.session().list() else {
            panic!("rows not loaded: {:?}", shell.session().list());
        };
        let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names[..2], ["checkout-config", "ledger-config"]);
    });
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn sidebar_lists_replicasets_and_services(cx: &mut TestAppContext) {
    let (_shell, mut cx) = common::open_shell(cx).await;
    for entry in ["kind-deployments", "kind-replicasets", "kind-services"] {
        assert!(
            cx.debug_bounds(entry).is_some(),
            "{entry} is in the sidebar"
        );
    }
}
