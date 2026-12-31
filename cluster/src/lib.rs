//! Cluster access behind two small traits, so the UI never depends on how a
//! cluster is reached. `mock` is scripted and offline; `kube` reaches a real
//! cluster through kube-rs.

use std::collections::BTreeSet;
use std::sync::Arc;

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use futures::{StreamExt as _, channel::mpsc};
use kybernetra::catalog::Resource;
use kybernetra::exec::{ExecEvent, ExecInput, ExecRequest};
use kybernetra::logs::{Container, LogEnd, LogEvent, LogRequest, clean};
use kybernetra::manifest::{ApplyError, DraftError, Manifest, Review};
use kybernetra::session::{Failure, Received, Skipped, WatchUpdate};
use kybernetra::topology::{
    Facts, Input, Issue, IssueKind, ObjectRef, PodFacts, Relation, Snapshot, TopologyError,
    mounted_config_maps,
};

pub mod kube;
mod manifest;
mod merged;
pub mod mock;
mod router;

pub use merged::watch_together;
pub use router::Router;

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

fn mount_targets(pod: &PodFacts) -> (Vec<String>, Vec<Issue>) {
    let mut issues = Vec::new();
    let names = mounted_config_maps(pod)
        .into_keys()
        .filter(|name| {
            // The API server does not validate references, and kube puts the name
            // into the URL unencoded: only GET what a ConfigMap can be called.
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
    /// Nothing is stored.
    fn dry_run(
        &self,
        object: ObjectRef,
        base: Manifest,
        draft: String,
    ) -> BoxFuture<'static, Result<Review, DraftError>>;

    /// Stores `draft`, an edit of `base`, and returns the object as stored. Never
    /// sent twice, unless the server refused it for its version alone. Dropping
    /// the future may come too late to stop it.
    fn apply(
        &self,
        object: ObjectRef,
        base: Manifest,
        draft: String,
    ) -> BoxFuture<'static, Result<Manifest, ApplyError>>;

    /// A shell in one container of a running Pod. Nothing of `input` is sent,
    /// and nothing is printed, before the Pod is known to be `request.pod`.
    /// Dropping the stream closes the connection, but Kubernetes may leave
    /// running what the shell started.
    fn exec(
        &self,
        request: ExecRequest,
        input: mpsc::Receiver<ExecInput>,
    ) -> BoxStream<'static, ExecEvent>;

    /// Open watches, logs and shells plus pending `discover`, `topology`, `containers`,
    /// `manifest`, `dry_run` and `apply` futures.
    fn active_requests(&self) -> usize;
}

pub trait Connector: Send + Sync + 'static {
    fn connect(
        &self,
        entry: &ContextEntry,
    ) -> BoxFuture<'static, Result<Arc<dyn Backend>, Failure>>;
}
