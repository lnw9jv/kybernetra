//! One level of Kubernetes object links, resolved from facts the backend
//! already fetched. No I/O: both backends build the same [`Snapshot`].
//!
//! Links come from UIDs and exact built-in identities, never from names alone.
//! Unresolved targets stay in [`Issue`]s and never become links.

use std::collections::{BTreeMap, BTreeSet};

use crate::catalog::Resource;
use crate::events::Events;
use crate::pod::{PodState, Quoted};
use crate::session::Failure;

/// An object inside one request. The five kinds topology supports are
/// namespaced; a cluster-scoped one has an empty namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectRef {
    pub resource: Resource,
    pub namespace: String,
    pub name: String,
    pub uid: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Owner {
    pub uid: String,
    /// API group parsed from `apiVersion`; empty for the core group.
    pub group: String,
    pub kind: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContainerKind {
    Regular,
    Init,
    Ephemeral,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Mount {
    pub container: String,
    pub container_kind: ContainerKind,
    pub volume: String,
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PodFacts {
    /// Volume name to the ConfigMaps it carries, sorted: one for a direct
    /// ConfigMap volume, any number for a projected one.
    pub config_maps_by_volume: BTreeMap<String, Vec<String>>,
    /// The names every reference marks `optional`: the Pod runs without them.
    pub optional_config_maps: BTreeSet<String>,
    pub mounts: Vec<Mount>,
    /// `None` when the status could not be read.
    pub state: Option<PodState>,
    /// Sorted by key. A value may hold a secret.
    pub annotations: Vec<(String, Quoted)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub object: ObjectRef,
    pub labels: BTreeMap<String, String>,
    pub owners: Vec<Owner>,
    pub pod: Option<PodFacts>,
    pub service_selector: Option<BTreeMap<String, String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Owns,
    Mounts,
    SelectedBy,
    OwnedBy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssueKind {
    MissingName,
    InvalidName,
    MissingUid,
    Forbidden,
    MissingTarget,
    /// Absent, but the Pod does not need it.
    MissingOptional,
    UnavailableKind,
    Transient,
    /// An owner that cannot be opened from here, named but not linked.
    NotLinked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub target: Option<String>,
    pub kind: IssueKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    pub relation: Relation,
    pub candidates: Vec<Facts>,
    pub issues: Vec<Issue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub source: Facts,
    pub inputs: Vec<Input>,
    /// What the cluster reported about `source` itself.
    pub events: Events,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evidence {
    Owner(Owner),
    Mounts(Vec<Mount>),
    Selector(BTreeMap<String, String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub target: ObjectRef,
    pub evidence: Evidence,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub relation: Relation,
    pub links: Vec<Link>,
    pub issues: Vec<Issue>,
}

/// The five built-in kinds topology understands. Identity is exact: group,
/// version `v1`, plural and kind, and namespaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Deployment,
    ReplicaSet,
    Pod,
    Service,
    ConfigMap,
}

impl Kind {
    /// `(group, plural, kind)`.
    pub fn identity(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Kind::Deployment => ("apps", "deployments", "Deployment"),
            Kind::ReplicaSet => ("apps", "replicasets", "ReplicaSet"),
            Kind::Pod => ("", "pods", "Pod"),
            Kind::Service => ("", "services", "Service"),
            Kind::ConfigMap => ("", "configmaps", "ConfigMap"),
        }
    }

    /// The kind this one owns through owner references.
    pub fn owned_child(self) -> Option<Kind> {
        match self {
            Kind::Deployment => Some(Kind::ReplicaSet),
            Kind::ReplicaSet => Some(Kind::Pod),
            _ => None,
        }
    }

    pub fn of(r: &Resource) -> Option<Kind> {
        [
            Kind::Deployment,
            Kind::ReplicaSet,
            Kind::Pod,
            Kind::Service,
            Kind::ConfigMap,
        ]
        .into_iter()
        .find(|k| k.matches(r))
    }

    fn matches(self, r: &Resource) -> bool {
        let (group, plural, kind) = self.identity();
        r.namespaced
            && r.group == group
            && r.version == "v1"
            && r.plural == plural
            && r.kind == kind
    }

    /// This kind as the discovery catalog advertises it, if it does.
    pub fn find(self, catalog: &[Resource]) -> Option<&Resource> {
        catalog.iter().find(|r| self.matches(r))
    }
}

/// Why a topology request produced no snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TopologyError {
    MissingName,
    MissingUid,
    /// The source no longer exists.
    Missing,
    /// A different object (new UID) now has the source's name.
    Replaced,
    /// The source is not one of the five supported kinds.
    Unsupported,
    Failure(Failure),
}

impl From<Failure> for TopologyError {
    fn from(failure: Failure) -> Self {
        TopologyError::Failure(failure)
    }
}

fn is_pod(r: &Resource) -> bool {
    Kind::of(r) == Some(Kind::Pod)
}
fn is_service(r: &Resource) -> bool {
    Kind::of(r) == Some(Kind::Service)
}
fn is_config_map(r: &Resource) -> bool {
    Kind::of(r) == Some(Kind::ConfigMap)
}

/// ConfigMap name to the sorted mounts that reach it. Volumes nothing mounts
/// are left out, so the fetch plan issues no GET for them.
pub fn mounted_config_maps(pod: &PodFacts) -> BTreeMap<String, Vec<Mount>> {
    let mut out: BTreeMap<String, Vec<Mount>> = BTreeMap::new();
    for m in &pod.mounts {
        for name in pod
            .config_maps_by_volume
            .get(&m.volume)
            .into_iter()
            .flatten()
        {
            out.entry(name.clone()).or_default().push(m.clone());
        }
    }
    out.values_mut().for_each(|mounts| {
        mounts.sort();
    });
    out
}

/// One branch per input, in input order, with links sorted by name then UID.
pub fn resolve(snapshot: &Snapshot) -> Vec<Branch> {
    let source = &snapshot.source;
    snapshot
        .inputs
        .iter()
        .map(|input| {
            let mounts = source
                .pod
                .as_ref()
                .filter(|_| input.relation == Relation::Mounts)
                .map(mounted_config_maps);
            let mut links: Vec<Link> = input
                .candidates
                .iter()
                .filter(|c| {
                    !source.object.name.is_empty()
                        && !c.object.name.is_empty()
                        && !source.object.uid.is_empty()
                        && !c.object.uid.is_empty()
                        && c.object.namespace == source.object.namespace
                })
                .filter_map(|c| link(source, input.relation, c, mounts.as_ref()))
                .collect();
            links.sort_by(|a, b| {
                (&a.target.name, &a.target.uid).cmp(&(&b.target.name, &b.target.uid))
            });
            Branch {
                relation: input.relation,
                links,
                issues: input.issues.clone(),
            }
        })
        .collect()
}

fn link(
    source: &Facts,
    relation: Relation,
    c: &Facts,
    mounts: Option<&BTreeMap<String, Vec<Mount>>>,
) -> Option<Link> {
    let s = &source.object;
    let evidence = match relation {
        Relation::Owns => {
            let child = Kind::of(&s.resource)?.owned_child()?;
            if Kind::of(&c.object.resource) != Some(child) {
                return None;
            }
            let owner = c.owners.iter().find(|o| {
                o.uid == s.uid && o.group == s.resource.group && o.kind == s.resource.kind
            })?;
            Evidence::Owner(owner.clone())
        }
        Relation::Mounts => {
            if !is_pod(&s.resource) || !is_config_map(&c.object.resource) {
                return None;
            }
            Evidence::Mounts(mounts?.get(&c.object.name)?.clone())
        }
        Relation::SelectedBy => {
            if !is_pod(&s.resource) || !is_service(&c.object.resource) {
                return None;
            }
            let selector = c.service_selector.as_ref().filter(|sel| !sel.is_empty())?;
            if !selector
                .iter()
                .all(|(k, v)| source.labels.get(k) == Some(v))
            {
                return None;
            }
            Evidence::Selector(selector.clone())
        }
        Relation::OwnedBy => {
            let owner = source.owners.iter().find(|o| {
                o.uid == c.object.uid
                    && o.group == c.object.resource.group
                    && o.kind == c.object.resource.kind
                    && o.name == c.object.name
            })?;
            Evidence::Owner(owner.clone())
        }
    };
    Some(Link {
        target: c.object.clone(),
        evidence,
    })
}
