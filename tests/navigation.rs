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
    assert_eq!(nav.namespace.as_deref(), Some("payments"));

    nav.select(common::configmaps());
    assert_eq!(nav.request_namespace(), Some("payments"));
    assert_eq!(nav.context, "staging");
    assert_eq!(nav.selected.plural, "configmaps");
}

#[test]
fn all_namespaces_hold_only_for_a_namespaced_kind() {
    let mut nav = common::staging_payments();
    nav.namespace = None;
    assert!(nav.shows_all_namespaces());
    assert_eq!(nav.request_namespace(), None);
    nav.select(common::nodes());
    assert!(!nav.shows_all_namespaces());
}
