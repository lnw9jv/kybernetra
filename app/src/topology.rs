//! What the detail panel says, as plain data. `shell` draws it; keeping the
//! words here lets tests read them without a window.

use std::collections::BTreeSet;

use kybernetra::session::{DetailState, Session};
use kybernetra::topology::{
    Branch, Evidence, Issue, IssueKind, Kind, ObjectRef, Relation, TopologyError,
};

use crate::shell::failure_message;

/// Shown with every loaded snapshot: nothing here updates by itself.
pub const SNAPSHOT_NOTE: &str = "Snapshot taken when opened. Refresh to read again.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Heading(String),
    Note(String),
    Link {
        // Boxed: an object identity is far larger than the other variants.
        target: Box<ObjectRef>,
        label: String,
        evidence: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panel {
    /// Context, namespace, kind, name and UID of the object on screen.
    pub identity: Vec<(&'static str, String)>,
    /// `Deployment checkout › ReplicaSet checkout-7d9f`, ending at this object.
    pub trail: String,
    pub body: Vec<Item>,
}

/// `None` while no object is open.
pub fn panel(session: &Session) -> Option<Panel> {
    let detail = session.detail()?;
    let source = detail.source();
    let context = session.target().map_or("\u{2014}", |t| t.context.as_str());
    let name_of = |o: &ObjectRef| format!("{} {}", o.resource.kind, o.name);
    let trail: Vec<String> = session
        .history()
        .iter()
        .chain([source])
        .map(name_of)
        .collect();
    Some(Panel {
        identity: vec![
            ("Context", context.to_string()),
            ("Namespace", source.namespace.clone()),
            ("Kind", source.resource.kind.clone()),
            ("Name", source.name.clone()),
            ("UID", source.uid.clone()),
        ],
        trail: trail.join(" \u{203a} "),
        body: body(detail),
    })
}

/// The links on screen, in the order the arrows visit them.
pub fn links(detail: &DetailState) -> Vec<ObjectRef> {
    body(detail)
        .into_iter()
        .filter_map(|item| match item {
            Item::Link { target, .. } => Some(*target),
            _ => None,
        })
        .collect()
}

/// Why an object could not be read.
pub(crate) fn error_text(error: &TopologyError) -> String {
    match error {
        TopologyError::Missing => "Missing: this object no longer exists".into(),
        TopologyError::Replaced => "Replaced: a different object now has this name".into(),
        TopologyError::MissingName => "Incomplete: missing object name".into(),
        TopologyError::MissingUid => "Incomplete: missing object UID".into(),
        TopologyError::Unsupported => NO_RELATIONSHIPS.into(),
        TopologyError::Failure(failure) => failure_message(failure),
    }
}

pub fn body(state: &DetailState) -> Vec<Item> {
    let note = |text: String| vec![Item::Note(text)];
    match state {
        DetailState::Loading(_) => note("Loading\u{2026}".into()),
        DetailState::Gone(_) => note(error_text(&TopologyError::Missing)),
        DetailState::Replaced(_) => note(error_text(&TopologyError::Replaced)),
        DetailState::Failed(_, error) => note(error_text(error)),
        DetailState::Ready { snapshot, branches } => {
            if branches.is_empty() {
                return note(NO_RELATIONSHIPS.into());
            }
            let kind = Kind::of(&snapshot.source.object.resource);
            branches.iter().flat_map(|b| branch(kind, b)).collect()
        }
    }
}

const NO_RELATIONSHIPS: &str = "Relationships from this kind are not read yet";

fn heading(relation: Relation, source: Option<Kind>) -> &'static str {
    match (relation, source) {
        (Relation::Owns, Some(Kind::Deployment)) => "Owns ReplicaSets",
        (Relation::Owns, Some(Kind::ReplicaSet)) => "Owns Pods",
        (Relation::Owns, _) => "Owns",
        (Relation::Mounts, _) => "Mounts ConfigMaps",
        (Relation::SelectedBy, _) => "Selected by Services",
    }
}

fn branch(source: Option<Kind>, branch: &Branch) -> Vec<Item> {
    let mut items = vec![Item::Heading(heading(branch.relation, source).into())];
    items.extend(branch.issues.iter().map(|i| Item::Note(issue(i))));
    items.extend(branch.links.iter().map(|link| Item::Link {
        target: Box::new(link.target.clone()),
        label: format!("{} {}", link.target.resource.kind, link.target.name),
        evidence: evidence(&link.evidence),
    }));
    // An access problem or a failed read is not "nothing found".
    if branch.links.is_empty() && branch.issues.is_empty() {
        items.push(Item::Note("No matches".into()));
    }
    items
}

fn issue(issue: &Issue) -> String {
    let target = issue.target.as_deref();
    match (issue.kind, target) {
        (IssueKind::Forbidden, Some(name)) => format!("Access denied: cannot read {name}"),
        (IssueKind::Forbidden, None) => "Access denied: cannot list these objects".into(),
        (IssueKind::MissingTarget, Some(name)) => format!("Missing: {name} was not found"),
        (IssueKind::MissingTarget, None) => "Missing: a referenced object was not found".into(),
        (IssueKind::MissingOptional, Some(name)) => format!("Optional: {name} does not exist"),
        (IssueKind::MissingOptional, None) => "Optional: a referenced object does not exist".into(),
        (IssueKind::UnavailableKind, _) => {
            "Unavailable: this cluster does not serve the kind".into()
        }
        (IssueKind::InvalidName, _) => "Incomplete: invalid ConfigMap name".into(),
        (IssueKind::MissingName, _) => "Incomplete: missing object name".into(),
        (IssueKind::MissingUid, Some(name)) => format!("Incomplete: missing UID for {name}"),
        (IssueKind::MissingUid, None) => "Incomplete: missing object UID".into(),
        (IssueKind::Transient, _) => "Incomplete: some objects could not be read".into(),
    }
}

fn evidence(evidence: &Evidence) -> String {
    match evidence {
        Evidence::Owner(_) => "owner reference".into(),
        Evidence::Mounts(mounts) => {
            let paths: BTreeSet<&str> = mounts.iter().map(|m| m.path.as_str()).collect();
            format!(
                "mounted at {}",
                paths.into_iter().collect::<Vec<_>>().join(", ")
            )
        }
        Evidence::Selector(selector) => {
            let pairs: Vec<String> = selector.iter().map(|(k, v)| format!("{k}={v}")).collect();
            format!("selector {}", pairs.join(", "))
        }
    }
}
