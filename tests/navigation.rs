mod common;

#[test]
fn namespaced_selection_requests_active_namespace() {
    let nav = common::staging_payments();
    assert_eq!(nav.request_namespace(), Some("payments"));
}

#[test]
fn cluster_scoped_detour_preserves_namespace_and_context() {
    let mut nav = common::staging_payments();

    nav.select(common::nodes());
    assert_eq!(nav.request_namespace(), None);
    assert_eq!(nav.namespace, "payments");

    nav.select(common::configmaps());
    assert_eq!(nav.request_namespace(), Some("payments"));
    assert_eq!(nav.context, "staging");
    assert_eq!(nav.selected.plural, "configmaps");
}
