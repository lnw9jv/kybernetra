mod common;
use common::ApplyCatalog as _;

use std::sync::Arc;

use kybernetra::catalog::Resource;
use kybernetra::navigation::Scope;
use kybernetra::session::{
    CatalogState, DetailState, Failure, LIST_ENDED, ListState, Received, Row, Session, Skipped,
    Ticket, Trouble, WatchUpdate, Why,
};
use kybernetra::topology::ObjectRef;

fn kind(group: &str, plural: &str, namespaced: bool) -> Resource {
    common::resource(group, plural, plural, &[], namespaced)
}

fn catalog(kinds: &[Resource]) -> Result<Arc<[Resource]>, Failure> {
    Ok(kinds.to_vec().into())
}

fn row(name: &str) -> Row {
    Row {
        name: name.into(),
        namespace: Some("ns".into()),
        uid: format!("uid-{name}"),
        ..Default::default()
    }
}

/// A session whose catalog is loaded; returns it with the first list ticket.
fn loaded(kinds: &[Resource]) -> (Session, kybernetra::session::Ticket) {
    let mut session = Session::default();
    let t = session.choose_context("a", "ns");
    let list = session
        .apply_catalog(t, catalog(kinds))
        .expect("catalog accepted");
    (session, list)
}

#[test]
fn stale_catalog_after_switching_away_and_back_is_ignored() {
    let mut session = Session::default();
    let a1 = session.choose_context("a", "ns");
    let b = session.choose_context("b", "ns");
    let a2 = session.choose_context("a", "ns");

    assert!(
        session
            .apply_catalog(a1, catalog(&[kind("", "pods", true)]))
            .is_none()
    );
    assert!(matches!(session.catalog(), CatalogState::Loading));
    assert!(
        session
            .apply_catalog(b, catalog(&[kind("", "pods", true)]))
            .is_none()
    );
    assert!(matches!(session.catalog(), CatalogState::Loading));

    assert!(
        session
            .apply_catalog(a2, catalog(&[common::configmaps()]))
            .is_some()
    );
    assert!(matches!(session.catalog(), CatalogState::Ready(_)));
}

#[test]
fn delayed_a1_catalog_after_a2_is_ready_is_ignored() {
    let old_only = common::resource("old.example", "OldWidget", "oldwidgets", &["ow"], true);
    let pods = kind("", "pods", true);
    let configmaps = common::configmaps();
    let a2_catalog = [configmaps.clone(), pods];

    let mut session = Session::default();
    let a1 = session.choose_context("a", "payments");
    let _b = session.choose_context("b", "orders");
    let a2 = session.choose_context("a", "payments");

    let a2_list = session
        .apply_catalog(a2, catalog(&a2_catalog))
        .expect("a2 catalog accepted");
    let a2_row = Row {
        name: "new".into(),
        namespace: Some("payments".into()),
        uid: "uid-new".into(),
        ..Default::default()
    };
    assert!(session.apply_list(a2_list, WatchUpdate::Snapshot(vec![a2_row.clone()])));

    let before_selection = session.navigation().unwrap().selected.clone();
    assert!(
        session
            .apply_catalog(a1, catalog(std::slice::from_ref(&old_only)))
            .is_none()
    );

    match session.catalog() {
        CatalogState::Ready(items) => {
            assert_eq!(items.as_ref(), &a2_catalog);
            assert!(
                !items
                    .iter()
                    .any(|r| r.plural == "oldwidgets" || r.short_names.iter().any(|s| s == "ow"))
            );
        }
        other => panic!("expected A2 catalog to remain ready, got {other:?}"),
    }
    assert_eq!(session.navigation().unwrap().selected, before_selection);
    assert_eq!(session.list(), &ListState::Ready(vec![a2_row]));
}

#[test]
fn delayed_a1_rows_after_a2_is_ready_are_ignored() {
    let pods = kind("", "pods", true);

    let mut session = Session::default();
    let a1 = session.choose_context("a", "payments");
    let a1_list = session
        .apply_catalog(a1, catalog(std::slice::from_ref(&pods)))
        .expect("a1 catalog accepted");

    let _b = session.choose_context("b", "orders");
    let a2 = session.choose_context("a", "payments");
    let a2_list = session
        .apply_catalog(a2, catalog(std::slice::from_ref(&pods)))
        .expect("a2 catalog accepted");

    let new_row = Row {
        name: "new".into(),
        namespace: Some("payments".into()),
        uid: "uid-new".into(),
        ..Default::default()
    };
    let old_row = Row {
        name: "old".into(),
        namespace: Some("payments".into()),
        uid: "uid-old".into(),
        ..Default::default()
    };
    let next_row = Row {
        name: "next".into(),
        namespace: Some("payments".into()),
        uid: "uid-next".into(),
        ..Default::default()
    };

    assert!(session.apply_list(a2_list, WatchUpdate::Snapshot(vec![new_row.clone()])));
    assert!(!session.apply_list(a1_list, WatchUpdate::Snapshot(vec![old_row])));
    assert_eq!(session.list(), &ListState::Ready(vec![new_row]));

    assert!(session.apply_list(a2_list, WatchUpdate::Snapshot(vec![next_row.clone()])));
    assert_eq!(session.list(), &ListState::Ready(vec![next_row]));
}

/// What is made from the rows is made again when, and only when, it goes up.
#[test]
fn the_revision_goes_up_with_every_change_of_the_list() {
    let (mut session, t1) = loaded(&[kind("", "pods", true), common::configmaps()]);
    let mut last = session.revision();
    let mut moved = |session: &Session| {
        let now = session.revision();
        std::mem::replace(&mut last, now) != now
    };
    assert!(session.apply_list(t1, WatchUpdate::Snapshot(vec![row("x")])));
    assert!(moved(&session));
    let lost = Failure::Disconnected("gone".into());
    assert!(session.apply_list(t1, WatchUpdate::Failed(lost)));
    assert!(moved(&session));
    session.select(common::configmaps());
    assert!(moved(&session));
    assert!(!session.apply_list(t1, WatchUpdate::Snapshot(vec![row("x")])));
    assert!(!moved(&session));
    session.retry();
    assert!(moved(&session));
}

#[test]
fn stale_rows_from_previous_kind_are_ignored() {
    let (mut session, t1) = loaded(&[kind("", "pods", true), common::configmaps()]);
    let t2 = session.select(common::configmaps()).expect("connected");

    assert!(!session.apply_list(t1, WatchUpdate::Snapshot(vec![row("x")])));
    assert_eq!(session.list(), &ListState::Loading);

    assert!(session.apply_list(t2, WatchUpdate::Snapshot(vec![row("y")])));
    assert_eq!(session.list(), &ListState::Ready(vec![row("y")]));
}

#[test]
fn catalog_picks_previous_kind_then_deployments() {
    let pods = kind("", "pods", true);
    let deployments = common::deployments();
    let both = [pods.clone(), deployments.clone()];

    let mut session = Session::default();
    let t = session.choose_context("a", "ns");
    session.apply_catalog(t, catalog(&both));
    assert_eq!(session.navigation().unwrap().selected, deployments);

    session.select(pods.clone());
    let t = session.choose_context("b", "ns");
    session.apply_catalog(t, catalog(&both));
    assert_eq!(session.navigation().unwrap().selected, pods);

    // The remembered kind is missing here, so the default order applies.
    session.select(common::configmaps());
    let t = session.choose_context("c", "ns");
    session.apply_catalog(t, catalog(&both));
    assert_eq!(session.navigation().unwrap().selected, deployments);
}

#[test]
fn catalog_default_order_is_deployments_pods_then_first() {
    let pods = kind("", "pods", true);
    let nodes = common::nodes();

    let (session, _) = loaded(&[nodes.clone(), pods.clone()]);
    assert_eq!(session.navigation().unwrap().selected, pods);

    let (session, _) = loaded(&[nodes.clone(), common::configmaps()]);
    assert_eq!(session.navigation().unwrap().selected, nodes);
}

#[test]
fn previous_kind_matches_group_and_plural() {
    let a = kind("a.example", "widgets", true);
    let b = kind("b.example", "widgets", true);

    let mut session = Session::default();
    let t = session.choose_context("one", "ns");
    session.apply_catalog(t, catalog(&[a.clone(), b.clone()]));
    session.select(b.clone());

    let t = session.choose_context("two", "ns");
    session.apply_catalog(t, catalog(&[a, b.clone()]));
    assert_eq!(session.navigation().unwrap().selected, b);
}

#[test]
fn empty_catalog_leaves_nothing_selected() {
    let mut session = Session::default();
    let t = session.choose_context("a", "ns");

    assert!(session.apply_catalog(t, catalog(&[])).is_none());
    assert!(session.navigation().is_none());
    assert_eq!(session.list(), &ListState::Idle);
    assert!(matches!(session.catalog(), CatalogState::Ready(items) if items.is_empty()));
}

#[test]
fn catalog_failure_is_kept() {
    let mut session = Session::default();
    let t = session.choose_context("a", "ns");

    let f = Failure::Forbidden("cannot discover API resources".into());
    assert!(session.apply_catalog(t, Err(f.clone())).is_none());
    assert!(matches!(session.catalog(), CatalogState::Failed(got) if *got == f));
    assert!(session.navigation().is_none());
}

#[test]
fn choose_context_resets_navigation_and_list() {
    let (mut session, t) = loaded(&[common::deployments()]);
    session.apply_list(t, WatchUpdate::Snapshot(vec![row("x")]));

    session.choose_context("b", "other");
    assert!(session.navigation().is_none());
    assert_eq!(session.list(), &ListState::Idle);
    assert!(matches!(session.catalog(), CatalogState::Loading));
    let target = session.target().expect("target");
    assert_eq!(
        (target.context.as_str(), target.scope.title().as_str()),
        ("b", "other")
    );
}

#[test]
fn applying_a_catalog_starts_loading_rows() {
    let (session, _) = loaded(&[common::deployments()]);
    assert_eq!(session.list(), &ListState::Loading);
}

#[test]
fn empty_snapshot_is_distinct_from_loading() {
    let (mut session, t) = loaded(&[common::deployments()]);
    assert_eq!(session.list(), &ListState::Loading);

    assert!(session.apply_list(t, WatchUpdate::Snapshot(vec![])));
    assert_eq!(session.list(), &ListState::Ready(vec![]));
}

#[test]
fn disconnect_keeps_last_rows() {
    let (mut session, t) = loaded(&[common::deployments()]);
    session.apply_list(t, WatchUpdate::Snapshot(vec![row("a")]));

    session.apply_list(t, WatchUpdate::Failed(Failure::Disconnected("eof".into())));
    assert_eq!(
        session.list(),
        &ListState::Disconnected {
            rows: vec![row("a")],
            reason: "eof".into()
        }
    );

    session.apply_list(t, WatchUpdate::Snapshot(vec![row("b")]));
    assert_eq!(session.list(), &ListState::Ready(vec![row("b")]));
}

#[test]
fn disconnect_before_any_rows_has_none_to_keep() {
    let (mut session, t) = loaded(&[common::deployments()]);
    session.apply_list(t, WatchUpdate::Failed(Failure::Disconnected("eof".into())));
    assert_eq!(
        session.list(),
        &ListState::Disconnected {
            rows: vec![],
            reason: "eof".into()
        }
    );
}

#[test]
fn repeated_disconnects_keep_the_same_rows() {
    let (mut session, t) = loaded(&[common::deployments()]);
    session.apply_list(t, WatchUpdate::Snapshot(vec![row("a")]));
    session.apply_list(t, WatchUpdate::Failed(Failure::Disconnected("one".into())));
    session.apply_list(t, WatchUpdate::Failed(Failure::Disconnected("two".into())));
    assert_eq!(
        session.list(),
        &ListState::Disconnected {
            rows: vec![row("a")],
            reason: "two".into()
        }
    );
}

#[test]
fn forbidden_and_unauthorized_are_failures() {
    let (mut session, t) = loaded(&[common::deployments()]);

    let forbidden = Failure::Forbidden("cannot list deployments".into());
    session.apply_list(t, WatchUpdate::Failed(forbidden.clone()));
    assert_eq!(session.list(), &ListState::Failed(forbidden));

    let unauthorized = Failure::Unauthorized("sign in again".into());
    session.apply_list(t, WatchUpdate::Failed(unauthorized.clone()));
    assert_eq!(session.list(), &ListState::Failed(unauthorized));
}

#[test]
fn select_before_catalog_is_ignored() {
    let mut session = Session::default();
    assert!(session.select(common::configmaps()).is_none());

    session.choose_context("a", "ns");
    assert!(session.select(common::configmaps()).is_none());
    assert!(session.navigation().is_none());
    assert!(matches!(session.catalog(), CatalogState::Loading));
}

#[test]
fn retry_reissues_current_target() {
    let mut session = Session::default();
    let t = session.choose_context("a", "ns");
    session.apply_catalog(t, Err(Failure::Unauthorized("sign in again".into())));

    let again = session.retry().expect("target is set");
    assert!(matches!(session.catalog(), CatalogState::Loading));
    assert!(
        session
            .apply_catalog(t, catalog(&[common::deployments()]))
            .is_none()
    );
    assert!(
        session
            .apply_catalog(again, catalog(&[common::deployments()]))
            .is_some()
    );
}

#[test]
fn retry_without_a_target_does_nothing() {
    assert!(Session::default().retry().is_none());
}

#[test]
fn retry_after_a_list_failure_reloads_the_catalog() {
    let (mut session, t) = loaded(&[common::deployments()]);
    session.apply_list(t, WatchUpdate::Failed(Failure::Unauthorized("x".into())));

    let again = session.retry().expect("target is set");
    assert!(session.navigation().is_none());
    assert_eq!(session.list(), &ListState::Idle);
    assert!(!session.apply_list(t, WatchUpdate::Snapshot(vec![row("old")])));
    assert!(
        session
            .apply_catalog(again, catalog(&[common::deployments()]))
            .is_some()
    );
}

#[test]
fn choosing_a_context_rejects_outstanding_tickets() {
    let (mut session, list) = loaded(&[common::deployments()]);
    let first = session.choose_context("b", "ns");
    session.choose_context("c", "ns");

    assert!(!session.apply_list(list, WatchUpdate::Snapshot(vec![row("x")])));
    assert!(
        session
            .apply_catalog(first, catalog(&[common::deployments()]))
            .is_none()
    );
    assert_eq!(session.list(), &ListState::Idle);
    assert!(session.navigation().is_none());
}

#[test]
fn another_context_keeps_the_remembered_kind() {
    let pods = kind("", "pods", true);
    let both = [pods.clone(), common::deployments()];
    let (mut session, _) = loaded(&both);
    session.select(pods.clone());

    let t = session.choose_context("b", "ns");
    session.apply_catalog(t, catalog(&both));
    assert_eq!(session.navigation().unwrap().selected, pods);
}

#[test]
fn cluster_scoped_kind_keeps_namespace() {
    let (mut session, _) = loaded(&[common::deployments(), common::nodes()]);
    session.select(common::nodes());

    assert_eq!(session.navigation().unwrap().request_namespaces(), [None]);
    assert_eq!(session.target().unwrap().scope, Scope::one("ns"));
    assert_eq!(session.navigation().unwrap().scope, Scope::one("ns"));
}

#[test]
fn a_catalog_ticket_applies_once() {
    let mut session = Session::default();
    let t = session.choose_context("a", "ns");
    let list = session
        .apply_catalog(t, catalog(&[common::deployments()]))
        .unwrap();
    session.apply_list(list, WatchUpdate::Snapshot(vec![row("x")]));

    assert!(
        session
            .apply_catalog(t, catalog(&[kind("", "pods", true)]))
            .is_none()
    );
    assert_eq!(session.list(), &ListState::Ready(vec![row("x")]));
}

#[test]
fn selecting_the_current_kind_changes_nothing() {
    let (mut session, t) = loaded(&[common::deployments(), common::configmaps()]);
    session.apply_list(t, WatchUpdate::Snapshot(vec![row("x")]));

    assert!(session.select(common::deployments()).is_none());
    assert_eq!(session.list(), &ListState::Ready(vec![row("x")]));
    // The first ticket is still the latest one.
    assert!(session.apply_list(t, WatchUpdate::Snapshot(vec![row("y")])));
}

#[test]
fn choosing_the_current_kind_again_restarts_a_failed_watch() {
    let (mut session, t) = loaded(&[common::deployments()]);
    session.apply_list(t, WatchUpdate::Failed(Failure::Forbidden("no".into())));

    let again = session.select(common::deployments()).expect("a new watch");
    assert_ne!(again, t);
    assert_eq!(session.list(), &ListState::Loading);
    assert!(!session.apply_list(t, WatchUpdate::Snapshot(vec![row("late")])));
    assert!(session.apply_list(again, WatchUpdate::Snapshot(vec![row("x")])));
}

#[test]
fn the_same_kind_with_other_display_fields_is_still_the_current_kind() {
    let (mut session, t) = loaded(&[common::deployments()]);
    session.apply_list(t, WatchUpdate::Snapshot(vec![row("x")]));

    let mut again = common::deployments();
    again.short_names = vec!["dp".into()];
    again.singular = "other".into();
    assert!(session.select(again).is_none(), "the watch keeps running");
    assert!(session.apply_list(t, WatchUpdate::Snapshot(vec![row("y")])));
}

#[test]
fn a_default_kind_does_not_replace_the_users_choice() {
    let configmaps = common::configmaps();
    let deployments = common::deployments();

    let mut session = Session::default();
    let t = session.choose_context("a", "ns");
    session.apply_catalog(t, catalog(&[configmaps.clone(), deployments.clone()]));
    session.select(configmaps.clone());

    // B has no configmaps, so the default (deployments) is shown there.
    let t = session.choose_context("b", "ns");
    session.apply_catalog(t, catalog(std::slice::from_ref(&deployments)));
    assert_eq!(session.navigation().unwrap().selected, deployments);

    // Back on a cluster that has configmaps, the user's choice returns.
    let t = session.choose_context("c", "ns");
    session.apply_catalog(t, catalog(&[configmaps.clone(), deployments]));
    assert_eq!(session.navigation().unwrap().selected, configmaps);
}

#[test]
fn clicking_the_current_default_still_counts_as_a_choice() {
    let configmaps = common::configmaps();
    let deployments = common::deployments();

    let mut session = Session::default();
    let t = session.choose_context("a", "ns");
    session.apply_catalog(t, catalog(&[configmaps.clone(), deployments.clone()]));
    session.select(configmaps.clone());

    // B only has deployments, so it is shown by default. Clicking it is a no-op
    // for the list, but it is now the user's choice.
    let t = session.choose_context("b", "ns");
    session.apply_catalog(t, catalog(std::slice::from_ref(&deployments)));
    assert!(session.select(deployments.clone()).is_none());

    let t = session.choose_context("c", "ns");
    session.apply_catalog(t, catalog(&[configmaps, deployments.clone()]));
    assert_eq!(session.navigation().unwrap().selected, deployments);
}

// ---- object detail: origin, tickets, history -------------------------------

mod detail {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use kybernetra::catalog::Resource;
    use kybernetra::session::{
        Back, CatalogState, DetailState, Failure, Row, Session, Ticket, WatchUpdate,
    };
    use kybernetra::topology::{Facts, Input, ObjectRef, Owner, Relation, Snapshot, TopologyError};

    use kybernetra::events::ObjectEvent;

    use super::common::{self, ApplyCatalog as _};

    fn deployments() -> Resource {
        common::resource("apps", "Deployment", "deployments", &["deploy"], true)
    }
    fn replicasets() -> Resource {
        common::resource("apps", "ReplicaSet", "replicasets", &["rs"], true)
    }
    fn catalog() -> Arc<[Resource]> {
        vec![deployments(), replicasets()].into()
    }
    fn obj(resource: Resource, name: &str) -> ObjectRef {
        ObjectRef {
            resource,
            namespace: "ns".into(),
            name: name.into(),
            uid: format!("uid-{name}"),
        }
    }
    fn checkout() -> ObjectRef {
        obj(deployments(), "checkout")
    }
    fn rs(name: &str) -> ObjectRef {
        obj(replicasets(), name)
    }
    fn rows(names: &[&str]) -> Vec<Row> {
        names
            .iter()
            .map(|n| Row {
                name: (*n).into(),
                namespace: Some("ns".into()),
                uid: format!("uid-{n}"),
                ..Default::default()
            })
            .collect()
    }
    fn facts(object: ObjectRef) -> Facts {
        Facts {
            object,
            labels: BTreeMap::new(),
            owners: vec![],
            pod: None,
            service_selector: None,
            endpoint: None,
            claim: None,
        }
    }
    /// `snapshot` with one Event of that reason.
    fn reporting(mut snapshot: Snapshot, reason: &str) -> Snapshot {
        snapshot.events.add(vec![ObjectEvent {
            name: "e.1".into(),
            kind: "Normal".into(),
            reason: reason.into(),
            message: String::new(),
            source: String::new(),
            container: None,
            first: None,
            last: Some(1),
            count: 1,
        }]);
        snapshot
    }
    fn reasons(session: &Session) -> Vec<&str> {
        let Some(DetailState::Ready { snapshot, .. }) = session.detail() else {
            return vec![];
        };
        let events = snapshot.events.newest.iter();
        events.map(|e| e.reason.as_str()).collect()
    }
    /// checkout and the ReplicaSets it owns.
    fn snapshot_of(source: ObjectRef, children: &[&str]) -> Snapshot {
        let owner = Owner {
            uid: source.uid.clone(),
            group: source.resource.group.clone(),
            kind: source.resource.kind.clone(),
            name: source.name.clone(),
        };
        let candidates = children
            .iter()
            .map(|c| Facts {
                owners: vec![owner.clone()],
                ..facts(rs(c))
            })
            .collect();
        Snapshot {
            source: facts(source),
            inputs: vec![Input {
                relation: Relation::Owns,
                candidates,
                issues: vec![],
            }],
            events: Default::default(),
            pod_health: None,
        }
    }

    struct Open {
        session: Session,
        origin: Ticket,
        list: Ticket,
    }

    /// A ready session showing Deployments with the rows `checkout`, `ledger`.
    fn open() -> Open {
        let mut session = Session::default();
        let t = session.choose_context("a", "ns");
        let list = session.apply_catalog(t, Ok(catalog())).expect("catalog");
        assert!(session.apply_list(list, WatchUpdate::Snapshot(rows(&["checkout", "ledger"]))));
        let origin = session.origin().expect("origin after Ready");
        Open {
            session,
            origin,
            list,
        }
    }

    /// Opens `checkout` and applies its snapshot; returns the shown ticket.
    fn shown(o: &mut Open) -> kybernetra::session::DetailTicket {
        let ticket = o.session.open_object(o.origin, checkout()).expect("open");
        assert!(
            o.session
                .apply_topology(ticket, Ok(snapshot_of(checkout(), &["checkout-7d9f"])))
        );
        ticket
    }

    #[test]
    fn old_origin_rejected_after_a_b_a() {
        let mut session = Session::default();
        let a1 = session.choose_context("a", "ns");
        let l1 = session.apply_catalog(a1, Ok(catalog())).unwrap();
        session.apply_list(l1, WatchUpdate::Snapshot(rows(&["checkout"])));
        let first = session.origin().unwrap();

        session.choose_context("b", "ns");
        let a2 = session.choose_context("a", "ns");
        let l2 = session.apply_catalog(a2, Ok(catalog())).unwrap();
        session.apply_list(l2, WatchUpdate::Snapshot(rows(&["checkout"])));
        let second = session.origin().unwrap();

        assert_ne!(first, second);
        // Identical object fields in both visits: only the origin differs.
        assert!(session.open_object(first, checkout()).is_none());
        assert!(session.detail().is_none());
        assert!(session.open_object(second, checkout()).is_some());
    }

    #[test]
    fn failed_catalog_has_no_origin() {
        let mut o = open();
        let old = o.origin;
        let failed = o.session.retry().unwrap();
        assert!(o.session.origin().is_none(), "retry clears the origin");
        assert!(
            o.session
                .apply_catalog(failed, Err(Failure::Disconnected("x".into())))
                .is_none()
        );
        assert!(matches!(o.session.catalog(), CatalogState::Failed(_)));
        assert!(o.session.origin().is_none());
        assert!(o.session.open_object(old, checkout()).is_none());
        assert!(o.session.open_object(failed, checkout()).is_none());

        let good = o.session.retry().unwrap();
        let list = o.session.apply_catalog(good, Ok(catalog())).unwrap();
        o.session
            .apply_list(list, WatchUpdate::Snapshot(rows(&["checkout"])));
        assert!(o.session.open_object(failed, checkout()).is_none());
        assert!(o.session.open_object(old, checkout()).is_none());
        assert!(o.session.open_object(good, checkout()).is_some());
    }

    #[test]
    fn a_stale_catalog_result_never_changes_the_origin() {
        let mut o = open();
        let current = o.origin;
        let stale = o.session.retry().unwrap();
        let newer = o.session.retry().unwrap();
        o.session.apply_catalog(stale, Ok(catalog()));
        assert!(o.session.origin().is_none());
        o.session.apply_catalog(newer, Ok(catalog()));
        assert_eq!(o.session.origin(), Some(newer));
        assert_ne!(Some(current), o.session.origin());
    }

    #[test]
    fn a_nameless_row_cannot_start_a_detail_read() {
        let mut o = open();
        let mut list = rows(&["checkout"]);
        list[0].name.clear();
        assert!(o.session.object_ref(&list[0]).is_none());
        assert!(o.session.apply_list(o.list, WatchUpdate::Snapshot(list)));
        let mut source = checkout();
        source.name.clear();
        assert!(o.session.open_object(o.origin, source).is_none());
    }

    #[test]
    fn open_object_requires_a_listed_row_of_the_selected_kind() {
        let mut o = open();
        let unknown = obj(deployments(), "nope");
        assert!(o.session.open_object(o.origin, unknown).is_none());
        let mut renamed_uid = checkout();
        renamed_uid.uid = "other-uid".into();
        assert!(o.session.open_object(o.origin, renamed_uid).is_none());
        assert!(
            o.session
                .open_object(o.origin, rs("checkout-7d9f"))
                .is_none()
        );
        assert!(o.session.detail().is_none() && o.session.pending_detail().is_none());
    }

    #[test]
    fn a_retry_keeps_the_kind_a_link_led_to() {
        let mut o = open();
        let first = shown(&mut o);
        o.session
            .follow_link(o.origin, first, rs("checkout-7d9f"))
            .expect("follow");
        assert_eq!(o.session.navigation().unwrap().selected, replicasets());

        let ticket = o.session.retry().expect("retry");
        o.session
            .apply_catalog(ticket, Ok(catalog()))
            .expect("catalog");

        assert_eq!(
            o.session.navigation().unwrap().selected,
            replicasets(),
            "Cmd-R shows what was on screen, not the last picked kind"
        );
    }

    #[test]
    fn refresh_rejects_old_link() {
        let mut o = open();
        let first = shown(&mut o);
        let target = rs("checkout-7d9f");
        let second = o.session.refresh(o.origin).expect("refresh");
        assert_ne!(first, second);
        assert!(
            o.session
                .follow_link(o.origin, first, target.clone())
                .is_none()
        );

        assert!(
            o.session
                .apply_topology(second, Ok(snapshot_of(checkout(), &["checkout-7d9f"])))
        );
        assert!(
            o.session
                .follow_link(o.origin, first, target.clone())
                .is_none()
        );
        assert!(o.session.follow_link(o.origin, second, target).is_some());
    }

    #[test]
    fn follow_link_rejects_targets_outside_the_snapshot() {
        let mut o = open();
        let ticket = shown(&mut o);
        let mut other_uid = rs("checkout-7d9f");
        other_uid.uid = "recreated".into();
        assert!(o.session.follow_link(o.origin, ticket, other_uid).is_none());
        assert!(
            o.session
                .follow_link(o.origin, ticket, rs("elsewhere"))
                .is_none()
        );
        assert!(
            o.session
                .follow_link(o.list, ticket, rs("checkout-7d9f"))
                .is_none(),
            "a list ticket is not an origin"
        );
        assert!(matches!(
            o.session.detail(),
            Some(DetailState::Ready { .. })
        ));
        assert!(o.session.history().is_empty());
    }

    #[test]
    fn cross_kind_link_moves_the_table_and_keeps_history() {
        let mut o = open();
        let ticket = shown(&mut o);
        let opened = o
            .session
            .follow_link(o.origin, ticket, rs("checkout-7d9f"))
            .expect("link");
        assert!(opened.list.is_some(), "the table follows the kind");
        assert_eq!(o.session.navigation().unwrap().selected, replicasets());
        assert_eq!(o.session.history(), [checkout()]);
        assert!(
            matches!(o.session.detail(), Some(DetailState::Loading(s)) if *s == rs("checkout-7d9f"))
        );
        // The destination list has not arrived and the detail is not blocked.
        assert!(o.session.pending_detail() == Some(opened.detail));
    }

    #[test]
    fn back_restores_the_prior_object_and_ignores_late_results() {
        let mut o = open();
        let ticket = shown(&mut o);
        let opened = o
            .session
            .follow_link(o.origin, ticket, rs("checkout-7d9f"))
            .unwrap();

        let back = o.session.back(o.origin).expect("back");
        let Back::Opened(prev) = back else {
            panic!("expected Opened")
        };
        assert!(prev.list.is_some(), "the table returns to Deployments");
        assert_eq!(o.session.navigation().unwrap().selected, deployments());
        assert!(o.session.history().is_empty());
        assert!(matches!(o.session.detail(), Some(DetailState::Loading(s)) if *s == checkout()));

        // The abandoned request answers late, with a failure and with a success.
        assert!(
            !o.session
                .apply_topology(opened.detail, Err(TopologyError::Missing))
        );
        assert!(!o.session.apply_topology(
            opened.detail,
            Ok(reporting(
                snapshot_of(rs("checkout-7d9f"), &[]),
                "OfReplicaSet"
            ))
        ));
        assert!(matches!(o.session.detail(), Some(DetailState::Loading(s)) if *s == checkout()));
        assert_eq!(o.session.pending_detail(), Some(prev.detail));

        assert!(o.session.apply_topology(
            prev.detail,
            Ok(reporting(snapshot_of(checkout(), &[]), "OfCheckout"))
        ));
        assert_eq!(reasons(&o.session), ["OfCheckout"]);
        assert_eq!(o.session.back(o.origin), Some(Back::Closed(checkout())));
        assert!(o.session.detail().is_none());
        assert!(o.session.back(o.origin).is_none());
    }

    #[test]
    fn late_events_of_another_object_are_refused() {
        let mut o = open();
        let ledger = obj(deployments(), "ledger");
        let first = o.session.open_object(o.origin, checkout()).unwrap();
        let second = o.session.open_object(o.origin, ledger.clone()).unwrap();
        let late = reporting(snapshot_of(checkout(), &[]), "OfCheckout");
        assert!(!o.session.apply_topology(first, Ok(late)));
        assert!(matches!(o.session.detail(), Some(DetailState::Loading(s)) if *s == ledger));

        let own = reporting(snapshot_of(ledger, &[]), "OfLedger");
        assert!(o.session.apply_topology(second, Ok(own)));
        assert_eq!(reasons(&o.session), ["OfLedger"]);
    }

    #[test]
    fn a_result_applies_once() {
        let mut o = open();
        let ticket = o.session.open_object(o.origin, checkout()).unwrap();
        assert!(
            o.session
                .apply_topology(ticket, Ok(snapshot_of(checkout(), &[])))
        );
        assert!(
            !o.session
                .apply_topology(ticket, Err(TopologyError::Missing))
        );
        assert!(matches!(
            o.session.detail(),
            Some(DetailState::Ready { .. })
        ));
    }

    #[test]
    fn a_result_about_another_object_fails_visibly_and_stops_waiting() {
        let mut o = open();
        let ticket = o.session.open_object(o.origin, checkout()).unwrap();
        let other = snapshot_of(obj(deployments(), "ledger"), &[]);
        assert!(o.session.apply_topology(ticket, Ok(other)));
        assert!(matches!(
            o.session.detail(),
            Some(DetailState::Failed(s, TopologyError::Failure(Failure::Disconnected(_))))
                if *s == checkout()
        ));
        assert!(
            o.session.pending_detail().is_none(),
            "no spinner left behind"
        );
        assert!(
            o.session.shown_detail().is_none(),
            "no links from the wrong object"
        );
        assert!(
            !o.session
                .apply_topology(ticket, Ok(snapshot_of(checkout(), &[])))
        );
    }

    #[test]
    fn errors_become_gone_replaced_or_failed() {
        for (error, check) in [
            (TopologyError::Missing, 0),
            (TopologyError::Replaced, 1),
            (TopologyError::Unsupported, 2),
        ] {
            let mut o = open();
            let ticket = o.session.open_object(o.origin, checkout()).unwrap();
            assert!(o.session.apply_topology(ticket, Err(error)));
            let ok = matches!(
                (check, o.session.detail()),
                (0, Some(DetailState::Gone(_)))
                    | (1, Some(DetailState::Replaced(_)))
                    | (2, Some(DetailState::Failed(_, TopologyError::Unsupported)))
            );
            assert!(ok, "{check}: {:?}", o.session.detail());
            assert!(o.session.pending_detail().is_none());
            assert!(o.session.shown_detail().is_none());
        }
    }

    #[test]
    fn a_row_losing_its_uid_invalidates_the_read_without_proving_replacement() {
        let mut o = open();
        let ticket = o.session.open_object(o.origin, checkout()).unwrap();
        let mut list = rows(&["checkout"]);
        list[0].uid.clear();
        assert!(o.session.object_ref(&list[0]).is_none());
        assert!(o.session.apply_list(o.list, WatchUpdate::Snapshot(list)));
        assert!(matches!(
            o.session.detail(),
            Some(DetailState::Failed(_, TopologyError::MissingUid))
        ));
        assert!(
            !o.session
                .apply_topology(ticket, Ok(snapshot_of(checkout(), &["old-child"])))
        );
    }

    #[test]
    fn a_snapshot_during_loading_refuses_the_old_answer() {
        for replaced in [false, true] {
            let mut o = open();
            let ticket = o.session.open_object(o.origin, checkout()).expect("open");
            let mut list = rows(&["checkout"]);
            if replaced {
                list[0].uid = "uid-new".into();
            } else {
                list.clear();
            }
            assert!(o.session.apply_list(o.list, WatchUpdate::Snapshot(list)));
            let proved = matches!(
                (replaced, o.session.detail()),
                (false, Some(DetailState::Gone(s))) | (true, Some(DetailState::Replaced(s)))
                    if *s == checkout()
            );
            assert!(proved, "replaced={replaced}: {:?}", o.session.detail());
            assert!(o.session.pending_detail().is_none(), "the read is over");

            // The answer about the old object arrives late and changes nothing.
            let accepted = o
                .session
                .apply_topology(ticket, Ok(snapshot_of(checkout(), &["old-child"])));
            assert!(!accepted, "replaced={replaced}");
            assert!(o.session.shown_detail().is_none());
            assert!(!matches!(
                o.session.detail(),
                Some(DetailState::Ready { .. })
            ));
        }
    }

    #[test]
    fn closing_ends_the_trail_and_refuses_late_results() {
        let mut o = open();
        let first = shown(&mut o);
        let link = rs("checkout-7d9f");
        let opened = o.session.follow_link(o.origin, first, link.clone());
        let opened = opened.expect("a link of the snapshot");
        assert_eq!(o.session.close_detail(o.origin), Some(link.clone()));
        assert!(o.session.detail().is_none() && o.session.history().is_empty());
        assert!(
            !o.session
                .apply_topology(opened.detail, Ok(snapshot_of(link, &["c"])))
        );
        assert!(o.session.detail().is_none());
        assert_eq!(o.session.close_detail(o.origin), None, "nothing to close");
    }

    #[test]
    fn a_snapshot_that_still_has_the_object_leaves_a_loading_read_alone() {
        let mut o = open();
        let ticket = o.session.open_object(o.origin, checkout()).expect("open");
        o.session
            .apply_list(o.list, WatchUpdate::Snapshot(rows(&["checkout", "ledger"])));
        assert_eq!(o.session.pending_detail(), Some(ticket));
        assert!(
            o.session
                .apply_topology(ticket, Ok(snapshot_of(checkout(), &["c"])))
        );
    }

    #[test]
    fn only_a_fresh_snapshot_can_prove_removal_or_replacement() {
        // Stale and failed lists prove nothing.
        let mut o = open();
        shown(&mut o);
        o.session.apply_list(
            o.list,
            WatchUpdate::Failed(Failure::Disconnected("down".into())),
        );
        o.session
            .apply_list(o.list, WatchUpdate::Failed(Failure::Forbidden("no".into())));
        assert!(matches!(
            o.session.detail(),
            Some(DetailState::Ready { .. })
        ));

        // Removed.
        let mut o = open();
        shown(&mut o);
        o.session
            .apply_list(o.list, WatchUpdate::Snapshot(rows(&["ledger"])));
        assert!(matches!(o.session.detail(), Some(DetailState::Gone(s)) if *s == checkout()));
        assert!(o.session.shown_detail().is_none(), "old links stop working");

        // Same name, new UID: never transferred.
        let mut o = open();
        shown(&mut o);
        let mut recreated = rows(&["checkout"]);
        recreated[0].uid = "uid-new".into();
        o.session
            .apply_list(o.list, WatchUpdate::Snapshot(recreated));
        assert!(
            matches!(o.session.detail(), Some(DetailState::Replaced(s)) if s.uid == "uid-checkout")
        );

        // Still there: unchanged.
        let mut o = open();
        shown(&mut o);
        o.session
            .apply_list(o.list, WatchUpdate::Snapshot(rows(&["checkout"])));
        assert!(matches!(
            o.session.detail(),
            Some(DetailState::Ready { .. })
        ));
    }

    #[test]
    fn unrelated_navigation_context_changes_and_retry_clear_the_trail() {
        let fresh = || {
            let mut o = open();
            let ticket = shown(&mut o);
            o.session
                .follow_link(o.origin, ticket, rs("checkout-7d9f"))
                .unwrap();
            assert!(!o.session.history().is_empty());
            o
        };

        let mut o = fresh();
        o.session
            .select(deployments())
            .expect("sidebar changes kind");
        assert!(o.session.detail().is_none() && o.session.history().is_empty());

        let mut o = fresh();
        assert!(
            o.session.select(replicasets()).is_none(),
            "same kind: no-op"
        );
        assert!(o.session.detail().is_some(), "a no-op keeps the panel");

        for step in ["retry", "choose"] {
            let mut o = fresh();
            match step {
                "retry" => {
                    o.session.retry();
                }
                _ => {
                    o.session.choose_context("b", "ns");
                }
            }
            assert!(o.session.detail().is_none(), "{step}");
            assert!(o.session.pending_detail().is_none() && o.session.shown_detail().is_none());
            assert!(
                o.session.history().is_empty() && o.session.origin().is_none(),
                "{step}"
            );
        }
    }
}

#[test]
fn skipped_groups_belong_to_the_catalog_that_reported_them() {
    let skipped = Skipped {
        forbidden: 2,
        unavailable: 1,
    };
    let mut session = Session::default();
    let stale = session.choose_context("a", "ns");
    let current = session.choose_context("a", "ns");

    let items: Arc<[Resource]> = vec![kind("", "pods", true)].into();
    session.apply_discovery(stale, Ok(items.clone()), skipped);
    assert!(
        session.skipped().is_empty(),
        "a stale result records nothing"
    );

    session.apply_discovery(current, Ok(items), skipped);
    assert_eq!(session.skipped(), skipped);

    session.retry();
    assert!(session.skipped().is_empty(), "a reload starts clean");
}

#[test]
fn a_failed_discovery_reports_no_skipped_groups() {
    let mut session = Session::default();
    let t = session.choose_context("a", "ns");
    let skipped = Skipped {
        forbidden: 1,
        unavailable: 0,
    };
    session.apply_discovery(t, Err(Failure::Disconnected("down".into())), skipped);
    assert!(matches!(session.catalog(), CatalogState::Failed(_)));
    assert!(session.skipped().is_empty());
}

#[test]
fn a_denied_watch_keeps_the_rows_and_can_be_chosen_again() {
    let (mut session, t) = loaded(&[common::deployments()]);
    session.apply_list(t, WatchUpdate::Snapshot(vec![row("x")]));
    session.apply_list(t, WatchUpdate::WatchDenied("cannot watch".into()));
    assert_eq!(
        session.list(),
        &ListState::WatchDenied {
            rows: vec![row("x")],
            reason: "cannot watch".into()
        }
    );
    // The rows are still real enough to open.
    let origin = session.origin().expect("origin");
    let source = session.object_ref(&row("x")).expect("ref");
    assert!(session.open_object(origin, source).is_some());

    assert!(session.select(common::deployments()).is_some());
    assert_eq!(session.list(), &ListState::Loading);
}

#[test]
fn a_denied_watch_with_nothing_read_is_a_plain_refusal() {
    let (mut session, t) = loaded(&[common::deployments()]);
    session.apply_list(t, WatchUpdate::WatchDenied("cannot watch".into()));
    assert_eq!(
        session.list(),
        &ListState::Failed(Failure::Forbidden("cannot watch".into()))
    );
}

#[test]
fn a_connection_names_the_namespace_until_its_catalog_arrives() {
    let mut session = Session::default();
    let stale = session.choose_context("a", "payments");
    let ticket = session.retry().expect("a target");
    let namespace = |s: &Session| s.target().expect("target").scope.title();

    session.set_namespace(stale, "orders");
    assert_eq!(namespace(&session), "payments", "a stale connection");

    session.set_namespace(ticket, "orders");
    session.apply_catalog(ticket, catalog(&[common::deployments()]));
    assert_eq!(namespace(&session), "orders");
    assert_eq!(
        session.navigation().expect("nav").scope,
        Scope::one("orders")
    );

    session.set_namespace(ticket, "late");
    assert_eq!(namespace(&session), "orders", "the catalog is in");
}

#[test]
fn only_a_current_core_namespace_row_can_switch_scope() {
    let ns = kind("", "namespaces", false);
    let other = kind("example.org", "namespaces", false);
    let (mut session, old) = loaded(&[common::deployments(), ns.clone(), other.clone()]);
    let origin = session.origin().unwrap();
    let snapshot = || {
        WatchUpdate::Snapshot(vec![Row {
            namespace: None,
            ..row("payments")
        }])
    };
    let list = session.select(other).unwrap();
    session.apply_list(list, snapshot());
    assert!(session.choose_namespace(origin, "uid-payments").is_none());
    let list = session.select(ns.clone()).unwrap();
    session.apply_list(list, snapshot());
    assert!(session.choose_namespace(origin, "uid-gone").is_none());
    session.choose_namespace(origin, "uid-payments").unwrap();
    assert!(!session.apply_list(old, snapshot()));
    assert!(!session.apply_list(list, snapshot()));
    assert_eq!(
        session.navigation().unwrap().request_namespaces(),
        [Some("payments")]
    );
    let next = session.choose_context("b", "default");
    let list = session.apply_catalog(next, catalog(&[ns])).unwrap();
    session.apply_list(list, snapshot());
    assert!(session.choose_namespace(origin, "uid-payments").is_none());
    assert_eq!(session.target().unwrap().scope, Scope::one("default"));
}

#[test]
fn choosing_a_namespace_returns_to_the_last_namespaced_kind() {
    let ns = kind("", "namespaces", false);
    let pods = kind("", "pods", true);
    let (mut session, _) = loaded(&[
        common::configmaps(),
        ns.clone(),
        pods.clone(),
        common::nodes(),
    ]);
    session.select(common::configmaps());
    session.select(ns.clone());
    session.select(pods.clone());
    session.select(common::nodes());
    let list = session.select(ns).unwrap();
    session.apply_list(
        list,
        WatchUpdate::Snapshot(vec![Row {
            namespace: None,
            ..row("payments")
        }]),
    );
    session
        .choose_namespace(session.origin().unwrap(), "uid-payments")
        .unwrap();
    assert!(session.shows_kind(&pods));
    assert_eq!(
        session.navigation().unwrap().request_namespaces(),
        [Some("payments")]
    );
}

#[test]
fn a_retry_in_namespaces_still_returns_to_the_kind_left_behind() {
    let ns = kind("", "namespaces", false);
    let pods = kind("", "pods", true);
    let all = [
        common::deployments(),
        pods.clone(),
        common::configmaps(),
        ns,
    ];
    let rows = || {
        WatchUpdate::Snapshot(vec![Row {
            namespace: None,
            ..row("payments")
        }])
    };
    // Leaves ConfigMaps for Namespaces, reconnects, then chooses there.
    let choose = |after: &[Resource], switch: bool| {
        let (mut session, _) = loaded(&all);
        session.select(common::configmaps());
        session.select(all[3].clone()).unwrap();
        let ticket = if switch {
            session.choose_context("b", "ns")
        } else {
            session.retry().unwrap()
        };
        let list = session.apply_catalog(ticket, catalog(after)).unwrap();
        session.apply_list(list, rows());
        session
            .choose_namespace(session.origin().unwrap(), "uid-payments")
            .unwrap();
        session.navigation().unwrap().selected.plural.clone()
    };
    assert_eq!(choose(&all, false), "configmaps");
    let gone = [common::deployments(), pods, all[3].clone()];
    assert_eq!(choose(&gone, false), "deployments", "no longer discovered");
    assert_eq!(choose(&all, true), "deployments", "not another context's");
}

fn in_namespace(namespace: &str, name: &str) -> Row {
    Row {
        namespace: Some(namespace.into()),
        uid: format!("uid-{namespace}-{name}"),
        ..row(name)
    }
}

/// `x` in `ns` and in `other`, on screen together.
fn all_namespaces(items: &[Resource]) -> (Session, Ticket) {
    let (mut session, old) = loaded(items);
    let origin = session.origin().expect("origin");
    let list = session
        .choose_scope(origin, Scope::All)
        .expect("a new list");
    assert!(!session.apply_list(old, WatchUpdate::Snapshot(vec![])));
    let rows = vec![in_namespace("ns", "x"), in_namespace("other", "x")];
    assert!(session.apply_list(list, WatchUpdate::Snapshot(rows)));
    (session, origin)
}

#[test]
fn a_row_of_all_namespaces_keeps_its_own() {
    let (mut session, origin) = all_namespaces(&[common::deployments()]);
    assert!(session.navigation().unwrap().mixes_namespaces());
    for namespace in ["ns", "other"] {
        let source = session.object_ref(&in_namespace(namespace, "x")).unwrap();
        assert_eq!(source.namespace, namespace);
        assert!(session.open_object(origin, source.clone()).is_some());
        assert_eq!(session.detail().unwrap().source(), &source);
    }
    let list = session.choose_scope(origin, Scope::one("other")).unwrap();
    assert!(session.detail().is_none(), "another scope ends the trail");
    session.apply_list(
        list,
        WatchUpdate::Snapshot(vec![in_namespace("other", "x")]),
    );
    let gone = ObjectRef {
        resource: common::deployments(),
        namespace: "ns".into(),
        name: "x".into(),
        uid: "uid-ns-x".into(),
    };
    assert!(session.open_object(origin, gone).is_none());
}

#[test]
fn a_same_named_object_elsewhere_does_not_stand_in_for_one_that_went() {
    let (mut session, _) = loaded(&[common::deployments()]);
    let origin = session.origin().unwrap();
    let list = session.choose_scope(origin, Scope::All).unwrap();
    let other = in_namespace("other", "x");
    let both = vec![in_namespace("ns", "x"), other.clone()];
    session.apply_list(list, WatchUpdate::Snapshot(both));
    let source = session.object_ref(&in_namespace("ns", "x")).unwrap();
    session.open_object(origin, source.clone()).unwrap();
    session.apply_list(list, WatchUpdate::Snapshot(vec![other]));
    assert_eq!(session.detail(), Some(&DetailState::Gone(source)));
}

#[test]
fn all_namespaces_outlive_another_kind_and_a_retry_but_not_a_context() {
    let items = [common::deployments(), common::configmaps(), common::nodes()];
    let (mut session, _) = all_namespaces(&items);
    let all = |s: &Session| s.navigation().unwrap().mixes_namespaces();
    session.select(common::nodes()).unwrap();
    assert!(!all(&session), "nodes have no namespace");
    session.select(common::configmaps()).unwrap();
    assert!(all(&session));

    let ticket = session.retry().unwrap();
    session.set_namespace(ticket, "moved");
    session.apply_catalog(ticket, catalog(&items)).unwrap();
    assert!(all(&session));

    let ticket = session.choose_context("b", "own");
    session.apply_catalog(ticket, catalog(&items)).unwrap();
    assert_eq!(
        session.navigation().unwrap().request_namespaces(),
        [Some("own")]
    );
}

#[test]
fn a_scope_is_chosen_only_on_the_current_screen_of_a_namespaced_kind() {
    let items = [common::deployments(), common::nodes()];
    let (mut session, list) = loaded(&items);
    let origin = session.origin().unwrap();
    // The one in use: nothing to list again, but a retry must now keep it.
    assert!(session.choose_scope(origin, Scope::one("ns")).is_none());
    session.apply_list(
        list,
        WatchUpdate::Failed(Failure::Forbidden("cannot list".into())),
    );
    assert!(session.choose_scope(origin, Scope::one("ns")).is_some());
    session.select(common::nodes()).unwrap();
    assert!(session.choose_scope(origin, Scope::All).is_none());

    let ticket = session.retry().unwrap();
    session.set_namespace(ticket, "moved");
    session.apply_catalog(ticket, catalog(&items)).unwrap();
    assert_eq!(session.navigation().unwrap().scope, Scope::one("ns"));
    session.select(common::deployments());
    assert!(
        session.choose_scope(origin, Scope::All).is_none(),
        "stale origin"
    );
}

/// The panel shows `ns/x`, of a table of `ns` and `other`.
#[test]
fn an_object_is_gone_only_when_its_own_namespace_was_read() {
    let (mut session, _) = loaded(&[common::deployments()]);
    let origin = session.origin().unwrap();
    let both = Scope::of(["ns".into(), "other".into()].into()).unwrap();
    let list = session.choose_scope(origin, both.clone()).unwrap();
    let mine = in_namespace("ns", "x");
    let rows = vec![mine.clone(), in_namespace("other", "x")];
    session.apply_list(list, WatchUpdate::Snapshot(rows));
    let source = session.object_ref(&mine).unwrap();
    session.open_object(origin, source.clone()).unwrap();

    let without = |namespace: &str, failure| WatchUpdate::Partial {
        rows: vec![],
        troubles: vec![Trouble {
            namespace: namespace.into(),
            why: Why::Failed(failure),
            known: false,
        }],
    };
    let down = Failure::Disconnected("reset".into());
    session.apply_list(list, without("ns", down.clone()));
    assert_eq!(
        session.detail(),
        Some(&DetailState::Loading(source.clone()))
    );
    assert!(session.choose_scope(origin, both.clone()).is_none());
    session.apply_list(list, without("other", down));
    assert_eq!(session.detail(), Some(&DetailState::Gone(source)));

    // One that gave up is tried again by choosing the same.
    session.apply_list(list, without("ns", Failure::Forbidden("no".into())));
    assert!(session.choose_scope(origin, both).is_some());
}

// ---- refreshing the list --------------------------------------------------

fn ready(rows: &[&str]) -> (Session, Ticket, Ticket) {
    let (mut session, list) = loaded(&[common::deployments(), common::configmaps()]);
    let rows = rows.iter().map(|name| row(name)).collect();
    assert!(session.apply_list(list, WatchUpdate::Snapshot(rows)));
    let origin = session.origin().unwrap();
    (session, origin, list)
}

fn down() -> Failure {
    Failure::Disconnected("down".into())
}

fn refusal() -> Failure {
    Failure::Forbidden("no".into())
}

fn trouble(namespace: &str, failure: Failure, known: bool) -> Trouble {
    Trouble {
        namespace: namespace.into(),
        why: Why::Failed(failure),
        known,
    }
}

fn partial(rows: Vec<Row>, troubles: Vec<Trouble>) -> WatchUpdate {
    WatchUpdate::Partial { rows, troubles }
}

/// `a`, `b` and `c` on screen together, with no list read yet.
fn abc() -> (Session, Ticket, Ticket) {
    let (mut session, _) = loaded(&[common::deployments()]);
    let origin = session.origin().unwrap();
    let names = ["a", "b", "c"].map(String::from).into();
    let list = session
        .choose_scope(origin, Scope::of(names).unwrap())
        .unwrap();
    (session, origin, list)
}

fn each_in(namespaces: &[&str]) -> Vec<Row> {
    namespaces.iter().map(|ns| in_namespace(ns, "x")).collect()
}

fn names_in(session: &Session) -> Vec<&str> {
    let rows = session.rows().iter();
    rows.filter_map(|row| row.namespace.as_deref()).collect()
}

#[test]
fn a_refresh_keeps_the_rows_until_it_is_answered() {
    let (mut session, origin, _) = ready(&["x"]);
    let before = session.revision();
    let ticket = session.refresh_list(origin).expect("a ticket");
    assert_eq!(session.list(), &ListState::Ready(vec![row("x")]));
    assert!(session.is_refreshing());
    assert_eq!(session.revision(), before);
    assert!(session.refresh_list(origin).is_none());
    session.apply_list(ticket, WatchUpdate::Snapshot(vec![]));
    assert_eq!(session.list(), &ListState::Ready(vec![]));
    assert!(!session.is_refreshing());
}

#[test]
fn a_refresh_rejects_what_the_old_watch_still_says() {
    let (mut session, origin, old) = ready(&["x"]);
    let ticket = session.refresh_list(origin).unwrap();
    assert!(!session.apply_list(old, WatchUpdate::Snapshot(vec![row("y")])));
    assert_eq!(session.list(), &ListState::Ready(vec![row("x")]));
    assert!(session.is_refreshing());
    session.select(common::configmaps()).unwrap();
    assert!(!session.apply_list(ticket, WatchUpdate::Snapshot(vec![row("x")])));
    assert!(!session.is_refreshing());
}

#[test]
fn a_refresh_that_is_disconnected_keeps_the_rows_of_any_state() {
    let kept = ListState::Disconnected {
        rows: vec![row("x")],
        reason: "down".into(),
    };
    type State<'a> = &'a dyn Fn(&mut Session, Ticket, Ticket);
    let states: [State; 5] = [
        &|_, _, _| {},
        &|session, list, _| {
            session.apply_list(list, WatchUpdate::Failed(down()));
        },
        &|session, list, _| {
            session.apply_list(list, WatchUpdate::WatchDenied("no".into()));
        },
        &|session, list, _| {
            let troubles = vec![trouble("ns", down(), true)];
            session.apply_list(list, partial(vec![row("x")], troubles));
        },
        &|session, _, origin| {
            let ticket = session.refresh_list(origin).unwrap();
            assert!(session.end_list(ticket));
            assert!(matches!(session.list(), ListState::Ended { .. }));
        },
    ];
    for state in states {
        let (mut session, origin, list) = ready(&["x"]);
        state(&mut session, list, origin);
        let ticket = session.refresh_list(origin).unwrap();
        session.apply_list(ticket, WatchUpdate::Failed(down()));
        assert_eq!(session.list(), &kept);
        assert!(!session.is_refreshing());
    }
}

#[test]
fn a_refresh_that_is_refused_drops_the_rows() {
    let (mut session, origin, _) = ready(&["x"]);
    let ticket = session.refresh_list(origin).unwrap();
    session.apply_list(ticket, WatchUpdate::Failed(refusal()));
    assert_eq!(session.list(), &ListState::Failed(refusal()));
    assert!(session.rows().is_empty());
}

#[test]
fn old_rows_do_not_prove_that_the_list_may_be_read() {
    for disconnected in [false, true] {
        let (mut session, origin, _) = ready(&["x"]);
        let ticket = session.refresh_list(origin).unwrap();
        if disconnected {
            session.apply_list(ticket, WatchUpdate::Failed(down()));
        }
        session.apply_list(ticket, WatchUpdate::WatchDenied("no".into()));
        assert_eq!(session.list(), &ListState::Failed(refusal()));
    }
    let (mut session, origin, _) = ready(&["x"]);
    let ticket = session.refresh_list(origin).unwrap();
    session.apply_list(ticket, WatchUpdate::Snapshot(vec![row("x")]));
    session.apply_list(ticket, WatchUpdate::WatchDenied("no".into()));
    assert!(matches!(session.list(), ListState::WatchDenied { rows, .. } if rows.len() == 1));
}

#[test]
fn a_refresh_of_a_failed_list_loads() {
    let (mut session, origin, list) = ready(&["x"]);
    session.apply_list(list, WatchUpdate::Failed(refusal()));
    assert!(session.refresh_list(origin).is_some());
    assert_eq!(session.list(), &ListState::Loading);
    assert!(!session.is_refreshing());
    assert!(session.refresh_list(origin).is_none());
}

#[test]
fn a_refresh_needs_a_list_and_a_current_origin() {
    let mut session = Session::default();
    let ticket = session.choose_context("a", "ns");
    assert!(session.refresh_list(ticket).is_none(), "no catalog");
    let (mut session, origin, _) = ready(&["x"]);
    session.retry().unwrap();
    assert!(session.refresh_list(origin).is_none(), "stale origin");
}

#[test]
fn choosing_the_same_kind_leaves_a_refresh_alone() {
    let (mut session, origin, list) = ready(&["x"]);
    session.apply_list(list, WatchUpdate::WatchDenied("no".into()));
    session.refresh_list(origin).unwrap();
    assert!(session.select(common::deployments()).is_none());
    assert_eq!(session.rows(), [row("x")]);
}

#[test]
fn a_refresh_keeps_the_trail_and_does_not_follow_a_replacement() {
    let (mut session, origin, _) = ready(&["x"]);
    let source = session.object_ref(&row("x")).unwrap();
    session.open_object(origin, source.clone()).unwrap();
    let ticket = session.refresh_list(origin).unwrap();
    assert_eq!(
        session.detail(),
        Some(&DetailState::Loading(source.clone()))
    );
    assert!(session.history().is_empty());
    let replaced = Row {
        uid: "uid-new".into(),
        ..row("x")
    };
    session.apply_list(ticket, WatchUpdate::Snapshot(vec![replaced]));
    assert_eq!(session.detail(), Some(&DetailState::Replaced(source)));
}

#[test]
fn a_first_list_that_ends_unanswered_fails() {
    let (mut session, list) = loaded(&[common::deployments()]);
    assert!(session.end_list(list));
    let ended = Failure::Unavailable(LIST_ENDED.into());
    assert_eq!(session.list(), &ListState::Failed(ended));
}

#[test]
fn a_refresh_that_ends_unanswered_keeps_the_rows() {
    for disconnected in [false, true] {
        let (mut session, origin, list) = ready(&["x"]);
        let ticket = if disconnected {
            session.apply_list(list, WatchUpdate::Failed(down()));
            list
        } else {
            session.refresh_list(origin).unwrap()
        };
        assert!(session.end_list(ticket));
        assert_eq!(
            session.list(),
            &ListState::Ended {
                rows: vec![row("x")]
            }
        );
        assert!(!session.is_refreshing());
        assert!(session.select(common::deployments()).is_some());
        assert_eq!(session.list(), &ListState::Loading);
    }
    let (mut session, origin, _) = ready(&["x"]);
    let ticket = session.refresh_list(origin).unwrap();
    session.end_list(ticket);
    assert!(session.refresh_list(origin).is_some());
    assert_eq!(session.rows(), [row("x")]);
}

#[test]
fn an_end_that_changes_nothing() {
    let updates = [
        WatchUpdate::Snapshot(vec![row("x")]),
        WatchUpdate::WatchDenied("no".into()),
        WatchUpdate::Failed(refusal()),
    ];
    for update in updates {
        let (mut session, _, list) = ready(&["x"]);
        session.apply_list(list, update);
        let before = session.list().clone();
        assert!(!session.end_list(list));
        assert_eq!(session.list(), &before);
    }
    let (mut session, origin, old) = ready(&["x"]);
    session.refresh_list(origin).unwrap();
    assert!(!session.end_list(old));
    assert!(session.is_refreshing());
}

#[test]
fn a_refusal_drops_only_its_rows_and_the_refresh_goes_on() {
    let (mut session, origin, list) = abc();
    let earlier = vec![trouble("b", down(), true), trouble("c", down(), true)];
    session.apply_list(list, partial(each_in(&["a", "b", "c"]), earlier));
    let ticket = session.refresh_list(origin).unwrap();
    let before = session.revision();
    let refused = vec![trouble("b", refusal(), false)];
    session.apply_list(ticket, WatchUpdate::Refused(refused));
    assert_eq!(names_in(&session), ["a", "c"]);
    let ListState::Partial { troubles, .. } = session.list() else {
        panic!("{:?}", session.list())
    };
    assert_eq!(
        troubles,
        &[trouble("b", refusal(), false), trouble("c", down(), true)]
    );
    assert!(session.revision() > before);
    assert!(session.is_refreshing());
    assert!(session.refresh_list(origin).is_none());
}

#[test]
fn refusals_told_together_are_one_change() {
    let (mut session, origin, list) = abc();
    session.apply_list(list, WatchUpdate::Snapshot(each_in(&["a", "b", "c"])));
    let ticket = session.refresh_list(origin).unwrap();
    let before = session.revision();
    let refused = vec![
        trouble("a", refusal(), false),
        trouble("b", refusal(), false),
    ];
    session.apply_list(ticket, WatchUpdate::Refused(refused.clone()));
    assert_eq!(names_in(&session), ["c"]);
    assert!(matches!(session.list(), ListState::Partial { troubles, .. } if *troubles == refused));
    assert_eq!(session.revision(), before + 1);
}

#[test]
fn an_empty_list_that_was_read_is_known() {
    for known in [false, true] {
        let (mut session, origin, list) = abc();
        let troubles = vec![trouble("c", down(), known)];
        session.apply_list(list, partial(each_in(&["a"]), troubles));
        assert!(session.known_rows().is_empty(), "no refresh");
        session.refresh_list(origin).unwrap();
        let mut expected = std::collections::BTreeMap::from([
            ("a".to_string(), each_in(&["a"])),
            ("b".to_string(), vec![]),
        ]);
        if known {
            expected.insert("c".into(), vec![]);
        }
        assert_eq!(session.known_rows(), expected);
    }
}

#[test]
fn an_end_tells_an_empty_list_from_none() {
    let (mut session, origin, _) = ready(&[]);
    let ticket = session.refresh_list(origin).unwrap();
    session.end_list(ticket);
    assert_eq!(session.list(), &ListState::Ended { rows: vec![] });

    let ended = ListState::Failed(Failure::Unavailable(LIST_ENDED.into()));
    for refreshed in [false, true] {
        let (mut session, list) = loaded(&[common::deployments()]);
        session.apply_list(list, WatchUpdate::Failed(down()));
        let ticket = if refreshed {
            session.refresh_list(session.origin().unwrap()).unwrap()
        } else {
            list
        };
        session.end_list(ticket);
        assert_eq!(session.list(), &ended, "refreshed: {refreshed}");
    }
}

#[test]
fn a_refusal_does_not_call_an_open_object_gone() {
    for open in ["a", "b"] {
        let (mut session, origin, list) = abc();
        session.apply_list(list, WatchUpdate::Snapshot(each_in(&["a", "b", "c"])));
        let source = session.object_ref(&in_namespace(open, "x")).unwrap();
        session.open_object(origin, source.clone()).unwrap();
        let ticket = session.refresh_list(origin).unwrap();
        let refused = vec![trouble("b", refusal(), false)];
        session.apply_list(ticket, WatchUpdate::Refused(refused));
        assert_eq!(session.detail(), Some(&DetailState::Loading(source)));
    }
}

#[test]
fn a_late_refresh_does_not_cross_a_reconnect_or_a_visit() {
    let leave: [&dyn Fn(&mut Session); 2] = [
        &|session| {
            session.retry().unwrap();
        },
        &|session| {
            session.choose_context("b", "ns");
            session.choose_context("a", "ns");
        },
    ];
    for leave in leave {
        let (mut session, origin, _) = ready(&["x"]);
        let ticket = session.refresh_list(origin).unwrap();
        leave(&mut session);
        assert!(!session.apply_list(ticket, WatchUpdate::Snapshot(vec![row("x")])));
        assert!(!session.end_list(ticket));
        assert!(!session.is_refreshing());
        assert!(session.rows().is_empty());
    }
}

// ---- when the data arrived ----------------------------------------------------

fn at(times: &[(&str, i64)]) -> Received {
    times.iter().map(|(ns, at)| (ns.to_string(), *at)).collect()
}

/// One watch whose list of `names` arrived at 100.
fn ready_at_100(names: &[&str]) -> (Session, Ticket, Ticket) {
    let (mut session, origin, list) = ready(names);
    session.note_received(list, at(&[("", 100)]));
    (session, origin, list)
}

/// Three watches whose lists arrived at 100.
fn abc_at_100() -> (Session, Ticket, Ticket) {
    let (mut session, origin, list) = abc();
    session.apply_list(list, WatchUpdate::Snapshot(each_in(&["a", "b", "c"])));
    session.note_received(list, at(&[("a", 100), ("b", 100), ("c", 100)]));
    (session, origin, list)
}

#[test]
fn a_time_stays_while_the_rows_do() {
    let (mut session, _, list) = ready_at_100(&["x"]);
    assert_eq!(session.received(""), Some(100));
    session.apply_list(list, WatchUpdate::Failed(down()));
    assert!(matches!(session.list(), ListState::Disconnected { .. }));
    assert_eq!(session.received(""), Some(100));

    let (mut session, _, list) = ready_at_100(&["x"]);
    session.apply_list(list, WatchUpdate::WatchDenied("no".into()));
    assert!(matches!(session.list(), ListState::WatchDenied { .. }));
    assert_eq!(session.received(""), Some(100));

    for names in [&["x"][..], &[]] {
        let (mut session, origin, _) = ready_at_100(names);
        let ticket = session.refresh_list(origin).unwrap();
        assert!(session.end_list(ticket));
        assert!(matches!(session.list(), ListState::Ended { .. }));
        assert_eq!(session.received(""), Some(100));
    }
}

#[test]
fn a_refresh_keeps_the_time_until_it_is_answered() {
    let (mut session, origin, _) = ready_at_100(&["x"]);
    let ticket = session.refresh_list(origin).unwrap();
    assert_eq!(session.received(""), Some(100));
    session.apply_list(ticket, WatchUpdate::Failed(down()));
    session.note_received(ticket, Received::new());
    assert_eq!(session.received(""), Some(100));
    session.apply_list(ticket, WatchUpdate::Snapshot(vec![]));
    session.note_received(ticket, at(&[("", 200)]));
    assert_eq!(session.received(""), Some(200));
}

#[test]
fn a_time_of_a_late_watch_is_ignored() {
    let (mut session, origin, old) = ready_at_100(&["x"]);
    let ticket = session.refresh_list(origin).unwrap();
    session.note_received(old, at(&[("", 900)]));
    assert_eq!(session.received(""), Some(100));
    session.select(common::configmaps()).unwrap();
    session.note_received(ticket, at(&[("", 900)]));
    assert_eq!(session.received(""), None);
}

#[test]
fn a_sibling_does_not_advance_a_time() {
    let (mut session, _, list) = abc_at_100();
    session.note_received(list, at(&[("a", 200)]));
    assert_eq!(session.received("a"), Some(200));
    assert_eq!(session.received("b"), Some(100));
}

#[test]
fn a_refused_namespace_loses_its_time() {
    let refused = || vec![trouble("b", refusal(), false)];
    for update in [
        WatchUpdate::Refused(refused()),
        partial(each_in(&["a", "c"]), refused()),
    ] {
        let (mut session, origin, _) = abc_at_100();
        let ticket = session.refresh_list(origin).unwrap();
        session.apply_list(ticket, update);
        let times = ["a", "b", "c"].map(|namespace| session.received(namespace));
        assert_eq!(times, [Some(100), None, Some(100)]);
        let troubles = vec![trouble("b", down(), false)];
        session.apply_list(ticket, partial(each_in(&["a", "c"]), troubles));
        assert_eq!(session.received("b"), None);
    }
    // One that only dropped keeps it.
    let (mut session, _, list) = abc_at_100();
    let troubles = vec![trouble("b", down(), true)];
    session.apply_list(list, partial(each_in(&["a", "b", "c"]), troubles));
    assert_eq!(session.received("b"), Some(100));
}

#[test]
fn a_refused_list_loses_its_time() {
    let (mut session, _, list) = ready_at_100(&["x"]);
    session.apply_list(list, WatchUpdate::Failed(refusal()));
    assert_eq!(session.received(""), None);

    // A watch refused before it listed anything: the rows of before go too.
    for disconnected in [false, true] {
        let (mut session, origin, _) = ready_at_100(&["x"]);
        let ticket = session.refresh_list(origin).unwrap();
        if disconnected {
            session.apply_list(ticket, WatchUpdate::Failed(down()));
        }
        session.apply_list(ticket, WatchUpdate::WatchDenied("no".into()));
        assert_eq!(session.list(), &ListState::Failed(refusal()));
        assert!(session.rows().is_empty());
        assert_eq!(session.received(""), None);
    }

    let (mut session, origin, _) = ready_at_100(&["x"]);
    let ticket = session.refresh_list(origin).unwrap();
    session.apply_list(ticket, WatchUpdate::Snapshot(vec![row("y")]));
    session.note_received(ticket, at(&[("", 200)]));
    session.apply_list(ticket, WatchUpdate::WatchDenied("no".into()));
    assert_eq!(session.rows(), [row("y")]);
    assert_eq!(session.received(""), Some(200));
}

#[test]
fn another_list_starts_without_times() {
    let leave: [&dyn Fn(&mut Session); 4] = [
        &|session| {
            session.select(common::configmaps()).unwrap();
        },
        &|session| {
            let origin = session.origin().unwrap();
            session.choose_scope(origin, Scope::All).unwrap();
        },
        &|session| {
            session.retry().unwrap();
        },
        &|session| {
            session.choose_context("b", "ns");
            session.choose_context("a", "ns");
        },
    ];
    for leave in leave {
        let (mut session, _, _) = ready_at_100(&["x"]);
        leave(&mut session);
        assert_eq!(session.received(""), None);
    }
}
