//! How the sidebar groups the kinds of a cluster.

use std::collections::BTreeMap;

use crate::catalog::{Resource, kind_name};

/// In the order the sidebar shows them.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Group {
    Workloads,
    Network,
    Config,
    Storage,
    Access,
    Cluster,
    /// Everything Kubernetes does not come with, by API group.
    Api(String),
}

impl Group {
    /// Whole names only: `gateway.networking.k8s.io` is an extension, however
    /// much it looks like a part of Kubernetes.
    pub fn of(resource: &Resource) -> Group {
        match (resource.group.as_str(), resource.kind.as_str()) {
            ("", "Pod" | "ReplicationController") | ("apps" | "batch" | "autoscaling", _) => {
                Group::Workloads
            }
            ("", "Service" | "Endpoints") | ("networking.k8s.io" | "discovery.k8s.io", _) => {
                Group::Network
            }
            ("", "ConfigMap" | "Secret" | "ResourceQuota" | "LimitRange") | ("policy", _) => {
                Group::Config
            }
            ("", "PersistentVolume" | "PersistentVolumeClaim") | ("storage.k8s.io", _) => {
                Group::Storage
            }
            ("", "ServiceAccount")
            | (
                "rbac.authorization.k8s.io"
                | "authentication.k8s.io"
                | "authorization.k8s.io"
                | "certificates.k8s.io",
                _,
            ) => Group::Access,
            (
                ""
                | "admissionregistration.k8s.io"
                | "apiextensions.k8s.io"
                | "apiregistration.k8s.io"
                | "coordination.k8s.io"
                | "events.k8s.io"
                | "flowcontrol.apiserver.k8s.io"
                | "internal.apiserver.k8s.io"
                | "node.k8s.io"
                | "resource.k8s.io"
                | "scheduling.k8s.io"
                | "storagemigration.k8s.io",
                _,
            ) => Group::Cluster,
            (group, _) => Group::Api(group.into()),
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Group::Workloads => "Workloads",
            Group::Network => "Network",
            Group::Config => "Config",
            Group::Storage => "Storage",
            Group::Access => "Access",
            Group::Cluster => "Cluster",
            Group::Api(group) => group,
        }
    }

    /// A cluster may have dozens of extensions, so those start closed.
    pub fn starts_open(&self) -> bool {
        !matches!(self, Group::Api(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub group: Group,
    /// The position among the items, and what to call the kind.
    pub kinds: Vec<(usize, String)>,
}

/// `items` by group, none of them empty.
pub fn sections(items: &[Resource]) -> Vec<Section> {
    let mut groups: BTreeMap<Group, Vec<(usize, String)>> = BTreeMap::new();
    for (ix, item) in items.iter().enumerate() {
        let kinds = groups.entry(Group::of(item)).or_default();
        kinds.push((ix, kind_name(item)));
    }
    let sections = groups.into_iter().map(|(group, mut kinds)| {
        // The path from a Deployment to its Pods comes first.
        let first = |ix: usize| match (items[ix].group.as_str(), items[ix].kind.as_str()) {
            ("apps", "Deployment") => 0,
            ("apps", "ReplicaSet") => 1,
            ("", "Pod") => 2,
            _ => 3,
        };
        kinds.sort_by(|(a, one), (b, other)| {
            (first(*a), one, &items[*a].group).cmp(&(first(*b), other, &items[*b].group))
        });
        // Equal names are next to each other now.
        let same: Vec<bool> = (0..kinds.len())
            .map(|at| {
                let is = |other: Option<usize>| {
                    other
                        .and_then(|other| kinds.get(other))
                        .is_some_and(|(_, name)| *name == kinds[at].1)
                };
                is(at.checked_sub(1)) || is(at.checked_add(1))
            })
            .collect();
        for ((ix, name), same) in kinds.iter_mut().zip(same) {
            if same {
                let group = &items[*ix].group;
                *name += &format!(" ({})", if group.is_empty() { "core" } else { group });
            }
        }
        Section { group, kinds }
    });
    sections.collect()
}
