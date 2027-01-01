//! One level of Kubernetes object links, resolved from facts the backend
//! already fetched. No I/O: both backends build the same [`Snapshot`].
//!
//! Links come from UIDs and exact built-in identities, never from names alone.
//! Unresolved targets stay in [`Issue`]s and never become links.

use std::collections::{BTreeMap, BTreeSet};

use crate::catalog::Resource;
use crate::events::Events;
use crate::health::PodSummary;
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
    /// Volume name to the PersistentVolumeClaim it names.
    pub claims_by_volume: BTreeMap<String, ClaimRef>,
    pub mounts: Vec<Mount>,
    /// `None` when the status could not be read.
    pub state: Option<PodState>,
    /// Sorted by key. A value may hold a secret.
    pub annotations: Vec<(String, Quoted)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimRef {
    pub name: String,
    /// Made by the cluster for a generic ephemeral volume of this Pod.
    pub ephemeral: bool,
}

/// How a Pod uses one claim. Each is `None` without such a volume, and otherwise
/// the mount and device paths, which are empty when no container uses it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaimUse {
    pub direct: Option<BTreeSet<String>>,
    pub ephemeral: Option<BTreeSet<String>>,
}

/// What is kept of a claim that was read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaimFacts {
    /// Empty when the server did not say.
    pub state: String,
    /// UID of the owner reference with `controller: true`, if there is one.
    pub controller: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimLink {
    /// Empty when the server did not say.
    pub state: String,
    pub paths: BTreeSet<String>,
}

impl ClaimLink {
    pub fn text(&self) -> String {
        let state = if self.state.is_empty() {
            "state unknown"
        } else {
            &self.state
        };
        if self.paths.is_empty() {
            format!("{state}, not mounted by any container")
        } else {
            format!(
                "{state}, used at {}",
                self.paths.iter().cloned().collect::<Vec<_>>().join(", ")
            )
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub addresses: Vec<String>,
    pub ready: Option<bool>,
    /// Raw `targetRef` values: never cleaned before identity checks.
    pub target: Option<EndpointTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointTarget {
    /// Raw `targetRef.apiVersion`; empty when the field is absent, as the
    /// EndpointSlice controller writes it.
    pub api_version: String,
    pub kind: String,
    pub namespace: String,
    pub name: String,
    pub uid: String,
    /// A field was present with a non-string JSON value. Such a target is
    /// never linked, even when the fallback values would otherwise match.
    pub malformed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointLink {
    pub addresses: Vec<String>,
    pub ready: Option<bool>,
}

impl EndpointLink {
    /// `10.1.2.11, not ready`. `None` is unknown, never ready.
    pub fn text(&self) -> String {
        let addresses = if self.addresses.is_empty() {
            "no address".into()
        } else {
            self.addresses.join(", ")
        };
        let readiness = match self.ready {
            Some(true) => "ready",
            Some(false) => "not ready",
            None => "readiness unknown",
        };
        format!("{addresses}, {readiness}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub object: ObjectRef,
    pub labels: BTreeMap<String, String>,
    pub owners: Vec<Owner>,
    pub pod: Option<PodFacts>,
    pub service_selector: Option<BTreeMap<String, String>>,
    pub endpoint: Option<EndpointLink>,
    pub claim: Option<ClaimFacts>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Owns,
    Mounts,
    Claims,
    SelectedBy,
    OwnedBy,
    Endpoints,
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
    /// An ephemeral volume's claim is not controlled by this Pod.
    NotOwned,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    Forbidden,
    Incomplete,
    UnavailableKind,
    Changed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PodHealth {
    Known(PodSummary),
    /// The kind whose list was the cause.
    Unknown(Kind, Unread),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub source: Facts,
    pub inputs: Vec<Input>,
    /// What the cluster reported about `source` itself.
    pub events: Events,
    /// Of a Deployment or ReplicaSet only.
    pub pod_health: Option<PodHealth>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evidence {
    Owner(Owner),
    Mounts(Vec<Mount>),
    Claim(ClaimLink),
    Selector(BTreeMap<String, String>),
    Endpoint(EndpointLink),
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

/// The core/v1 PersistentVolumeClaim, by exact identity as in `Kind::matches`.
pub fn is_claim(r: &Resource) -> bool {
    r.namespaced
        && r.group.is_empty()
        && r.version == "v1"
        && r.plural == "persistentvolumeclaims"
        && r.kind == "PersistentVolumeClaim"
}

/// Whether `claim` was made for an ephemeral volume of `pod`: same namespace, and
/// `pod` is its controller. An empty UID matches nothing.
pub fn controls(pod: &ObjectRef, claim: &Facts) -> bool {
    !pod.uid.is_empty()
        && claim.object.namespace == pod.namespace
        && claim
            .claim
            .as_ref()
            .and_then(|claim| claim.controller.as_deref())
            == Some(pod.uid.as_str())
}

/// By claim name. Unlike ConfigMaps, claims nothing mounts are included.
pub fn claim_uses(pod: &PodFacts) -> BTreeMap<String, ClaimUse> {
    let mut out: BTreeMap<String, ClaimUse> = BTreeMap::new();
    for (volume, claim) in &pod.claims_by_volume {
        let paths: BTreeSet<String> = pod
            .mounts
            .iter()
            .filter(|mount| &mount.volume == volume)
            .map(|mount| mount.path.clone())
            .collect();
        let use_ = out.entry(claim.name.clone()).or_default();
        let slot = if claim.ephemeral {
            &mut use_.ephemeral
        } else {
            &mut use_.direct
        };
        slot.get_or_insert_with(BTreeSet::new).extend(paths);
    }
    out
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
            let claims = source
                .pod
                .as_ref()
                .filter(|_| input.relation == Relation::Claims)
                .map(claim_uses);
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
                .filter_map(|c| link(source, input.relation, c, mounts.as_ref(), claims.as_ref()))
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
    claims: Option<&BTreeMap<String, ClaimUse>>,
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
        Relation::Claims => {
            if !is_pod(&s.resource) || !is_claim(&c.object.resource) {
                return None;
            }
            let uses = claims?.get(&c.object.name)?;
            let mut paths = BTreeSet::new();
            let mut referenced = false;
            if let Some(direct) = &uses.direct {
                paths.extend(direct.iter().cloned());
                referenced = true;
            }
            if controls(s, c)
                && let Some(ephemeral) = &uses.ephemeral
            {
                paths.extend(ephemeral.iter().cloned());
                referenced = true;
            }
            if !referenced {
                return None;
            }
            Evidence::Claim(ClaimLink {
                state: c.claim.as_ref()?.state.clone(),
                paths,
            })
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
        Relation::Endpoints => {
            if !is_service(&s.resource) || !is_pod(&c.object.resource) {
                return None;
            }
            Evidence::Endpoint(c.endpoint.clone()?)
        }
    };
    Some(Link {
        target: c.object.clone(),
        evidence,
    })
}
