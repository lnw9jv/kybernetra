mod common;

use futures::executor::block_on;
use gpui_kit::TestAppContext;
use kybernetra::catalog::Resource;
use kybernetra::session::{CatalogState, ListState, Session, Skipped};
use kybernetra_app::shell::status_line;
use kybernetra_cluster::Connector as _;
use kybernetra_cluster::mock::demo;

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
        assert_eq!(nav.request_namespace(), Some("payments"));
        assert_eq!(nav.selected.plural, "deployments");
    });
}

/// The demo `staging` catalog, as discovery returns it.
fn staging_catalog() -> Vec<Resource> {
    let (contexts, connector) = demo();
    let backend = block_on(connector.connect(&contexts[0])).expect("demo connects");
    block_on(backend.discover())
        .expect("demo discovers")
        .resources
}

#[test]
fn status_line_tracks_scope() {
    let items = staging_catalog();
    let mut session = Session::default();
    assert_eq!(
        status_line(&session),
        "Cluster \u{2014}   Namespace \u{2014}   View \u{2014}"
    );

    let ticket = session.choose_context("staging (demo)", "payments");
    assert_eq!(
        status_line(&session),
        "Cluster staging (demo)   Namespace payments   View \u{2014}",
        "chosen, catalog not loaded yet: the namespace is already known"
    );
    session.apply_discovery(ticket, Ok(items.clone().into()), Skipped::default());
    assert_eq!(
        status_line(&session),
        "Cluster staging (demo)   Namespace payments   View deployments"
    );
    session.select(find(&items, "", "nodes"));
    assert_eq!(
        status_line(&session),
        "Cluster staging (demo)   Namespace \u{2014}   View nodes"
    );
    session.select(find(&items, "a.example", "widgets"));
    assert_eq!(
        status_line(&session),
        "Cluster staging (demo)   Namespace payments   View widgets (a.example)"
    );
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
        assert_eq!(nav.request_namespace(), Some("payments"));
        assert_eq!(nav.context, "staging (demo)");
        let ListState::Ready(rows) = shell.session().list() else {
            panic!("rows not loaded: {:?}", shell.session().list());
        };
        let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["checkout-config", "ledger-config"]);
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
