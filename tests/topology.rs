mod common;

use std::collections::{BTreeMap, BTreeSet};

use kybernetra::catalog::Resource;
use kybernetra::topology::{
    Branch, ClaimFacts, ClaimLink, ClaimRef, ContainerKind, EndpointLink, Evidence, Facts, Input,
    Issue, IssueKind, Mount, ObjectRef, Owner, PodFacts, Relation, Snapshot, claim_uses, controls,
    is_claim, mounted_config_maps, resolve,
};

fn kind(group: &str, kind: &str, plural: &str) -> Resource {
    common::resource(group, kind, plural, &[], true)
}
fn deployments() -> Resource {
    kind("apps", "Deployment", "deployments")
}
fn replicasets() -> Resource {
    kind("apps", "ReplicaSet", "replicasets")
}
fn pods() -> Resource {
    kind("", "Pod", "pods")
}
fn services() -> Resource {
    kind("", "Service", "services")
}
fn configmaps() -> Resource {
    kind("", "ConfigMap", "configmaps")
}
fn claims() -> Resource {
    kind("", "PersistentVolumeClaim", "persistentvolumeclaims")
}

fn obj(resource: Resource, ns: &str, name: &str, uid: &str) -> ObjectRef {
    ObjectRef {
        resource,
        namespace: ns.into(),
        name: name.into(),
        uid: uid.into(),
    }
}
fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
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
fn owner(name: &str, uid: &str, group: &str, kind: &str) -> Owner {
    Owner {
        uid: uid.into(),
        group: group.into(),
        kind: kind.into(),
        name: name.into(),
    }
}
fn owned(object: ObjectRef, owner_uid: &str, group: &str, owner_kind: &str) -> Facts {
    Facts {
        owners: vec![owner("o", owner_uid, group, owner_kind)],
        ..facts(object)
    }
}
fn mount(container: &str, ck: ContainerKind, volume: &str, path: &str) -> Mount {
    Mount {
        container: container.into(),
        container_kind: ck,
        volume: volume.into(),
        path: path.into(),
    }
}
fn input(relation: Relation, candidates: Vec<Facts>) -> Input {
    Input {
        relation,
        candidates,
        issues: vec![],
    }
}
fn names(branch: &Branch) -> Vec<(&str, &str)> {
    branch
        .links
        .iter()
        .map(|l| (l.target.name.as_str(), l.target.uid.as_str()))
        .collect()
}

fn deployment() -> Facts {
    facts(obj(deployments(), "payments", "checkout", "d1"))
}
fn replicaset_of(uid: &str, name: &str, owner_uid: &str) -> Facts {
    owned(
        obj(replicasets(), "payments", name, uid),
        owner_uid,
        "apps",
        "Deployment",
    )
}
fn owns(source: Facts, candidates: Vec<Facts>) -> Vec<Branch> {
    resolve(&Snapshot {
        source,
        inputs: vec![input(Relation::Owns, candidates)],
        events: Default::default(),
        pod_health: None,
    })
}

#[test]
fn owner_uid_beats_matching_name() {
    let branches = owns(
        deployment(),
        vec![
            // Same name, wrong UID: a recreated Deployment's leftover.
            replicaset_of("rs-old", "checkout-7d9f", "d0"),
            replicaset_of("rs-new", "checkout-7d9f", "d1"),
        ],
    );
    assert_eq!(names(&branches[0]), vec![("checkout-7d9f", "rs-new")]);
    assert_eq!(
        branches[0].links[0].evidence,
        Evidence::Owner(owner("o", "d1", "apps", "Deployment"))
    );
}

#[test]
fn an_owner_is_linked_by_uid_group_and_kind() {
    let source = Facts {
        owners: vec![owner("checkout-7d9f", "rs1", "apps", "ReplicaSet")],
        ..facts(obj(pods(), "payments", "checkout-7d9f-abcde", "p1"))
    };
    let candidate =
        |resource: Resource, name: &str, uid: &str| facts(obj(resource, "payments", name, uid));
    let branches = resolve(&Snapshot {
        source,
        inputs: vec![input(
            Relation::OwnedBy,
            vec![
                candidate(replicasets(), "checkout-7d9f", "rs-old"),
                candidate(
                    kind("example.io", "ReplicaSet", "replicasets"),
                    "checkout-7d9f",
                    "rs1",
                ),
                candidate(
                    kind("apps", "StatefulSet", "statefulsets"),
                    "checkout-7d9f",
                    "rs1",
                ),
                candidate(replicasets(), "other", "rs1"),
                candidate(replicasets(), "checkout-7d9f", "rs1"),
            ],
        )],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(names(&branches[0]), vec![("checkout-7d9f", "rs1")]);
    assert_eq!(
        branches[0].links[0].evidence,
        Evidence::Owner(owner("checkout-7d9f", "rs1", "apps", "ReplicaSet"))
    );
}

#[test]
fn multiple_revisions_sort_by_name_then_uid() {
    let branches = owns(
        deployment(),
        vec![
            replicaset_of("b", "checkout-2", "d1"),
            replicaset_of("z", "checkout-1", "d1"),
            replicaset_of("a", "checkout-1", "d1"),
        ],
    );
    assert_eq!(
        names(&branches[0]),
        vec![
            ("checkout-1", "a"),
            ("checkout-1", "z"),
            ("checkout-2", "b")
        ]
    );
}

#[test]
fn replicaset_owns_pods_but_not_other_kinds() {
    let rs = replicaset_of("rs1", "checkout-1", "d1");
    let pod = owned(
        obj(pods(), "payments", "checkout-1-abcde", "p1"),
        "rs1",
        "apps",
        "ReplicaSet",
    );
    let not_a_pod = owned(
        obj(configmaps(), "payments", "stray", "c9"),
        "rs1",
        "apps",
        "ReplicaSet",
    );
    let branches = owns(rs, vec![pod, not_a_pod]);
    assert_eq!(names(&branches[0]), vec![("checkout-1-abcde", "p1")]);
}

#[test]
fn owner_group_and_kind_must_match() {
    let wrong_kind = owned(
        obj(replicasets(), "payments", "a", "r1"),
        "d1",
        "apps",
        "StatefulSet",
    );
    let wrong_group = owned(
        obj(replicasets(), "payments", "b", "r2"),
        "d1",
        "example.io",
        "Deployment",
    );
    let branches = owns(deployment(), vec![wrong_kind, wrong_group]);
    assert!(branches[0].links.is_empty());
}

#[test]
fn equal_names_across_namespaces_and_custom_kinds_are_rejected() {
    let other_ns = owned(
        obj(replicasets(), "other", "checkout-1", "r1"),
        "d1",
        "apps",
        "Deployment",
    );
    let custom = owned(
        obj(
            kind("example.io", "ReplicaSet", "replicasets"),
            "payments",
            "x",
            "r2",
        ),
        "d1",
        "apps",
        "Deployment",
    );
    let branches = owns(deployment(), vec![other_ns, custom]);
    assert!(branches[0].links.is_empty());
}

#[test]
fn missing_uids_never_link() {
    let no_uid = replicaset_of("", "checkout-1", "d1");
    assert!(
        owns(deployment(), vec![no_uid])
            .pop()
            .unwrap()
            .links
            .is_empty()
    );

    let source_no_uid = facts(obj(deployments(), "payments", "checkout", ""));
    let child = replicaset_of("r1", "checkout-1", "");
    assert!(
        owns(source_no_uid, vec![child])
            .pop()
            .unwrap()
            .links
            .is_empty()
    );
}

fn pod_with(volumes: &[(&str, &str)], mounts: Vec<Mount>) -> Facts {
    Facts {
        labels: map(&[("app", "checkout"), ("tier", "")]),
        pod: Some(PodFacts {
            config_maps_by_volume: volumes
                .iter()
                .map(|(v, c)| (v.to_string(), c.split(',').map(String::from).collect()))
                .collect(),
            optional_config_maps: Default::default(),
            claims_by_volume: Default::default(),
            mounts,
            state: None,
            annotations: vec![],
        }),
        ..facts(obj(pods(), "payments", "checkout-1-abcde", "p1"))
    }
}
fn configmap(name: &str, uid: &str) -> Facts {
    facts(obj(configmaps(), "payments", name, uid))
}

fn claim_facts(
    namespace: &str,
    name: &str,
    uid: &str,
    state: &str,
    controller: Option<&str>,
) -> Facts {
    Facts {
        claim: Some(ClaimFacts {
            state: state.into(),
            controller: controller.map(Into::into),
        }),
        ..facts(obj(claims(), namespace, name, uid))
    }
}

fn pod_with_claims(volumes: &[(&str, &str, bool)], mounts: Vec<Mount>) -> Facts {
    Facts {
        labels: map(&[("app", "checkout")]),
        pod: Some(PodFacts {
            claims_by_volume: volumes
                .iter()
                .map(|(volume, name, ephemeral)| {
                    (
                        volume.to_string(),
                        ClaimRef {
                            name: name.to_string(),
                            ephemeral: *ephemeral,
                        },
                    )
                })
                .collect(),
            mounts,
            ..Default::default()
        }),
        ..facts(obj(pods(), "payments", "checkout-1-abcde", "p1"))
    }
}

#[test]
fn a_claim_links_with_its_state_and_every_path() {
    let pod = pod_with_claims(
        &[("data", "shared", false), ("again", "shared", false)],
        vec![
            mount("app", ContainerKind::Regular, "data", "/data"),
            mount("app", ContainerKind::Regular, "again", "/again"),
        ],
    );
    let branches = resolve(&Snapshot {
        source: pod,
        inputs: vec![input(
            Relation::Claims,
            vec![claim_facts("payments", "shared", "pvc1", "Bound", None)],
        )],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(names(&branches[0]), vec![("shared", "pvc1")]);
    assert_eq!(
        branches[0].links[0].evidence,
        Evidence::Claim(ClaimLink {
            state: "Bound".into(),
            paths: BTreeSet::from(["/again".into(), "/data".into()]),
        })
    );
}

#[test]
fn a_claim_nothing_mounts_is_still_used() {
    let pod = pod_with_claims(&[("idle", "data", false)], vec![]);
    let uses = claim_uses(pod.pod.as_ref().unwrap());
    assert_eq!(uses["data"].direct, Some(BTreeSet::new()));
    assert_eq!(uses["data"].ephemeral, None);

    let branches = resolve(&Snapshot {
        source: pod,
        inputs: vec![input(
            Relation::Claims,
            vec![claim_facts("payments", "data", "pvc1", "Pending", None)],
        )],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(names(&branches[0]), vec![("data", "pvc1")]);
}

#[test]
fn a_direct_and_an_ephemeral_reference_are_judged_apart() {
    let volumes = [("direct", "shared", false), ("scratch", "shared", true)];
    let mounts = vec![
        mount("app", ContainerKind::Regular, "direct", "/data"),
        mount("app", ContainerKind::Regular, "scratch", "/scratch"),
    ];
    let controlled = resolve(&Snapshot {
        source: pod_with_claims(&volumes, mounts.clone()),
        inputs: vec![input(
            Relation::Claims,
            vec![claim_facts(
                "payments",
                "shared",
                "pvc1",
                "Bound",
                Some("p1"),
            )],
        )],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(
        controlled[0].links[0].evidence,
        Evidence::Claim(ClaimLink {
            state: "Bound".into(),
            paths: BTreeSet::from(["/data".into(), "/scratch".into()]),
        })
    );

    let uncontrolled = resolve(&Snapshot {
        source: pod_with_claims(&volumes, mounts),
        inputs: vec![input(
            Relation::Claims,
            vec![claim_facts("payments", "shared", "pvc1", "Bound", None)],
        )],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(
        uncontrolled[0].links[0].evidence,
        Evidence::Claim(ClaimLink {
            state: "Bound".into(),
            paths: BTreeSet::from(["/data".into()]),
        })
    );

    let ephemeral_only = resolve(&Snapshot {
        source: pod_with_claims(
            &[("scratch", "shared", true)],
            vec![mount("app", ContainerKind::Regular, "scratch", "/scratch")],
        ),
        inputs: vec![input(
            Relation::Claims,
            vec![claim_facts("payments", "shared", "pvc1", "Bound", None)],
        )],
        events: Default::default(),
        pod_health: None,
    });
    assert!(ephemeral_only[0].links.is_empty());
}

#[test]
fn only_the_controller_in_the_same_namespace_controls() {
    let pod = obj(pods(), "payments", "checkout-1-abcde", "p1");
    let claim = |namespace: &str, controller: Option<&str>| {
        claim_facts(namespace, "shared", "pvc1", "Bound", controller)
    };
    assert!(controls(&pod, &claim("payments", Some("p1"))));
    assert!(!controls(&pod, &claim("payments", Some("other"))));
    assert!(!controls(&pod, &claim("payments", None)));
    assert!(!controls(&pod, &claim("other", Some("p1"))));

    let empty_pod = obj(pods(), "payments", "checkout-1-abcde", "");
    assert!(!controls(&empty_pod, &claim("payments", Some(""))));
}

#[test]
fn claims_link_only_from_a_pod_to_a_claim() {
    let candidate = claim_facts("payments", "shared", "pvc1", "Bound", None);
    let pod = pod_with_claims(&[("data", "shared", false)], vec![]);

    let wrong_target = Facts {
        claim: candidate.claim.clone(),
        ..configmap("shared", "c1")
    };
    let wrong_group = Facts {
        object: obj(
            kind(
                "example.com",
                "PersistentVolumeClaim",
                "persistentvolumeclaims",
            ),
            "payments",
            "shared",
            "pvc2",
        ),
        ..candidate.clone()
    };
    let branches = resolve(&Snapshot {
        source: pod.clone(),
        inputs: vec![input(
            Relation::Claims,
            vec![wrong_target, wrong_group, candidate.clone()],
        )],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(names(&branches[0]), vec![("shared", "pvc1")]);

    let service = facts(obj(services(), "payments", "checkout", "s1"));
    let branches = resolve(&Snapshot {
        source: service,
        inputs: vec![input(Relation::Claims, vec![candidate])],
        events: Default::default(),
        pod_health: None,
    });
    assert!(branches[0].links.is_empty());
    assert!(is_claim(&claims()));
}

#[test]
fn claim_evidence_says_state_and_use() {
    let text = |state: &str, paths: &[&str]| {
        ClaimLink {
            state: state.into(),
            paths: paths.iter().map(|p| p.to_string()).collect(),
        }
        .text()
    };
    assert_eq!(
        text("Bound", &["/data", "/dev/xvda"]),
        "Bound, used at /data, /dev/xvda"
    );
    assert_eq!(
        text("Pending", &[]),
        "Pending, not mounted by any container"
    );
    assert_eq!(text("", &["/data"]), "state unknown, used at /data");
}

#[test]
fn a_projected_volume_links_every_configmap_it_carries() {
    // `pod_with` takes comma-separated names for one volume.
    let pod = pod_with(
        &[("token", "kube-root-ca.crt,extra-ca")],
        vec![mount("app", ContainerKind::Regular, "token", "/var/run/x")],
    );
    let branches = resolve(&Snapshot {
        source: pod,
        inputs: vec![input(
            Relation::Mounts,
            vec![
                configmap("kube-root-ca.crt", "c1"),
                configmap("extra-ca", "c2"),
            ],
        )],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(
        names(&branches[0]),
        vec![("extra-ca", "c2"), ("kube-root-ca.crt", "c1")]
    );
}

#[test]
fn mounts_ignore_unused_volumes_and_merge_paths() {
    let pod = pod_with(
        &[("cfg", "checkout-config"), ("unused", "never-mounted")],
        vec![
            mount("app", ContainerKind::Regular, "cfg", "/etc/b"),
            mount("init", ContainerKind::Init, "cfg", "/seed"),
            mount("app", ContainerKind::Regular, "cfg", "/etc/a"),
            mount("app", ContainerKind::Regular, "emptydir", "/tmp"),
        ],
    );
    let branches = resolve(&Snapshot {
        source: pod,
        inputs: vec![input(
            Relation::Mounts,
            vec![
                configmap("checkout-config", "c1"),
                configmap("never-mounted", "c2"),
                configmap("env-only", "c3"),
            ],
        )],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(names(&branches[0]), vec![("checkout-config", "c1")]);
    assert_eq!(
        branches[0].links[0].evidence,
        Evidence::Mounts(vec![
            mount("app", ContainerKind::Regular, "cfg", "/etc/a"),
            mount("app", ContainerKind::Regular, "cfg", "/etc/b"),
            mount("init", ContainerKind::Init, "cfg", "/seed"),
        ])
    );
}

#[test]
fn two_volumes_for_one_configmap_yield_one_link() {
    let pod = pod_with(
        &[("v1", "shared"), ("v2", "shared")],
        vec![
            mount("app", ContainerKind::Regular, "v1", "/one"),
            mount("app", ContainerKind::Regular, "v2", "/two"),
        ],
    );
    let helper = mounted_config_maps(pod.pod.as_ref().unwrap());
    assert_eq!(helper.keys().collect::<Vec<_>>(), vec!["shared"]);
    assert_eq!(helper["shared"].len(), 2);
    let branches = resolve(&Snapshot {
        source: pod,
        inputs: vec![input(Relation::Mounts, vec![configmap("shared", "c1")])],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(branches[0].links.len(), 1);
}

#[test]
fn missing_target_preserves_resolved_sibling() {
    let pod = pod_with(
        &[("a", "present"), ("b", "gone")],
        vec![
            mount("app", ContainerKind::Regular, "a", "/a"),
            mount("app", ContainerKind::Regular, "b", "/b"),
        ],
    );
    let issue = Issue {
        target: Some("gone".into()),
        kind: IssueKind::MissingTarget,
    };
    let branches = resolve(&Snapshot {
        source: pod,
        inputs: vec![Input {
            relation: Relation::Mounts,
            candidates: vec![configmap("present", "c1")],
            issues: vec![issue.clone()],
        }],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(names(&branches[0]), vec![("present", "c1")]);
    assert_eq!(branches[0].issues, vec![issue]);
}

fn service(name: &str, uid: &str, selector: Option<&[(&str, &str)]>) -> Facts {
    Facts {
        service_selector: selector.map(map),
        ..facts(obj(services(), "payments", name, uid))
    }
}

#[test]
fn selector_requires_every_label() {
    let pod = pod_with(&[], vec![]);
    let branches = resolve(&Snapshot {
        source: pod,
        inputs: vec![input(
            Relation::SelectedBy,
            vec![
                service("all", "s1", Some(&[("app", "checkout"), ("tier", "")])),
                service("subset", "s2", Some(&[("app", "checkout")])),
                service(
                    "partial",
                    "s3",
                    Some(&[("app", "checkout"), ("tier", "web")]),
                ),
                service("absent-key", "s4", Some(&[("zone", "")])),
                service("unrelated", "s5", Some(&[("app", "billing")])),
                service("no-selector", "s6", None),
                service("empty-selector", "s7", Some(&[])),
            ],
        )],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(names(&branches[0]), vec![("all", "s1"), ("subset", "s2")]);
    assert_eq!(
        branches[0].links[1].evidence,
        Evidence::Selector(map(&[("app", "checkout")]))
    );
}

#[test]
fn leaf_and_mismatched_sources_have_no_links() {
    let cm = configmap("cfg", "c1");
    let branches = resolve(&Snapshot {
        source: cm,
        inputs: vec![],
        events: Default::default(),
        pod_health: None,
    });
    assert!(branches.is_empty());

    // A Deployment asked for Mounts must not link anything.
    let branches = resolve(&Snapshot {
        source: deployment(),
        inputs: vec![input(Relation::Mounts, vec![configmap("cfg", "c1")])],
        events: Default::default(),
        pod_health: None,
    });
    assert!(branches[0].links.is_empty());
}

#[test]
fn issues_are_copied_and_empty_complete_is_distinct_from_forbidden() {
    let forbidden = Issue {
        target: None,
        kind: IssueKind::Forbidden,
    };
    let branches = resolve(&Snapshot {
        source: pod_with(&[], vec![]),
        inputs: vec![
            input(Relation::Mounts, vec![]),
            Input {
                relation: Relation::SelectedBy,
                candidates: vec![],
                issues: vec![forbidden.clone()],
            },
        ],
        events: Default::default(),
        pod_health: None,
    });
    assert!(branches[0].issues.is_empty() && branches[0].links.is_empty());
    assert_eq!(branches[1].issues, vec![forbidden]);
}

#[test]
fn input_order_does_not_change_output() {
    let candidates = vec![
        replicaset_of("c", "n3", "d1"),
        replicaset_of("a", "n1", "d1"),
        replicaset_of("b", "n2", "d1"),
    ];
    let mut reversed = candidates.clone();
    reversed.reverse();
    assert_eq!(owns(deployment(), candidates), owns(deployment(), reversed));
}

#[test]
fn source_without_uid_links_nothing_for_any_relation() {
    let mut pod = pod_with(
        &[("cfg", "checkout-config")],
        vec![mount("app", ContainerKind::Regular, "cfg", "/etc")],
    );
    pod.object.uid.clear();
    let branches = resolve(&Snapshot {
        source: pod,
        inputs: vec![
            input(Relation::Mounts, vec![configmap("checkout-config", "c1")]),
            input(
                Relation::SelectedBy,
                vec![service("svc", "s1", Some(&[("app", "checkout")]))],
            ),
        ],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(branches.len(), 2);
    assert!(branches.iter().all(|b| b.links.is_empty()));
}

#[test]
fn nameless_objects_never_link() {
    assert!(
        owns(deployment(), vec![replicaset_of("r1", "", "d1")])[0]
            .links
            .is_empty()
    );
    let mut source = deployment();
    source.object.name.clear();
    assert!(
        owns(source, vec![replicaset_of("r1", "checkout-1", "d1")])[0]
            .links
            .is_empty()
    );
}

#[test]
fn only_deployments_and_replicasets_own_children() {
    use kybernetra::topology::Kind;
    assert_eq!(Kind::Deployment.owned_child(), Some(Kind::ReplicaSet));
    assert_eq!(Kind::ReplicaSet.owned_child(), Some(Kind::Pod));
    for k in [Kind::Pod, Kind::Service, Kind::ConfigMap] {
        assert_eq!(k.owned_child(), None);
    }
}

#[test]
fn a_source_that_owns_nothing_links_no_unknown_kinds() {
    let service = facts(obj(services(), "payments", "checkout", "s1"));
    let unknown = owned(
        obj(
            kind("example.io", "Widget", "widgets"),
            "payments",
            "w",
            "w1",
        ),
        "s1",
        "",
        "Service",
    );
    let branches = owns(service, vec![unknown]);
    assert!(branches[0].links.is_empty());
}

#[test]
fn an_endpoint_links_its_pod_and_carries_its_readiness() {
    let service = facts(obj(services(), "payments", "checkout", "s1"));
    let link = EndpointLink {
        addresses: vec!["10.1.2.11".into()],
        ready: Some(true),
    };
    let pod = Facts {
        endpoint: Some(link.clone()),
        ..facts(obj(pods(), "payments", "checkout-7d9f-abcde", "p1"))
    };
    let branches = resolve(&Snapshot {
        source: service,
        inputs: vec![input(Relation::Endpoints, vec![pod])],
        events: Default::default(),
        pod_health: None,
    });
    assert_eq!(branches[0].relation, Relation::Endpoints);
    assert_eq!(names(&branches[0]), vec![("checkout-7d9f-abcde", "p1")]);
    assert_eq!(branches[0].links[0].evidence, Evidence::Endpoint(link));
}

#[test]
fn endpoint_evidence_says_ready_not_ready_or_unknown() {
    let link = |addresses: &[&str], ready| EndpointLink {
        addresses: addresses.iter().map(|a| a.to_string()).collect(),
        ready,
    };
    assert_eq!(link(&["10.1.2.11"], Some(true)).text(), "10.1.2.11, ready");
    assert_eq!(
        link(&["10.1.2.11"], Some(false)).text(),
        "10.1.2.11, not ready"
    );
    assert_eq!(
        link(&["10.1.2.11"], None).text(),
        "10.1.2.11, readiness unknown"
    );
    assert_eq!(link(&[], Some(true)).text(), "no address, ready");
    assert_eq!(
        link(&["10.1.2.11", "fd00::11"], Some(true)).text(),
        "10.1.2.11, fd00::11, ready"
    );
}

#[test]
fn an_endpoint_branch_links_only_pods() {
    let service = facts(obj(services(), "payments", "checkout", "s1"));
    let link = EndpointLink {
        addresses: vec!["10.1.2.11".into()],
        ready: Some(true),
    };
    let config_map = Facts {
        endpoint: Some(link),
        ..facts(obj(configmaps(), "payments", "checkout-config", "c1"))
    };
    let pod_without_endpoint = facts(obj(pods(), "payments", "checkout-7d9f-abcde", "p1"));
    let branches = resolve(&Snapshot {
        source: service,
        inputs: vec![input(
            Relation::Endpoints,
            vec![config_map, pod_without_endpoint],
        )],
        events: Default::default(),
        pod_health: None,
    });
    assert!(branches[0].links.is_empty());
}
