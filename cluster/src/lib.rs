//! Cluster access behind two small traits, so the UI never depends on how a
//! cluster is reached. `mock` is scripted and offline; `kube` reaches a real
//! cluster through kube-rs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use futures::{StreamExt as _, channel::mpsc};
use kybernetra::catalog::Resource;
use kybernetra::cluster::{Access, ClusterId, Identity, Revision};
use kybernetra::exec::{ExecEvent, ExecInput, ExecRequest};
use kybernetra::logs::{Container, LogEnd, LogEvent, LogRequest, clean};
use kybernetra::manifest::{ApplyError, DraftError, Manifest, Reviewed};

use crate::settings::Store;
use kybernetra::session::{Failure, Received, Skipped, WatchUpdate};
use kybernetra::topology::{
    Endpoint, EndpointLink, EndpointTarget, Facts, Input, Issue, IssueKind, Kind, ObjectRef,
    PodFacts, Relation, Snapshot, TopologyError, Unread, claim_uses, controls, mounted_config_maps,
};

pub mod kube;
mod manifest;
mod merged;
pub mod mock;
pub mod policy;
mod router;
pub mod settings;

pub use merged::watch_together;
pub use router::Router;

/// What a connection that cannot read an identity says.
pub const UNKNOWN_TEXT: &str = "this connection does not say which cluster it reaches";

fn validate_source(source: &ObjectRef) -> Result<(), TopologyError> {
    if source.name.is_empty() {
        return Err(TopologyError::MissingName);
    }
    if source.uid.is_empty() {
        return Err(TopologyError::MissingUid);
    }
    Ok(())
}

fn input(relation: Relation, mut candidates: Vec<Facts>, mut issues: Vec<Issue>) -> Input {
    candidates.retain(|candidate| {
        if candidate.object.name.is_empty() {
            issues.push(issue(None, IssueKind::MissingName));
            return false;
        }
        if candidate.object.uid.is_empty() {
            issues.push(issue(
                Some(candidate.object.name.clone()),
                IssueKind::MissingUid,
            ));
            return false;
        }
        true
    });
    Input {
        relation,
        candidates,
        issues,
    }
}

fn issue(target: Option<String>, kind: IssueKind) -> Issue {
    Issue { target, kind }
}

pub(crate) fn unread_of(kind: IssueKind) -> Unread {
    match kind {
        IssueKind::Forbidden => Unread::Forbidden,
        IssueKind::UnavailableKind => Unread::UnavailableKind,
        _ => Unread::Incomplete,
    }
}

/// Names worth a GET, and an issue for each that is empty or invalid.
fn valid_targets(names: impl Iterator<Item = String>) -> (Vec<String>, Vec<Issue>) {
    let mut issues = Vec::new();
    let names = names
        .filter(|name| {
            // The API server does not validate references, and kube puts the name
            // into the URL unencoded: only GET what the kind can be called.
            let kind = match name.as_str() {
                "" => IssueKind::MissingName,
                name if is_subdomain(name) => return true,
                _ => IssueKind::InvalidName,
            };
            issues.push(issue(None, kind));
            false
        })
        .collect();
    (names, issues)
}

fn mount_targets(pod: &PodFacts) -> (Vec<String>, Vec<Issue>) {
    valid_targets(mounted_config_maps(pod).into_keys())
}

fn claim_targets(pod: &PodFacts) -> (Vec<String>, Vec<Issue>) {
    valid_targets(claim_uses(pod).into_keys())
}

/// The claims branch, by way of `input`, so that a claim without a UID is
/// `MissingUid` and nothing more. A claim with an ephemeral reference that `source` does not
/// control adds `NotOwned` with its name. It stays a candidate: `resolve` decides
/// whether a direct reference links it.
fn claims(source: &Facts, found: Vec<Facts>, issues: Vec<Issue>) -> Input {
    let mut branch = input(Relation::Claims, found, issues);
    let uses = source.pod.as_ref().map(claim_uses).unwrap_or_default();
    for candidate in &branch.candidates {
        let ephemeral = uses
            .get(&candidate.object.name)
            .is_some_and(|use_| use_.ephemeral.is_some());
        if ephemeral && !controls(&source.object, candidate) {
            branch.issues.push(issue(
                Some(candidate.object.name.clone()),
                IssueKind::NotOwned,
            ));
        }
    }
    branch
}

/// What to report for a mounted ConfigMap that is not there.
fn missing_config_map(pod: &PodFacts, name: String) -> Issue {
    let kind = if pod.optional_config_maps.contains(&name) {
        IssueKind::MissingOptional
    } else {
        IssueKind::MissingTarget
    };
    issue(Some(name), kind)
}

fn is_subdomain(name: &str) -> bool {
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    name.len() <= 253
        && name.split('.').all(|label| {
            label.starts_with(alnum)
                && label.ends_with(alnum)
                && label.chars().all(|c| alnum(c) || c == '-')
        })
}

/// The EndpointSlice resource, when the catalog has it. Pods are not required.
pub(crate) fn endpoint_slice_resource(catalog: &[Resource]) -> Option<&Resource> {
    catalog
        .iter()
        .find(|r| r.namespaced && r.group == "discovery.k8s.io" && r.kind == "EndpointSlice")
}

fn normalized_endpoint(endpoint: &Endpoint) -> EndpointLink {
    let mut addresses: Vec<String> = endpoint
        .addresses
        .iter()
        .map(|address| clean(address))
        .filter(|address| !address.is_empty())
        .collect();
    addresses.sort();
    addresses.dedup();
    EndpointLink {
        addresses,
        ready: endpoint.ready,
    }
}

fn endpoint_label(target: &EndpointTarget, service_namespace: &str) -> String {
    let kind = clean(&target.kind);
    let namespace = clean(&target.namespace);
    let name = clean(&target.name);
    if name.is_empty() {
        return kind;
    }
    let same_namespace = target.namespace.is_empty() || target.namespace == service_namespace;
    if same_namespace {
        format!("{kind} {name}").trim().to_owned()
    } else {
        format!("{kind} {namespace}/{name}").trim().to_owned()
    }
}

fn endpoint_note(
    target: Option<&EndpointTarget>,
    link: &EndpointLink,
    service_namespace: &str,
) -> Issue {
    let text = match target {
        Some(target) => format!(
            "{}: {}",
            endpoint_label(target, service_namespace),
            link.text()
        ),
        None => link.text(),
    };
    issue(Some(text), IssueKind::NotLinked)
}

/// The endpoints of a Service as one branch. Linkable Pod targets become links;
/// every other endpoint stays a neutral note with its address and readiness.
/// With Pods in the catalog, missing Pod identity also reports MissingName/MissingUid.
pub(crate) fn endpoints(namespace: &str, catalog: &[Resource], endpoints: Vec<Endpoint>) -> Input {
    struct Merged {
        addresses: BTreeSet<String>,
        all_true: bool,
        all_false: bool,
    }

    let pods = Kind::Pod.find(catalog);
    let mut candidates: BTreeMap<(String, String, String), Merged> = BTreeMap::new();
    let mut issues = Vec::new();
    for endpoint in endpoints {
        let link = normalized_endpoint(&endpoint);
        if pods.is_none() {
            issues.push(endpoint_note(endpoint.target.as_ref(), &link, namespace));
            continue;
        }
        let Some(target) = endpoint.target.as_ref() else {
            issues.push(endpoint_note(None, &link, namespace));
            continue;
        };
        let pod_target = !target.malformed && target.kind == "Pod" && target.namespace == namespace;
        if !pod_target {
            issues.push(endpoint_note(Some(target), &link, namespace));
            continue;
        }
        if target.name.is_empty() {
            issues.push(endpoint_note(Some(target), &link, namespace));
            issues.push(issue(None, IssueKind::MissingName));
            continue;
        }
        if !is_subdomain(&target.name) || !matches!(target.api_version.as_str(), "" | "v1") {
            issues.push(endpoint_note(Some(target), &link, namespace));
            continue;
        }
        if target.uid.is_empty() {
            issues.push(endpoint_note(Some(target), &link, namespace));
            issues.push(issue(Some(clean(&target.name)), IssueKind::MissingUid));
            continue;
        }
        let entry = candidates
            .entry((
                target.namespace.clone(),
                target.name.clone(),
                target.uid.clone(),
            ))
            .or_insert_with(|| Merged {
                addresses: BTreeSet::new(),
                all_true: true,
                all_false: true,
            });
        entry.addresses.extend(link.addresses.iter().cloned());
        if link.ready != Some(true) {
            entry.all_true = false;
        }
        if link.ready != Some(false) {
            entry.all_false = false;
        }
    }
    let mut facts = Vec::new();
    if let Some(resource) = pods {
        for ((namespace, name, uid), merged) in candidates {
            let ready = if merged.all_true {
                Some(true)
            } else if merged.all_false {
                Some(false)
            } else {
                None
            };
            facts.push(Facts {
                object: ObjectRef {
                    resource: resource.clone(),
                    namespace,
                    name,
                    uid,
                },
                labels: Default::default(),
                owners: vec![],
                pod: None,
                service_selector: None,
                endpoint: Some(EndpointLink {
                    addresses: merged.addresses.into_iter().collect(),
                    ready,
                }),
                claim: None,
            });
        }
    }
    Input {
        relation: Relation::Endpoints,
        candidates: facts,
        issues,
    }
}

/// What owns `source`, from its own metadata: nothing is read for it.
fn owned_by(source: &Facts, catalog: &[Resource]) -> Option<Input> {
    let mut seen = BTreeSet::new();
    let (mut candidates, mut issues) = (vec![], vec![]);
    // Without a UID nothing says that two are the same; `input` reports each.
    for owner in &source.owners {
        if !owner.uid.is_empty() && !seen.insert(&owner.uid) {
            continue;
        }
        let mut kinds = catalog.iter().filter(|r| r.namespaced);
        let resource = kinds.find(|r| r.group == owner.group && r.kind == owner.kind);
        match resource {
            // As in `mount_targets`: the name goes into a URL.
            Some(resource) if is_subdomain(&owner.name) => candidates.push(Facts {
                object: ObjectRef {
                    resource: resource.clone(),
                    namespace: source.object.namespace.clone(),
                    name: owner.name.clone(),
                    uid: owner.uid.clone(),
                },
                labels: Default::default(),
                owners: vec![],
                pod: None,
                service_selector: None,
                endpoint: None,
                claim: None,
            }),
            _ => {
                let target = clean(&format!("{} {}", owner.kind, owner.name));
                issues.push(issue(Some(target), IssueKind::NotLinked));
            }
        }
    }
    (!source.owners.is_empty()).then(|| input(Relation::OwnedBy, candidates, issues))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    Demo,
    Kubeconfig,
}

/// Which context an entry is. Display labels can collide; this cannot.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContextId {
    pub source: Source,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextEntry {
    pub name: String,
    pub cluster: String,
    pub namespace: String,
    pub source: Source,
    /// The kubeconfig's `current-context`. Labelled only, never preselected.
    pub current: bool,
}

impl ContextEntry {
    pub fn id(&self) -> ContextId {
        ContextId {
            source: self.source,
            name: self.name.clone(),
        }
    }

    /// Display text only. Never use it to look an entry up.
    pub fn label(&self) -> String {
        match self.source {
            Source::Demo => format!("{} (demo)", self.name),
            Source::Kubeconfig => format!("{} (kubeconfig)", self.name),
        }
    }
}

/// What discovery found, and what it had to leave out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Discovery {
    pub resources: Vec<Resource>,
    pub skipped: Skipped,
}

/// What a watch says, and when it came.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timed {
    pub update: WatchUpdate,
    /// When new data of the list arrived, in Unix seconds. `None` when the update
    /// brings none, as a failure does, or a snapshot with only its Pods counted anew.
    pub at: Option<i64>,
}

/// Without a time.
impl From<WatchUpdate> for Timed {
    fn from(update: WatchUpdate) -> Self {
        Self { update, at: None }
    }
}

/// What [`watch_together`] says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    pub update: WatchUpdate,
    /// Only of the namespaces with new data in `update`.
    pub received: Received,
}

pub trait Backend: Send + Sync + 'static {
    /// The context's namespace as read on this connect. `None` keeps the one
    /// the entry was listed with.
    fn namespace(&self) -> Option<String> {
        None
    }

    /// Which cluster this connection reaches, and the endpoint it was reached
    /// through. Read once per connection: the first `Known` answer is kept; an
    /// `Unclear` answer is asked again on the next call.
    fn identity(&self) -> BoxFuture<'static, Identity>;

    /// What this connection may do now. Blocking file I/O: never on the UI thread.
    fn access(&self) -> BoxFuture<'static, Access>;

    /// Whether the cluster is marked as production. Blocking file I/O: never on
    /// the UI thread. `false` until the connection's identity is known: read it
    /// after `access`.
    fn production(&self) -> BoxFuture<'static, bool>;

    /// Writes the production mark to the settings file. Blocking: never on the
    /// UI thread.
    fn set_production(&self, on: bool) -> BoxFuture<'static, Result<(), &'static str>>;

    /// Holds this cluster read-only in this process at once: memory only, no
    /// file I/O, safe on the UI thread. `false` when this connection cannot
    /// say which cluster it reaches.
    fn hold_read_only(&self) -> bool;

    /// Writes read-only to the settings file. Blocking: never on the UI thread.
    fn save_read_only(&self) -> BoxFuture<'static, Result<(), &'static str>>;

    fn turn_read_only_off(
        &self,
        seen: Option<Revision>,
    ) -> BoxFuture<'static, Result<Access, &'static str>>;

    fn confirm_cluster(&self, from: ClusterId) -> BoxFuture<'static, Result<Access, &'static str>>;

    fn confirm_endpoint(&self) -> BoxFuture<'static, Result<Access, &'static str>>;

    /// The cluster's kinds, and the groups that had to be left out.
    fn discover(&self) -> BoxFuture<'static, Result<Discovery, Failure>>;

    /// The first item is the current rows. Dropping the stream closes the watch.
    /// The time of an update is taken before it can wait for whoever reads this.
    fn watch_timed(
        &self,
        resource: &Resource,
        namespace: Option<&str>,
    ) -> BoxStream<'static, Timed>;

    /// [`watch_timed`](Self::watch_timed), without the times.
    fn watch(
        &self,
        resource: &Resource,
        namespace: Option<&str>,
    ) -> BoxStream<'static, WatchUpdate> {
        self.watch_timed(resource, namespace)
            .map(|timed| timed.update)
            .boxed()
    }

    /// One level of links around `source`. `catalog` is the session's current
    /// discovery result: the only source of target kinds. A target kind it
    /// lacks is reported as an issue and never requested.
    fn topology(
        &self,
        source: ObjectRef,
        catalog: Arc<[Resource]>,
    ) -> BoxFuture<'static, Result<Snapshot, TopologyError>>;

    /// The containers of `pod`, after checking that it is still that Pod.
    fn containers(&self, pod: ObjectRef) -> BoxFuture<'static, Result<Vec<Container>, LogEnd>>;

    /// One container's log: lines, then why they stopped. Dropping the stream
    /// closes it. Lines are never of a Pod other than `request.pod`.
    fn logs(&self, request: LogRequest) -> BoxStream<'static, LogEvent>;

    /// `object` as YAML, after checking that it is still that object.
    fn manifest(&self, object: ObjectRef) -> BoxFuture<'static, Result<Manifest, TopologyError>>;

    /// What the server would store if `draft`, an edit of `base`, were sent.
    /// Nothing is stored. Returns the revision the dry run began under.
    fn dry_run(
        &self,
        object: ObjectRef,
        base: Manifest,
        draft: String,
    ) -> BoxFuture<'static, Result<Reviewed, DraftError>>;

    /// Stores `draft`, an edit of `base`, and returns the object as stored. Never
    /// sent twice, unless the server refused it for its version alone. Dropping
    /// the future may come too late to stop it.
    fn apply(
        &self,
        object: ObjectRef,
        base: Manifest,
        draft: String,
        revision: Revision,
    ) -> BoxFuture<'static, Result<Manifest, ApplyError>>;

    /// A shell in one container of a running Pod. Nothing of `input` is sent,
    /// and nothing is printed, before the Pod is known to be `request.pod`.
    /// Dropping the stream closes the connection, but Kubernetes may leave
    /// running what the shell started.
    fn exec(
        &self,
        request: ExecRequest,
        revision: Revision,
        input: mpsc::Receiver<ExecInput>,
    ) -> BoxStream<'static, ExecEvent>;

    /// Open watches, logs and shells plus pending `discover`, `topology`, `containers`,
    /// `manifest`, `dry_run`, `apply` and `identity` futures.
    fn active_requests(&self) -> usize;
}

pub trait Connector: Send + Sync + 'static {
    fn connect(
        &self,
        entry: &ContextEntry,
        store: Store,
    ) -> BoxFuture<'static, Result<Arc<dyn Backend>, Failure>>;
}
