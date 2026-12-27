use kybernetra::catalog::Resource;
use kybernetra::sections::{Group, sections};

fn kind(group: &str, kind: &str, plural: &str) -> Resource {
    Resource {
        group: group.into(),
        version: "v1".into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: plural.into(),
        short_names: vec![],
        namespaced: true,
    }
}

#[test]
fn kinds_go_to_their_group() {
    let rbac = "rbac.authorization.k8s.io";
    for (api, name, group) in [
        ("", "Pod", Group::Workloads),
        ("", "ReplicationController", Group::Workloads),
        ("apps", "StatefulSet", Group::Workloads),
        ("batch", "CronJob", Group::Workloads),
        ("autoscaling", "HorizontalPodAutoscaler", Group::Workloads),
        ("", "Service", Group::Network),
        ("", "Endpoints", Group::Network),
        ("networking.k8s.io", "Ingress", Group::Network),
        ("discovery.k8s.io", "EndpointSlice", Group::Network),
        ("", "ConfigMap", Group::Config),
        ("", "Secret", Group::Config),
        ("", "ResourceQuota", Group::Config),
        ("", "LimitRange", Group::Config),
        ("policy", "PodDisruptionBudget", Group::Config),
        ("", "PersistentVolume", Group::Storage),
        ("", "PersistentVolumeClaim", Group::Storage),
        ("storage.k8s.io", "StorageClass", Group::Storage),
        ("", "ServiceAccount", Group::Access),
        (rbac, "Role", Group::Access),
        (
            "certificates.k8s.io",
            "CertificateSigningRequest",
            Group::Access,
        ),
        ("", "Node", Group::Cluster),
        ("", "Namespace", Group::Cluster),
        ("coordination.k8s.io", "Lease", Group::Cluster),
        ("flowcontrol.apiserver.k8s.io", "FlowSchema", Group::Cluster),
        ("a.example", "Pod", Group::Api("a.example".into())),
        (
            "gateway.networking.k8s.io",
            "Gateway",
            Group::Api("gateway.networking.k8s.io".into()),
        ),
    ] {
        let plural = format!("{}s", name.to_lowercase());
        assert_eq!(Group::of(&kind(api, name, &plural)), group, "{api}/{name}");
    }
    assert!(Group::Cluster.starts_open());
    assert!(!Group::Api("a.example".into()).starts_open());
}

#[test]
fn sections_are_ordered_and_never_empty() {
    let items = [
        kind("b.example", "Widget", "widgets"),
        kind("a.example", "Widget", "widgets"),
        kind("", "Node", "nodes"),
        kind("batch", "CronJob", "cronjobs"),
        kind("", "Pod", "pods"),
        kind("apps", "DaemonSet", "daemonsets"),
        kind("apps", "ReplicaSet", "replicasets"),
        kind("apps", "Deployment", "deployments"),
    ];
    let shown: Vec<(String, Vec<String>)> = sections(&items)
        .into_iter()
        .map(|s| {
            let names = s.kinds.into_iter().map(|(_, name)| name).collect();
            (s.group.title().to_string(), names)
        })
        .collect();
    let expected: [(&str, &[&str]); 4] = [
        (
            "Workloads",
            &[
                "Deployments",
                "ReplicaSets",
                "Pods",
                "CronJobs",
                "DaemonSets",
            ],
        ),
        ("Cluster", &["Nodes"]),
        ("a.example", &["Widgets"]),
        ("b.example", &["Widgets"]),
    ];
    let expected = expected.map(|(title, names)| {
        let names = names.iter().map(|name| name.to_string()).collect();
        (title.to_string(), names)
    });
    assert_eq!(shown, expected);
    // The position leads back to the item.
    assert_eq!(sections(&items)[0].kinds[0].0, 7);
}

#[test]
fn two_kinds_that_read_the_same_name_their_group() {
    let items = [
        kind("events.k8s.io", "Event", "events"),
        kind("", "Event", "events"),
        kind("", "Node", "nodes"),
    ];
    let names: Vec<String> = sections(&items)[0]
        .kinds
        .iter()
        .map(|(_, name)| name.clone())
        .collect();
    assert_eq!(names, ["Events (core)", "Events (events.k8s.io)", "Nodes"]);
}
