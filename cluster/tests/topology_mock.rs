use std::sync::Arc;

use futures::executor::block_on;
use futures::{FutureExt, StreamExt};
use kybernetra::catalog::Resource;
use kybernetra::events::ObjectEvent;
use kybernetra::health::{Health, Level, PodSummary};
use kybernetra::pod::{Now, Resources};
use kybernetra::session::{Failure, Row, WatchUpdate};
use kybernetra::topology::{
    Branch, ClaimRef, ContainerKind, Endpoint, EndpointTarget, Evidence, Facts, Issue, IssueKind,
    Kind, ObjectRef, Owner, PodHealth, Relation, Snapshot, TopologyError, Unread, is_claim,
    resolve,
};
use kybernetra_cluster::mock::{MockCluster, demo};
use kybernetra_cluster::settings::Store;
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
    let backend = block_on(connector.connect(&contexts[context], Store::temp())).unwrap();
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
        self.row_of(self.resource(kind), name)
    }

    fn row_of(&self, resource: Resource, name: &str) -> ObjectRef {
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

    fn rows(&self, kind: Kind) -> Vec<Row> {
        let resource = self.resource(kind);
        let mut stream = self.backend.watch(&resource, Some("payments"));
        let Some(WatchUpdate::Snapshot(rows)) = block_on(stream.next()) else {
            panic!("no snapshot")
        };
        rows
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

fn target(api_version: &str, kind: &str, namespace: &str, name: &str, uid: &str) -> EndpointTarget {
    EndpointTarget {
        api_version: api_version.into(),
        kind: kind.into(),
        namespace: namespace.into(),
        name: name.into(),
        uid: uid.into(),
        malformed: false,
    }
}

fn endpoint(addresses: &[&str], ready: Option<bool>, target: Option<EndpointTarget>) -> Endpoint {
    Endpoint {
        addresses: addresses
            .iter()
            .map(|address| address.to_string())
            .collect(),
        ready,
        target,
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

    let branches = f.branches(pod.clone());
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

    let branches = f.branches(svc);
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert_eq!(
        link_names(&branches[0]),
        [("checkout-7d9f-abcde", pod.uid.as_str())]
    );
    assert!(matches!(
        &branches[0].links[0].evidence,
        Evidence::Endpoint(link)
            if link.addresses == vec!["10.1.2.11".to_string()] && link.ready == Some(true)
    ));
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
    assert_eq!(pod[2].links[0].target.name, "ledger");
}

#[test]
fn ledger_uses_a_bound_claim() {
    let f = staging();
    let pod = f.row(Kind::Pod, "ledger-5c4b-fghij");
    let claim_resource = f
        .catalog
        .iter()
        .find(|resource| is_claim(resource))
        .expect("claim kind")
        .clone();
    let mut stream = f.backend.watch(&claim_resource, Some("payments"));
    let Some(WatchUpdate::Snapshot(rows)) = block_on(stream.next()) else {
        panic!("no snapshot")
    };
    let row = rows
        .iter()
        .find(|row| row.name == "ledger-data")
        .expect("claim row");
    let cells: Vec<_> = row
        .extra
        .columns
        .iter()
        .zip(&row.extra.cells)
        .map(|(column, cell)| (column.title.as_str(), cell.as_str()))
        .collect();
    assert_eq!(
        cells,
        [
            ("Status", "Bound"),
            ("Volume", "pv-ledger"),
            ("Capacity", "10Gi")
        ]
    );
    let claim = f.row_of(claim_resource, "ledger-data");

    let branches = f.branches(pod);
    let claims = branches
        .iter()
        .find(|branch| branch.relation == Relation::Claims)
        .expect("claims branch");
    assert_eq!(link_names(claims), [("ledger-data", claim.uid.as_str())]);
    assert_eq!(
        claims.links[0].evidence,
        Evidence::Claim(kybernetra::topology::ClaimLink {
            state: "Bound".into(),
            paths: ["/var/lib/ledger".to_string()].into(),
        })
    );
    assert_eq!(
        match &claims.links[0].evidence {
            Evidence::Claim(link) => link.text(),
            other => panic!("unexpected evidence: {other:?}"),
        },
        "Bound, used at /var/lib/ledger"
    );

    let followed = f
        .topology_with(claims.links[0].target.clone(), &f.catalog)
        .expect("claim snapshot");
    assert_eq!(followed.source.object.name, "ledger-data");
    assert_eq!(followed.source.object.uid, claim.uid);
}

#[test]
fn mock_claims_are_refused_missing_or_not_owned() {
    let f = staging();
    let pod = f.row(Kind::Pod, "ledger-5c4b-fghij");
    f.cluster.forbid("", "persistentvolumeclaims");
    let branches = f.branches(pod.clone());
    let claims = branches
        .iter()
        .find(|branch| branch.relation == Relation::Claims)
        .expect("claims branch");
    assert!(claims.links.is_empty());
    assert_eq!(
        claims.issues,
        [issue(Some("ledger-data"), IssueKind::Forbidden)]
    );

    let f = staging();
    let pod = f.row(Kind::Pod, "ledger-5c4b-fghij");
    f.cluster.set_others(vec![]);
    let branches = f.branches(pod.clone());
    let claims = branches
        .iter()
        .find(|branch| branch.relation == Relation::Claims)
        .expect("claims branch");
    assert!(claims.links.is_empty());
    assert_eq!(
        claims.issues,
        [issue(Some("ledger-data"), IssueKind::MissingTarget)]
    );

    let f = staging();
    let pod = f.row(Kind::Pod, "ledger-5c4b-fghij");
    let mut source = f.topology_with(pod.clone(), &f.catalog).unwrap().source;
    let pod_facts = source.pod.as_mut().expect("pod facts");
    pod_facts.claims_by_volume.clear();
    pod_facts.claims_by_volume.insert(
        "scratch".into(),
        ClaimRef {
            name: "ledger-data".into(),
            ephemeral: true,
        },
    );
    f.cluster.set_facts(Kind::Pod, vec![source]);
    let branches = f.branches(pod);
    let claims = branches
        .iter()
        .find(|branch| branch.relation == Relation::Claims)
        .expect("claims branch");
    assert!(claims.links.is_empty());
    assert_eq!(
        claims.issues,
        [issue(Some("ledger-data"), IssueKind::NotOwned)]
    );
}

#[test]
fn checkout_uses_no_claim() {
    let f = staging();
    let branches = f.branches(f.row(Kind::Pod, "checkout-7d9f-abcde"));
    assert!(
        branches
            .iter()
            .all(|branch| branch.relation != Relation::Claims)
    );
}

#[test]
fn a_config_map_has_no_branches() {
    let f = staging();
    assert!(
        f.branches(f.row(Kind::ConfigMap, "checkout-config"))
            .is_empty()
    );
}

#[test]
fn a_service_lists_ready_and_unready_endpoints() {
    let f = staging();
    let svc = f.row(Kind::Service, "refunds");
    let ready = f.row(Kind::Pod, "refunds-9c6f-h2kqp");
    let unready = f.row(Kind::Pod, "refunds-9c6f-x8vzt");

    let branches = f.branches(svc);
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert_eq!(
        link_names(&branches[0]),
        [
            ("refunds-9c6f-h2kqp", ready.uid.as_str()),
            ("refunds-9c6f-x8vzt", unready.uid.as_str()),
        ]
    );
    let evidence: Vec<_> = branches[0]
        .links
        .iter()
        .map(|link| match &link.evidence {
            Evidence::Endpoint(link) => link.text(),
            other => panic!("unexpected evidence: {other:?}"),
        })
        .collect();
    assert_eq!(evidence, ["10.1.2.14, ready", "10.1.2.15, not ready"]);
    assert_eq!(f.cluster.endpoint_slice_reads(), 1);
    assert_eq!(f.cluster.topology_reads(Kind::Service), 1);
}

#[test]
fn a_service_that_selects_no_pod_has_no_endpoints() {
    let f = staging();
    let branches = f.branches(f.row(Kind::Service, "reconciler"));
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert!(branches[0].links.is_empty());
    assert!(branches[0].issues.is_empty());
}

#[test]
fn endpoint_slices_that_cannot_be_read_are_not_empty() {
    let f = staging();
    f.cluster.forbid("discovery.k8s.io", "endpointslices");
    let branches = f.branches(f.row(Kind::Service, "checkout"));
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert!(branches[0].links.is_empty());
    assert_eq!(branches[0].issues, [issue(None, IssueKind::Forbidden)]);

    let f = staging();
    let no_slices: Vec<_> = f
        .catalog
        .iter()
        .filter(|r| r.plural != "endpointslices")
        .cloned()
        .collect();
    let svc = f.row(Kind::Service, "checkout");
    let branches = resolve(&f.topology_with(svc, &no_slices).unwrap());
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert!(branches[0].links.is_empty());
    assert_eq!(
        branches[0].issues,
        [issue(None, IssueKind::UnavailableKind)]
    );
    assert_eq!(f.cluster.endpoint_slice_reads(), 0);
}

#[test]
fn endpoint_slices_without_pods_in_the_catalog_are_still_shown() {
    let f = staging();
    let no_pods: Vec<_> = f
        .catalog
        .iter()
        .filter(|r| r.plural != "pods")
        .cloned()
        .collect();
    let svc = f.row(Kind::Service, "checkout");
    let branches = resolve(&f.topology_with(svc.clone(), &no_pods).unwrap());
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert!(branches[0].links.is_empty());
    assert_eq!(
        branches[0].issues,
        [issue(
            Some("Pod checkout-7d9f-abcde: 10.1.2.11, ready"),
            IssueKind::NotLinked
        )]
    );
    assert_eq!(f.cluster.endpoint_slice_reads(), 1);

    f.cluster.set_endpoints(
        "payments",
        "checkout",
        vec![endpoint(
            &["10.1.2.11"],
            Some(true),
            Some(target("", "Pod", "payments", "checkout-7d9f-abcde", "")),
        )],
    );
    let branches = resolve(&f.topology_with(svc, &no_pods).unwrap());
    assert!(branches[0].links.is_empty());
    assert_eq!(
        branches[0].issues,
        [issue(
            Some("Pod checkout-7d9f-abcde: 10.1.2.11, ready"),
            IssueKind::NotLinked
        )]
    );
}

#[test]
fn a_controller_target_ref_without_api_version_links_its_pod() {
    let f = staging();
    let pod = f.row(Kind::Pod, "checkout-7d9f-abcde");
    let svc = f.row(Kind::Service, "checkout");
    let pod_target = |api_version: &str| {
        target(
            api_version,
            "Pod",
            "payments",
            "checkout-7d9f-abcde",
            &pod.uid,
        )
    };
    f.cluster.set_endpoints(
        "payments",
        "checkout",
        vec![
            endpoint(&["10.1.2.11"], Some(true), Some(pod_target(""))),
            endpoint(&["10.1.2.12"], Some(true), Some(pod_target("v1"))),
            endpoint(&["10.1.2.22"], Some(true), Some(pod_target("/v1"))),
            endpoint(&["10.1.2.24"], Some(true), Some(pod_target("apps/v1"))),
        ],
    );

    let branches = f.branches(svc);
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert_eq!(
        link_names(&branches[0]),
        [("checkout-7d9f-abcde", pod.uid.as_str())]
    );
    assert_eq!(branches[0].links.len(), 1);
    assert!(matches!(
        &branches[0].links[0].evidence,
        Evidence::Endpoint(link)
            if link.addresses == vec!["10.1.2.11".to_string(), "10.1.2.12".to_string()]
                && link.ready == Some(true)
    ));
    assert_eq!(
        branches[0].issues,
        [
            issue(
                Some("Pod checkout-7d9f-abcde: 10.1.2.22, ready"),
                IssueKind::NotLinked
            ),
            issue(
                Some("Pod checkout-7d9f-abcde: 10.1.2.24, ready"),
                IssueKind::NotLinked
            ),
        ]
    );
}

#[test]
fn a_malformed_target_is_a_note_only() {
    let f = staging();
    let svc = f.row(Kind::Service, "checkout");
    let mut malformed = target("", "Pod", "payments", "checkout-7d9f-abcde", "");
    malformed.malformed = true;
    f.cluster.set_endpoints(
        "payments",
        "checkout",
        vec![endpoint(&["10.1.2.11"], Some(true), Some(malformed))],
    );

    let branches = f.branches(svc);
    assert!(branches[0].links.is_empty());
    assert_eq!(
        branches[0].issues,
        [issue(
            Some("Pod checkout-7d9f-abcde: 10.1.2.11, ready"),
            IssueKind::NotLinked
        )]
    );
}

#[test]
fn endpoints_without_a_pod_are_notes_and_dual_stack_pods_merge() {
    let f = staging();
    let svc = f.row(Kind::Service, "checkout");
    let checkout = f.row(Kind::Pod, "checkout-7d9f-abcde");
    let ledger = f.row(Kind::Pod, "ledger-5c4b-fghij");
    let refunds = f.row(Kind::Pod, "refunds-9c6f-h2kqp");
    f.cluster.set_endpoints(
        "payments",
        "checkout",
        vec![
            endpoint(&["10.1.2.99"], Some(true), None),
            endpoint(
                &["10.0.0.4"],
                None,
                Some(target("", "Node", "", "node-a", "n1")),
            ),
            endpoint(
                &["10.1.2.20"],
                Some(true),
                Some(target("", "Pod", "other", "name", "p20")),
            ),
            endpoint(
                &["10.1.2.21"],
                Some(false),
                Some(target("", "Pod", "payments", "../../secrets/x", "p21")),
            ),
            endpoint(
                &["10.1.2.22"],
                Some(true),
                Some(target(
                    "/v1",
                    "Pod",
                    "payments",
                    "checkout-7d9f-abcde",
                    "p22",
                )),
            ),
            endpoint(
                &["10.1.2.24"],
                Some(true),
                Some(target(
                    "apps/v1",
                    "Pod",
                    "payments",
                    "checkout-7d9f-abcdd",
                    "p24",
                )),
            ),
            endpoint(
                &["10.1.2.23"],
                Some(true),
                Some(target("", "Pod", "payments", "checkout\u{0007}", "p23")),
            ),
            endpoint(
                &["10.1.2.11"],
                Some(true),
                Some(target(
                    "",
                    "Pod",
                    "payments",
                    "checkout-7d9f-abcde",
                    &checkout.uid,
                )),
            ),
            endpoint(
                &["fd00::11"],
                Some(true),
                Some(target(
                    "",
                    "Pod",
                    "payments",
                    "checkout-7d9f-abcde",
                    &checkout.uid,
                )),
            ),
            endpoint(
                &["10.1.2.30"],
                Some(true),
                Some(target(
                    "",
                    "Pod",
                    "payments",
                    "ledger-5c4b-fghij",
                    &ledger.uid,
                )),
            ),
            endpoint(
                &["10.1.2.31"],
                Some(false),
                Some(target(
                    "",
                    "Pod",
                    "payments",
                    "ledger-5c4b-fghij",
                    &ledger.uid,
                )),
            ),
            endpoint(
                &["10.1.2.32"],
                None,
                Some(target(
                    "",
                    "Pod",
                    "payments",
                    "refunds-9c6f-h2kqp",
                    &refunds.uid,
                )),
            ),
        ],
    );

    let branches = f.branches(svc);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert_eq!(
        link_names(&branches[0]),
        [
            ("checkout-7d9f-abcde", checkout.uid.as_str()),
            ("ledger-5c4b-fghij", ledger.uid.as_str()),
            ("refunds-9c6f-h2kqp", refunds.uid.as_str()),
        ]
    );
    let evidence = |branch: &Branch| {
        branch
            .links
            .iter()
            .map(|link| match &link.evidence {
                Evidence::Endpoint(link) => link.clone(),
                other => panic!("unexpected evidence: {other:?}"),
            })
            .collect::<Vec<_>>()
    };
    let links = evidence(&branches[0]);
    assert_eq!(
        links[0].addresses,
        vec!["10.1.2.11".to_string(), "fd00::11".to_string()]
    );
    assert_eq!(links[0].ready, Some(true));
    assert_eq!(links[1].ready, None);
    assert_eq!(links[2].ready, None);
    assert_eq!(
        branches[0].issues,
        [
            issue(Some("10.1.2.99, ready"), IssueKind::NotLinked),
            issue(
                Some("Node node-a: 10.0.0.4, readiness unknown"),
                IssueKind::NotLinked
            ),
            issue(
                Some("Pod other/name: 10.1.2.20, ready"),
                IssueKind::NotLinked
            ),
            issue(
                Some("Pod ../../secrets/x: 10.1.2.21, not ready"),
                IssueKind::NotLinked
            ),
            issue(
                Some("Pod checkout-7d9f-abcde: 10.1.2.22, ready"),
                IssueKind::NotLinked
            ),
            issue(
                Some("Pod checkout-7d9f-abcdd: 10.1.2.24, ready"),
                IssueKind::NotLinked
            ),
            issue(Some("Pod checkout: 10.1.2.23, ready"), IssueKind::NotLinked),
        ]
    );
}

#[test]
fn an_endpoint_pod_without_uid_or_name_keeps_its_text() {
    let f = staging();
    let svc = f.row(Kind::Service, "checkout");
    f.cluster.set_endpoints(
        "payments",
        "checkout",
        vec![
            endpoint(
                &["10.1.2.11"],
                Some(true),
                Some(target("", "Pod", "payments", "checkout-7d9f-abcde", "")),
            ),
            endpoint(
                &["10.1.2.12"],
                Some(false),
                Some(target("", "Pod", "payments", "", "p10")),
            ),
        ],
    );

    let branches = f.branches(svc);
    assert!(branches[0].links.is_empty());
    assert_eq!(
        branches[0].issues,
        [
            issue(
                Some("Pod checkout-7d9f-abcde: 10.1.2.11, ready"),
                IssueKind::NotLinked
            ),
            issue(Some("checkout-7d9f-abcde"), IssueKind::MissingUid),
            issue(Some("Pod: 10.1.2.12, not ready"), IssueKind::NotLinked),
            issue(None, IssueKind::MissingName),
        ]
    );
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
        endpoint: None,
        claim: None,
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

    let branches = f.branches(pod.clone());
    assert_eq!(
        link_names(&branches[0]),
        [("slow-checkout-config", cm.uid.as_str())]
    );
    assert_eq!(
        link_names(&branches[1]),
        [("slow-checkout", svc.uid.as_str())]
    );
    assert!(branches.iter().all(|b| b.issues.is_empty()), "{branches:?}");

    let branches = f.branches(svc);
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert_eq!(
        link_names(&branches[0]),
        [("slow-checkout-6b8d-xk2lm", pod.uid.as_str())]
    );
    assert!(matches!(
        &branches[0].links[0].evidence,
        Evidence::Endpoint(link) if link.ready == Some(true)
    ));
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

fn known(snapshot: &Snapshot) -> &PodSummary {
    match snapshot.pod_health.as_ref().expect("pod health") {
        PodHealth::Known(summary) => summary,
        other => panic!("expected known health, got {other:?}"),
    }
}

fn unknown(snapshot: &Snapshot) -> (Kind, Unread) {
    match snapshot.pod_health.as_ref().expect("pod health") {
        PodHealth::Unknown(kind, unread) => (*kind, *unread),
        other => panic!("expected unknown health, got {other:?}"),
    }
}

fn ready_of(snapshot: &Snapshot) -> Option<bool> {
    let state = snapshot.source.pod.as_ref()?.state.as_ref()?;
    state
        .conditions
        .iter()
        .find(|condition| condition.kind == "Ready")
        .and_then(|condition| match condition.status.as_str() {
            "True" => Some(true),
            "False" => Some(false),
            _ => None,
        })
}

#[test]
fn demo_workloads_summarize_their_pods() {
    let f = staging();
    let snapshot = f
        .topology_with(f.row(Kind::Deployment, "refunds"), &f.catalog)
        .unwrap();
    let refunds = known(&snapshot);
    assert_eq!((refunds.desired, refunds.active, refunds.ready), (2, 2, 1));
    assert_eq!(refunds.reasons, [("CrashLoopBackOff".into(), 1)]);
    assert_eq!(refunds.level, Level::Warning);
    assert_eq!(refunds.rollout.as_deref(), Some("Degraded"));

    let snapshot = f
        .topology_with(f.row(Kind::Deployment, "checkout"), &f.catalog)
        .unwrap();
    let checkout = known(&snapshot);
    assert_eq!(
        (checkout.desired, checkout.active, checkout.ready),
        (1, 1, 1)
    );
    assert_eq!(checkout.level, Level::Good);
    assert_eq!(checkout.rollout, None);

    let snapshot = f
        .topology_with(f.row(Kind::Deployment, "reconciler"), &f.catalog)
        .unwrap();
    let reconciler = known(&snapshot);
    assert_eq!(
        (reconciler.desired, reconciler.active, reconciler.ready),
        (0, 0, 0)
    );
    assert_eq!(reconciler.level, Level::Neutral);
    assert_eq!(reconciler.rollout, None);
}

#[test]
fn every_demo_workload_health_counts_exactly_its_owned_pods() {
    for context in [0, 1] {
        let f = fixture(context);
        for deployment in f.rows(Kind::Deployment) {
            let source = ObjectRef {
                resource: f.resource(Kind::Deployment),
                namespace: "payments".into(),
                name: deployment.name.clone(),
                uid: deployment.uid.clone(),
            };
            let snapshot = f.topology_with(source.clone(), &f.catalog).unwrap();
            let summary = known(&snapshot);
            let branches = resolve(&snapshot);
            let owned_sets = &branches[0];
            assert_eq!(owned_sets.relation, Relation::Owns);
            let mut pods = 0;
            let mut ready = 0;
            for rs_link in &owned_sets.links {
                let rs = rs_link.target.clone();
                let rs_snapshot = f.topology_with(rs.clone(), &f.catalog).unwrap();
                assert_eq!(rs_snapshot.source.owners.len(), 1, "{context} {}", rs.name);
                let owner = &rs_snapshot.source.owners[0];
                assert_eq!(
                    (
                        owner.uid.as_str(),
                        owner.group.as_str(),
                        owner.kind.as_str()
                    ),
                    (source.uid.as_str(), "apps", "Deployment")
                );
                let rs_summary = known(&rs_snapshot);
                let rs_branches = resolve(&rs_snapshot);
                let rs_pods = &rs_branches[0];
                assert_eq!(rs_pods.relation, Relation::Owns);
                let mut rs_active = 0;
                let mut rs_ready = 0;
                for pod_link in &rs_pods.links {
                    let pod = pod_link.target.clone();
                    let pod_snapshot = f.topology_with(pod.clone(), &f.catalog).unwrap();
                    assert_eq!(
                        pod_snapshot.source.owners.len(),
                        1,
                        "{context} {}",
                        pod.name
                    );
                    let owner = &pod_snapshot.source.owners[0];
                    assert_eq!(
                        (
                            owner.uid.as_str(),
                            owner.group.as_str(),
                            owner.kind.as_str()
                        ),
                        (rs.uid.as_str(), "apps", "ReplicaSet")
                    );
                    let pod_branches = resolve(&pod_snapshot);
                    let owned_by = pod_branches
                        .iter()
                        .find(|branch| branch.relation == Relation::OwnedBy)
                        .expect("owned by");
                    assert_eq!(owned_by.links.len(), 1);
                    assert_eq!(owned_by.links[0].target.uid, rs.uid);
                    pods += 1;
                    rs_active += 1;
                    if ready_of(&pod_snapshot) == Some(true) {
                        ready += 1;
                        rs_ready += 1;
                    }
                }
                assert_eq!(
                    (rs_summary.active, rs_summary.ready),
                    (rs_active, rs_ready),
                    "{context} {}",
                    rs.name
                );
                let rs_owned_by = rs_branches
                    .iter()
                    .find(|branch| branch.relation == Relation::OwnedBy)
                    .expect("owned by");
                assert_eq!(rs_owned_by.links.len(), 1);
                assert_eq!(rs_owned_by.links[0].target.uid, source.uid);
            }
            assert_eq!(
                (summary.active, summary.ready),
                (pods, ready),
                "{context} {}",
                deployment.name
            );
        }
    }
}

#[test]
fn forbidden_pods_or_replicasets_are_unknown() {
    let f = staging();
    let deployment = f.row(Kind::Deployment, "checkout");
    f.cluster.forbid("", "pods");
    let snapshot = f.topology_with(deployment.clone(), &f.catalog).unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Forbidden));
    let branches = resolve(&snapshot);
    let names: Vec<_> = link_names(&branches[0])
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["checkout-7d9f"]);

    let f = staging();
    let deployment = f.row(Kind::Deployment, "checkout");
    f.cluster.forbid("apps", "replicasets");
    let snapshot = f.topology_with(deployment, &f.catalog).unwrap();
    assert_eq!(unknown(&snapshot), (Kind::ReplicaSet, Unread::Forbidden));
    assert!(resolve(&snapshot)[0].links.is_empty());
}

#[test]
fn a_running_row_does_not_override_the_ready_condition() {
    let f = staging();
    let deployment = f.row(Kind::Deployment, "checkout");
    let pod = f.row(Kind::Pod, "checkout-7d9f-abcde");
    let mut facts = f.topology_with(pod, &f.catalog).unwrap().source;
    let rows = f.rows(Kind::Pod);
    let row = rows
        .iter()
        .find(|row| row.name == "checkout-7d9f-abcde")
        .expect("pod row");
    assert_eq!(row.health.as_ref().unwrap().status, "Running");
    assert_eq!(
        (
            row.health.as_ref().unwrap().ready,
            row.health.as_ref().unwrap().desired
        ),
        (1, 1)
    );

    for condition in &mut facts
        .pod
        .as_mut()
        .unwrap()
        .state
        .as_mut()
        .unwrap()
        .conditions
    {
        if condition.kind == "Ready" {
            condition.status = "False".into();
        }
    }
    f.cluster.set_facts(Kind::Pod, vec![facts.clone()]);
    f.cluster.set_rows("", "pods", rows.clone());
    let snapshot = f.topology_with(deployment.clone(), &f.catalog).unwrap();
    let summary = known(&snapshot);
    assert_eq!(summary.ready, 0);
    assert_eq!(summary.reasons, [("Not ready".into(), 1)]);

    facts
        .pod
        .as_mut()
        .unwrap()
        .state
        .as_mut()
        .unwrap()
        .conditions
        .retain(|condition| condition.kind != "Ready");
    f.cluster.set_facts(Kind::Pod, vec![facts]);
    f.cluster.set_rows("", "pods", rows);
    let snapshot = f.topology_with(deployment, &f.catalog).unwrap();
    let summary = known(&snapshot);
    assert_eq!(summary.ready, 0);
    assert_eq!(summary.reasons, [("Readiness unknown".into(), 1)]);
}

#[test]
fn changing_conditions_and_rows_is_seen_by_the_next_read() {
    let f = staging();
    let deployment = f.row(Kind::Deployment, "checkout");
    let pod = f.row(Kind::Pod, "checkout-7d9f-abcde");
    assert_eq!(
        known(&f.topology_with(deployment.clone(), &f.catalog).unwrap()).level,
        Level::Good
    );
    let mut facts = f.topology_with(pod, &f.catalog).unwrap().source;
    let mut rows = f.rows(Kind::Pod);
    let row = rows
        .iter_mut()
        .find(|row| row.name == "checkout-7d9f-abcde")
        .expect("pod row");

    for condition in &mut facts
        .pod
        .as_mut()
        .unwrap()
        .state
        .as_mut()
        .unwrap()
        .conditions
    {
        if condition.kind == "Ready" {
            condition.status = "False".into();
        }
    }
    row.health = Some(Health {
        ready: 0,
        desired: 1,
        status: "CrashLoopBackOff".into(),
        level: Level::Bad,
    });
    f.cluster.set_facts(Kind::Pod, vec![facts.clone()]);
    f.cluster.set_rows("", "pods", rows.clone());
    let snapshot = f.topology_with(deployment.clone(), &f.catalog).unwrap();
    let summary = known(&snapshot);
    assert_eq!(summary.ready, 0);
    assert_eq!(summary.reasons, [("CrashLoopBackOff".into(), 1)]);
    assert_eq!(summary.level, Level::Bad);

    for condition in &mut facts
        .pod
        .as_mut()
        .unwrap()
        .state
        .as_mut()
        .unwrap()
        .conditions
    {
        if condition.kind == "Ready" {
            condition.status = "True".into();
        }
    }
    let row = rows
        .iter_mut()
        .find(|row| row.name == "checkout-7d9f-abcde")
        .expect("pod row");
    row.health = Some(Health {
        ready: 1,
        desired: 1,
        status: "Running".into(),
        level: Level::Good,
    });
    f.cluster.set_facts(Kind::Pod, vec![facts]);
    f.cluster.set_rows("", "pods", rows);
    let snapshot = f.topology_with(deployment, &f.catalog).unwrap();
    let summary = known(&snapshot);
    assert_eq!(summary.ready, 1);
    assert_eq!(summary.level, Level::Good);
}

#[test]
fn a_missing_pod_state_or_row_is_unknown() {
    let f = staging();
    let deployment = f.row(Kind::Deployment, "checkout");
    let pod = f.row(Kind::Pod, "checkout-7d9f-abcde");
    let mut facts = f.topology_with(pod, &f.catalog).unwrap().source;
    facts.pod.as_mut().unwrap().state = None;
    f.cluster.set_facts(Kind::Pod, vec![facts]);
    let snapshot = f.topology_with(deployment.clone(), &f.catalog).unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Incomplete));

    let f = staging();
    let deployment = f.row(Kind::Deployment, "checkout");
    f.cluster.set_rows("", "pods", vec![]);
    let snapshot = f.topology_with(deployment, &f.catalog).unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Incomplete));

    let f = staging();
    let deployment = f.row(Kind::Deployment, "checkout");
    f.cluster.set_rows("apps", "deployments", vec![]);
    let snapshot = f.topology_with(deployment, &f.catalog).unwrap();
    assert_eq!(unknown(&snapshot), (Kind::Pod, Unread::Incomplete));
}
