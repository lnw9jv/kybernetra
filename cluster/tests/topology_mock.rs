use std::sync::Arc;

use futures::executor::block_on;
use futures::{FutureExt, StreamExt};
use kybernetra::catalog::Resource;
use kybernetra::events::ObjectEvent;
use kybernetra::pod::{Now, Resources};
use kybernetra::session::{Failure, WatchUpdate};
use kybernetra::topology::{
    Branch, ContainerKind, Evidence, Facts, Issue, IssueKind, Kind, ObjectRef, Owner, Relation,
    Snapshot, TopologyError, resolve,
};
use kybernetra_cluster::mock::{MockCluster, demo};
use kybernetra_cluster::{Backend, Connector};

struct Fixture {
    cluster: MockCluster,
    backend: Arc<dyn Backend>,
    catalog: Vec<Resource>,
}

fn staging() -> Fixture {
    fixture(0)
}

fn fixture(context: usize) -> Fixture {
    let (contexts, connector) = demo();
    let cluster = connector.cluster(&contexts[context]).unwrap();
    // Discovery of `mock-slow` takes 3 s; this test does not need the wait.
    cluster.delay(std::time::Duration::from_millis(1));
    let backend = block_on(connector.connect(&contexts[context])).unwrap();
    let catalog = block_on(backend.discover()).unwrap().resources;
    Fixture {
        cluster,
        backend,
        catalog,
    }
}

impl Fixture {
    fn resource(&self, kind: Kind) -> Resource {
        kind.find(&self.catalog)
            .expect("kind in demo catalog")
            .clone()
    }

    /// The table row's identity, as the UI would hold it.
    fn row(&self, kind: Kind, name: &str) -> ObjectRef {
        let resource = self.resource(kind);
        let mut stream = self.backend.watch(&resource, Some("payments"));
        let Some(WatchUpdate::Snapshot(rows)) = block_on(stream.next()) else {
            panic!("no snapshot")
        };
        let row = rows.into_iter().find(|r| r.name == name).expect("row");
        ObjectRef {
            resource,
            namespace: "payments".into(),
            name: row.name,
            uid: row.uid,
        }
    }

    fn topology_with(
        &self,
        source: ObjectRef,
        catalog: &[Resource],
    ) -> Result<Snapshot, TopologyError> {
        block_on(self.backend.topology(source, catalog.into()))
    }

    fn branches(&self, source: ObjectRef) -> Vec<Branch> {
        resolve(&self.topology_with(source, &self.catalog).expect("snapshot"))
    }
}

fn event(reason: &str, last: i64) -> ObjectEvent {
    ObjectEvent {
        name: format!("e.{last}"),
        kind: "Warning".into(),
        reason: reason.into(),
        message: "synthetic".into(),
        source: "kubelet".into(),
        container: None,
        first: None,
        last: Some(last),
        count: 1,
    }
}

fn link_names(branch: &Branch) -> Vec<(&str, &str)> {
    branch
        .links
        .iter()
        .map(|l| (l.target.name.as_str(), l.target.uid.as_str()))
        .collect()
}

fn issue(target: Option<&str>, kind: IssueKind) -> Issue {
    Issue {
        target: target.map(Into::into),
        kind,
    }
}

#[test]
fn checkout_links_reuse_table_uids() {
    let f = staging();
    let deployment = f.row(Kind::Deployment, "checkout");
    let rs = f.row(Kind::ReplicaSet, "checkout-7d9f");
    let pod = f.row(Kind::Pod, "checkout-7d9f-abcde");
    let cm = f.row(Kind::ConfigMap, "checkout-config");
    let svc = f.row(Kind::Service, "checkout");

    let branches = f.branches(deployment);
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].relation, Relation::Owns);
    assert_eq!(
        link_names(&branches[0]),
        [("checkout-7d9f", rs.uid.as_str())]
    );
    assert!(branches[0].issues.is_empty());

    let branches = f.branches(rs.clone());
    assert_eq!(
        link_names(&branches[0]),
        [("checkout-7d9f-abcde", pod.uid.as_str())]
    );

    let branches = f.branches(pod);
    assert_eq!(branches.len(), 3);
    assert_eq!(branches[0].relation, Relation::Mounts);
    assert_eq!(
        link_names(&branches[0]),
        [("checkout-config", cm.uid.as_str())]
    );
    assert!(matches!(branches[0].links[0].evidence, Evidence::Mounts(_)));
    assert_eq!(branches[1].relation, Relation::SelectedBy);
    assert_eq!(link_names(&branches[1]), [("checkout", svc.uid.as_str())]);
    assert!(branches[1].issues.is_empty());
    assert_eq!(branches[2].relation, Relation::OwnedBy);
    assert_eq!(
        link_names(&branches[2]),
        [("checkout-7d9f", rs.uid.as_str())]
    );
    assert!(branches[2].issues.is_empty());
}

#[test]
fn a_pod_leads_to_its_replicaset_and_that_to_its_deployment() {
    let f = staging();
    let deployment = f.row(Kind::Deployment, "checkout");
    let rs = f.row(Kind::ReplicaSet, "checkout-7d9f");
    let pod = f.row(Kind::Pod, "checkout-7d9f-abcde");

    let branches = f.branches(pod);
    let owned = branches.last().expect("owned branch");
    assert_eq!(owned.relation, Relation::OwnedBy);
    assert_eq!(link_names(owned), [("checkout-7d9f", rs.uid.as_str())]);
    assert!(matches!(&owned.links[0].evidence, Evidence::Owner(o) if o.name == "checkout-7d9f"));

    let branches = f.branches(rs);
    let owned = branches.last().expect("owned branch");
    assert_eq!(owned.relation, Relation::OwnedBy);
    assert_eq!(link_names(owned), [("checkout", deployment.uid.as_str())]);
    assert!(matches!(&owned.links[0].evidence, Evidence::Owner(o) if o.name == "checkout"));
}

#[test]
fn unrelated_ledger_workload_stays_separate() {
    let f = staging();
    let branches = f.branches(f.row(Kind::Deployment, "ledger"));
    assert_eq!(link_names(&branches[0]).len(), 1);
    assert_eq!(branches[0].links[0].target.name, "ledger-5c4b");
    let pod = f.branches(f.row(Kind::Pod, "ledger-5c4b-fghij"));
    assert_eq!(pod[0].links[0].target.name, "ledger-config");
    assert_eq!(pod[1].links[0].target.name, "ledger");
}

#[test]
fn leaf_kinds_have_no_branches() {
    let f = staging();
    assert!(
        f.branches(f.row(Kind::ConfigMap, "checkout-config"))
            .is_empty()
    );
    assert!(f.branches(f.row(Kind::Service, "checkout")).is_empty());
}

#[test]
fn catalog_without_services_keeps_mounts() {
    let f = staging();
    let no_services: Vec<_> = f
        .catalog
        .iter()
        .filter(|r| r.plural != "services")
        .cloned()
        .collect();
    let pod = f.row(Kind::Pod, "checkout-7d9f-abcde");
    let branches = resolve(&f.topology_with(pod, &no_services).unwrap());
    assert_eq!(link_names(&branches[0]).len(), 1);
    assert!(branches[1].links.is_empty());
    assert_eq!(
        branches[1].issues,
        [issue(None, IssueKind::UnavailableKind)]
    );
    assert_eq!(f.cluster.topology_reads(Kind::Service), 0);
}

#[test]
fn catalog_without_replicasets_reports_unavailable_without_reading() {
    let f = staging();
    let no_rs: Vec<_> = f
        .catalog
        .iter()
        .filter(|r| r.plural != "replicasets")
        .cloned()
        .collect();
    let deployment = f.row(Kind::Deployment, "checkout");
    let branches = resolve(&f.topology_with(deployment, &no_rs).unwrap());
    assert!(branches[0].links.is_empty());
    assert_eq!(
        branches[0].issues,
        [issue(None, IssueKind::UnavailableKind)]
    );
    assert_eq!(f.cluster.topology_reads(Kind::ReplicaSet), 0);
}

#[test]
fn denied_services_leave_the_configmap_link_usable() {
    let f = staging();
    f.cluster.forbid("", "services");
    let branches = f.branches(f.row(Kind::Pod, "checkout-7d9f-abcde"));
    assert_eq!(link_names(&branches[0]).len(), 1);
    assert!(branches[0].issues.is_empty());
    assert!(branches[1].links.is_empty());
    assert_eq!(branches[1].issues, [issue(None, IssueKind::Forbidden)]);
}

#[test]
fn deleted_configmap_is_missing_but_the_service_link_survives() {
    let f = staging();
    let pod = f.row(Kind::Pod, "checkout-7d9f-abcde");
    f.cluster.set_facts(Kind::ConfigMap, vec![]);
    let branches = f.branches(pod);
    assert!(branches[0].links.is_empty());
    assert_eq!(
        branches[0].issues,
        [issue(Some("checkout-config"), IssueKind::MissingTarget)]
    );
    assert_eq!(link_names(&branches[1]).len(), 1);
}

#[test]
fn replaced_or_deleted_source_is_reported_not_linked() {
    let f = staging();
    let mut stale = f.row(Kind::Deployment, "checkout");
    stale.uid = "old-uid".into();
    assert_eq!(
        f.topology_with(stale, &f.catalog),
        Err(TopologyError::Replaced)
    );

    let mut gone = f.row(Kind::Deployment, "checkout");
    gone.name = "deleted".into();
    assert_eq!(
        f.topology_with(gone, &f.catalog),
        Err(TopologyError::Missing)
    );
}

#[test]
fn unsupported_source_fails_before_any_read() {
    let f = staging();
    let widget = f
        .catalog
        .iter()
        .find(|r| r.group == "a.example")
        .unwrap()
        .clone();
    let outside = Resource {
        group: "a.example".into(),
        version: "v1".into(),
        kind: "Gadget".into(),
        singular: "gadget".into(),
        plural: "gadgets".into(),
        short_names: vec![],
        namespaced: true,
    };
    let source = |resource| ObjectRef {
        resource,
        namespace: "payments".into(),
        name: "widget-alpha".into(),
        uid: "u".into(),
    };
    assert_eq!(
        f.topology_with(source(outside), &f.catalog),
        Err(TopologyError::Unsupported)
    );
    for kind in [
        Kind::Deployment,
        Kind::ReplicaSet,
        Kind::Pod,
        Kind::Service,
        Kind::ConfigMap,
    ] {
        assert_eq!(f.cluster.topology_reads(kind), 0);
    }
    assert_eq!(
        f.topology_with(source(widget), &f.catalog),
        Err(TopologyError::Missing),
        "a namespaced kind in the catalog is now read"
    );
    for kind in [
        Kind::Deployment,
        Kind::ReplicaSet,
        Kind::Pod,
        Kind::Service,
        Kind::ConfigMap,
    ] {
        assert_eq!(f.cluster.topology_reads(kind), 0);
    }
}

#[test]
fn another_namespaced_kind_is_read_from_others() {
    let f = staging();
    let widget = f
        .catalog
        .iter()
        .find(|r| r.group == "a.example")
        .unwrap()
        .clone();
    let deployment = f.row(Kind::Deployment, "checkout");
    let other = ObjectRef {
        resource: widget,
        namespace: "payments".into(),
        name: "widget-alpha".into(),
        uid: "w1".into(),
    };
    let owners = vec![Owner {
        uid: deployment.uid.clone(),
        group: "apps".into(),
        kind: "Deployment".into(),
        name: deployment.name.clone(),
    }];
    f.cluster.set_others(vec![Facts {
        object: other.clone(),
        labels: Default::default(),
        owners,
        pod: None,
        service_selector: None,
    }]);

    let branches = f.branches(other.clone());
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].relation, Relation::OwnedBy);
    assert_eq!(
        link_names(&branches[0]),
        [("checkout", deployment.uid.as_str())]
    );

    f.cluster.forbid("a.example", "widgets");
    assert!(matches!(
        f.topology_with(other, &f.catalog),
        Err(TopologyError::Failure(Failure::Forbidden(_)))
    ));
}

#[test]
fn forbidden_source_kind_is_a_failure() {
    let f = staging();
    let deployment = f.row(Kind::Deployment, "checkout");
    f.cluster.forbid("apps", "deployments");
    assert!(matches!(
        f.topology_with(deployment, &f.catalog),
        Err(TopologyError::Failure(Failure::Forbidden(_)))
    ));
}

#[test]
fn held_topology_counts_as_active_and_is_dropped_without_reading() {
    let f = staging();
    let deployment = f.row(Kind::Deployment, "checkout");
    let gate = f.cluster.hold_topology();
    let mut fut = f.backend.topology(deployment, f.catalog.clone().into());
    assert!(
        (&mut fut).now_or_never().is_none(),
        "held request must stay pending"
    );
    assert_eq!(f.backend.active_requests(), 1);
    drop(fut);
    assert_eq!(f.backend.active_requests(), 0);
    assert_eq!(f.cluster.topology_reads(Kind::Deployment), 0);
    drop(gate);
}

#[test]
fn released_topology_completes_and_stops_counting_as_active() {
    let f = staging();
    let deployment = f.row(Kind::Deployment, "checkout");
    let gate = f.cluster.hold_topology();
    let mut fut = f.backend.topology(deployment, f.catalog.clone().into());
    assert!(
        (&mut fut).now_or_never().is_none(),
        "held request stays pending"
    );
    assert_eq!(f.backend.active_requests(), 1);

    gate.release();
    let snapshot = block_on(fut).expect("snapshot after release");
    assert_eq!(snapshot.source.object.name, "checkout");
    assert_eq!(f.backend.active_requests(), 0);
    assert_eq!(f.cluster.topology_reads(Kind::ReplicaSet), 1);
}

#[test]
fn the_slow_demo_context_is_one_connected_workload() {
    let f = fixture(1);
    let deployment = f.row(Kind::Deployment, "slow-checkout");
    let rs = f.row(Kind::ReplicaSet, "slow-checkout-6b8d");
    let pod = f.row(Kind::Pod, "slow-checkout-6b8d-xk2lm");
    let cm = f.row(Kind::ConfigMap, "slow-checkout-config");
    let svc = f.row(Kind::Service, "slow-checkout");

    let branches = f.branches(deployment);
    assert_eq!(
        link_names(&branches[0]),
        [("slow-checkout-6b8d", rs.uid.as_str())]
    );

    let branches = f.branches(rs);
    assert_eq!(
        link_names(&branches[0]),
        [("slow-checkout-6b8d-xk2lm", pod.uid.as_str())]
    );

    let branches = f.branches(pod);
    assert_eq!(
        link_names(&branches[0]),
        [("slow-checkout-config", cm.uid.as_str())]
    );
    assert_eq!(
        link_names(&branches[1]),
        [("slow-checkout", svc.uid.as_str())]
    );
    assert!(branches.iter().all(|b| b.issues.is_empty()), "{branches:?}");
}

#[test]
fn invalid_source_identity_is_rejected_before_mock_reads() {
    let f = staging();
    let mut source = f.row(Kind::Deployment, "checkout");
    source.uid.clear();
    assert_eq!(
        f.topology_with(source.clone(), &f.catalog),
        Err(TopologyError::MissingUid)
    );
    source.name.clear();
    assert_eq!(
        f.topology_with(source, &f.catalog),
        Err(TopologyError::MissingName)
    );
    assert_eq!(f.cluster.topology_reads(Kind::Deployment), 0);
}

#[test]
fn empty_mount_name_keeps_valid_mock_links() {
    let f = staging();
    let source = f.row(Kind::Pod, "checkout-7d9f-abcde");
    let mut facts = f.topology_with(source.clone(), &f.catalog).unwrap().source;
    let pod = facts.pod.as_mut().unwrap();
    pod.config_maps_by_volume
        .get_mut(&pod.mounts[0].volume)
        .unwrap()
        .push(String::new());
    f.cluster.set_facts(Kind::Pod, vec![facts]);
    let branches = f.branches(source);
    assert_eq!(branches[0].issues, [issue(None, IssueKind::MissingName)]);
    assert_eq!(branches[0].links[0].target.name, "checkout-config");
}

#[test]
fn mock_source_without_a_stored_uid_is_unverified() {
    let f = staging();
    let source = f.row(Kind::Deployment, "checkout");
    let mut facts = f.topology_with(source.clone(), &f.catalog).unwrap().source;
    facts.object.uid.clear();
    f.cluster.set_facts(Kind::Deployment, vec![facts]);
    assert_eq!(
        f.topology_with(source, &f.catalog),
        Err(TopologyError::MissingUid)
    );
}

#[test]
fn mock_mount_reports_only_the_requested_missing_uid() {
    let f = staging();
    let source = f.row(Kind::Pod, "checkout-7d9f-abcde");
    let cm = f.row(Kind::ConfigMap, "checkout-config");
    let mut facts = f.topology_with(cm, &f.catalog).unwrap().source;
    facts.object.uid.clear();
    let mut unrelated = facts.clone();
    unrelated.object.name = "unused".into();
    f.cluster.set_facts(Kind::ConfigMap, vec![facts, unrelated]);
    let branches = f.branches(source);
    assert_eq!(
        branches[0].issues,
        [issue(Some("checkout-config"), IssueKind::MissingUid)]
    );
    assert!(branches[0].links.is_empty());
}

#[test]
fn a_missing_optional_configmap_is_reported_as_optional() {
    let f = staging();
    let source = f.row(Kind::Pod, "checkout-7d9f-abcde");
    let mut facts = f.topology_with(source.clone(), &f.catalog).unwrap().source;
    let pod = facts.pod.as_mut().unwrap();
    pod.optional_config_maps.insert("checkout-config".into());
    f.cluster.set_facts(Kind::Pod, vec![facts]);
    f.cluster.set_facts(Kind::ConfigMap, vec![]);
    let branches = f.branches(source);
    assert_eq!(
        branches[0].issues,
        [issue(Some("checkout-config"), IssueKind::MissingOptional)]
    );
}

#[test]
fn events_belong_to_one_uid() {
    let f = staging();
    let pod = f.row(Kind::Pod, "checkout-7d9f-abcde");
    let replica_set = f.row(Kind::ReplicaSet, "checkout-7d9f");
    let events = vec![event("Older", 1), event("Newer", 2)];
    f.cluster.set_events(&pod.uid, events);
    let reasons = |source| -> Vec<String> {
        let snapshot = f.topology_with(source, &f.catalog).unwrap();
        let newest = snapshot.events.newest.into_iter();
        newest.map(|e| e.reason).collect()
    };
    assert_eq!(reasons(pod.clone()), ["Newer", "Older"]);
    assert!(reasons(replica_set).is_empty());

    f.cluster.set_events(&pod.uid, vec![event("Only", 3)]);
    assert_eq!(reasons(pod), ["Only"], "replaced, not added");
}

#[test]
fn refused_events_leave_the_links() {
    let f = staging();
    let pod = f.row(Kind::Pod, "checkout-7d9f-abcde");
    f.cluster.set_events(&pod.uid, vec![event("Hidden", 1)]);
    let allowed = f.topology_with(pod.clone(), &f.catalog).unwrap();
    assert_eq!(allowed.events.newest.len(), 1);

    f.cluster.forbid("", "events");
    let refused = f.topology_with(pod, &f.catalog).unwrap();
    assert_eq!(refused.events.issue, Some(IssueKind::Forbidden));
    assert!(refused.events.newest.is_empty());
    assert_eq!(resolve(&refused), resolve(&allowed));
    assert!(resolve(&refused).iter().all(|b| b.links.len() == 1));
}

#[test]
fn the_demo_explains_its_failing_pods() {
    let f = staging();
    let of = |kind, name| {
        let snapshot = f.topology_with(f.row(kind, name), &f.catalog).unwrap();
        snapshot.events.newest
    };
    let crashing = of(Kind::Pod, "refunds-9c6f-x8vzt");
    let warning = &crashing[0];
    assert_eq!(
        (warning.kind.as_str(), warning.reason.as_str()),
        ("Warning", "BackOff")
    );
    assert_eq!(
        (warning.count, warning.container.as_deref()),
        (14, Some("app"))
    );
    assert_eq!(crashing[1].reason, "Scheduled");
    assert_eq!(
        of(Kind::Deployment, "refunds")[0].reason,
        "ScalingReplicaSet"
    );

    let unpulled = of(Kind::Pod, "notifier-58cc-m4wlt");
    assert_eq!(unpulled.len(), 1, "scheduled too long ago");
    assert_eq!(unpulled[0].reason, "Failed");
    assert!(unpulled[0].message.contains("registry.example/notifier"));

    assert!(of(Kind::Pod, "ledger-5c4b-fghij").is_empty());
}

#[test]
fn the_demo_says_why_a_pod_does_not_run() {
    let f = staging();
    let of = |name: &str| {
        let row = f.row(Kind::Pod, name);
        let snapshot = f.topology_with(row, &f.catalog).unwrap();
        let state = snapshot.source.pod.unwrap().state.expect("a state");
        let ready = state.conditions.iter().find(|c| c.kind == "Ready").unwrap();
        let ready = ready.status == "True";
        let mut rows = f.backend.watch(&f.resource(Kind::Pod), Some("payments"));
        let Some(WatchUpdate::Snapshot(rows)) = block_on(rows.next()) else {
            panic!("no snapshot")
        };
        let row = rows.into_iter().find(|row| row.name == name).unwrap();
        let health = row.health.unwrap();
        assert_eq!(ready, health.ready == health.desired, "as in the table");
        (ready, state.containers)
    };

    let (ready, containers) = of("refunds-9c6f-x8vzt");
    assert!(!ready);
    let [app] = &containers[..] else {
        panic!("{containers:?}")
    };
    assert!(matches!(&app.now, Now::Waiting { reason, .. } if reason == "CrashLoopBackOff"));
    assert_eq!((app.name.as_str(), app.restarts), ("app", 14));
    let last = app.last.as_ref().unwrap();
    assert_eq!((last.reason.as_str(), last.exit_code), ("Error", Some(1)));
    assert_eq!(last.message.0, "panic: cannot reach ledger");

    let (ready, containers) = of("notifier-58cc-m4wlt");
    assert!(!ready);
    let app = &containers[0];
    assert!(matches!(&app.now, Now::Waiting { reason, .. } if reason == "ImagePullBackOff"));
    assert_eq!((app.restarts, &app.last), (0, &None));

    let (ready, containers) = of("checkout-7d9f-abcde");
    assert!(ready);
    let [migrate, app] = &containers[..] else {
        panic!("{containers:?}")
    };
    assert_eq!(migrate.kind, ContainerKind::Init);
    assert!(matches!(&migrate.now, Now::Ended(ended) if ended.reason == "Completed"));
    assert!(matches!(app.now, Now::Running { .. }));
    assert_eq!((app.ready, app.restarts), (true, 2));
}

#[test]
fn the_demo_says_what_a_pod_runs() {
    let f = staging();
    let mut watch = f.backend.watch(&f.resource(Kind::Pod), Some("payments"));
    let Some(WatchUpdate::Snapshot(rows)) = block_on(watch.next()) else {
        panic!("no snapshot")
    };
    let state = |name: &str| {
        let row = f.row(Kind::Pod, name);
        let snapshot = f.topology_with(row, &f.catalog).unwrap();
        snapshot.source.pod.unwrap().state.expect("a state")
    };
    assert!(rows.len() > 1);
    for row in &rows {
        let state = state(&row.name);
        let cell = |title: &str| {
            let mut cells = row.extra.iter();
            cells.find(|(c, _)| c.title == title).unwrap().1.to_string()
        };
        assert_eq!([state.node, state.ip], [cell("Node"), cell("IP")]);
    }

    let checkout = state("checkout-7d9f-abcde");
    assert_eq!(checkout.qos, "Burstable");
    let app = &checkout.containers[1];
    assert_eq!(app.image, "registry.example/checkout:v2");
    let digest = app
        .image_id
        .strip_prefix("registry.example/checkout@sha256:");
    let digest = digest.expect("an image ID");
    assert!(digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit()));
    let amounts = |of: &std::collections::BTreeMap<String, String>| {
        let amounts = of.iter().map(|(name, amount)| format!("{name} {amount}"));
        amounts.collect::<Vec<_>>()
    };
    let Resources { requests, limits } = &app.resources;
    assert_eq!(amounts(requests), ["cpu 100m", "memory 128Mi"]);
    assert_eq!(amounts(limits), ["memory 256Mi"]);

    let notifier = &state("notifier-58cc-m4wlt").containers[0];
    assert_eq!(notifier.image, "registry.example/notifier:v2");
    assert_eq!(notifier.image_id, "", "it could not be pulled");
}
