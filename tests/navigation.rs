mod common;

use kybernetra::navigation::{MAX_NAMESPACES, Scope};

#[test]
fn namespaced_selection_requests_active_namespace() {
    let nav = common::staging_payments();
    assert_eq!(nav.request_namespaces(), [Some("payments")]);
}

#[test]
fn cluster_scoped_detour_preserves_namespace_and_context() {
    let mut nav = common::staging_payments();

    nav.select(common::nodes());
    assert_eq!(nav.request_namespaces(), [None]);
    assert_eq!(nav.scope, Scope::one("payments"));

    nav.select(common::configmaps());
    assert_eq!(nav.request_namespaces(), [Some("payments")]);
    assert_eq!(nav.context, "staging");
    assert_eq!(nav.selected.plural, "configmaps");
}

#[test]
fn all_namespaces_hold_only_for_a_namespaced_kind() {
    let mut nav = common::staging_payments();
    nav.scope = Scope::All;
    assert!(nav.mixes_namespaces());
    assert_eq!(nav.request_namespaces(), [None]);
    nav.select(common::nodes());
    assert!(!nav.mixes_namespaces());
}

#[test]
fn several_namespaces_are_requested_one_by_one() {
    let names = |count| (0..count).map(|ix| format!("ns-{ix}")).collect();
    assert_eq!(Scope::of(names(0)), None);
    assert_eq!(Scope::of(names(MAX_NAMESPACES + 1)), None);
    assert!(Scope::of(names(MAX_NAMESPACES)).is_some());

    let mut nav = common::staging_payments();
    assert!(!nav.mixes_namespaces());
    nav.scope = Scope::of(["b".into(), "a".into(), "b".into()].into()).unwrap();
    assert_eq!(nav.request_namespaces(), [Some("a"), Some("b")]);
    assert!(nav.mixes_namespaces());
    nav.select(common::nodes());
    assert_eq!(nav.request_namespaces(), [None]);
    assert!(!nav.mixes_namespaces());
}
