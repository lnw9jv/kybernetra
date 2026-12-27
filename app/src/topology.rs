//! What the detail panel says, as plain data. `shell` draws it; keeping the
//! words here lets tests read them without a window.

use std::collections::BTreeSet;

use kybernetra::health::Level;
use kybernetra::session::{DetailState, Row, Session};
use kybernetra::topology::{
    Branch, Evidence, Issue, IssueKind, Kind, ObjectRef, Relation, TopologyError,
};

use crate::shell::failure_message;

/// Shown with every loaded snapshot: nothing here updates by itself.
pub const SNAPSHOT_NOTE: &str = "Relationships were read when opened. Refresh to read them again.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Heading(String),
    Note(Level, String),
    Link {
        // Boxed: an object identity is far larger than the other variants.
        target: Box<ObjectRef>,
        label: String,
        evidence: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panel {
    pub kind: String,
    pub name: String,
    /// Namespace, where it has one, and UID. The context is in the sidebar.
    pub identity: Vec<(&'static str, String)>,
    /// From the table, so it moves on while the relationships do not. `None`
    /// when the object is not listed there.
    pub row: Option<Row>,
    /// `Deployment checkout › ReplicaSet checkout-7d9f`, ending at this object.
    pub trail: String,
    pub body: Vec<Item>,
}

/// `None` while no object is open.
pub fn panel(session: &Session) -> Option<Panel> {
    let detail = session.detail()?;
    let source = detail.source();
    let name_of = |o: &ObjectRef| format!("{} {}", o.resource.kind, o.name);
    let trail: Vec<String> = session
        .history()
        .iter()
        .chain([source])
        .map(name_of)
        .collect();
    Some(Panel {
        kind: source.resource.kind.clone(),
        name: source.name.clone(),
        identity: [("Namespace", &source.namespace), ("UID", &source.uid)]
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(label, value)| (label, value.clone()))
            .collect(),
        row: session.row_of(source).cloned(),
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

fn error_level(error: &TopologyError) -> Level {
    match error {
        TopologyError::Unsupported => Level::Neutral,
        TopologyError::Missing | TopologyError::Replaced => Level::Warning,
        TopologyError::MissingName | TopologyError::MissingUid | TopologyError::Failure(_) => {
            Level::Bad
        }
    }
}

fn issue_level(kind: IssueKind) -> Level {
    match kind {
        IssueKind::Forbidden => Level::Bad,
        IssueKind::MissingOptional | IssueKind::UnavailableKind => Level::Neutral,
        IssueKind::MissingTarget
        | IssueKind::InvalidName
        | IssueKind::MissingName
        | IssueKind::MissingUid
        | IssueKind::Transient => Level::Warning,
    }
}

pub fn body(state: &DetailState) -> Vec<Item> {
    let note = |level, text: String| vec![Item::Note(level, text)];
    match state {
        DetailState::Loading(_) => note(Level::Neutral, "Loading\u{2026}".into()),
        DetailState::Gone(_) => note(Level::Warning, error_text(&TopologyError::Missing)),
        DetailState::Replaced(_) => note(Level::Warning, error_text(&TopologyError::Replaced)),
        DetailState::Failed(_, error) => note(error_level(error), error_text(error)),
        DetailState::Ready { snapshot, branches } => {
            if branches.is_empty() {
                return note(Level::Neutral, NO_RELATIONSHIPS.into());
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
    items.extend(
        branch
            .issues
            .iter()
            .map(|i| Item::Note(issue_level(i.kind), issue(i))),
    );
    items.extend(branch.links.iter().map(|link| Item::Link {
        target: Box::new(link.target.clone()),
        label: format!("{} {}", link.target.resource.kind, link.target.name),
        evidence: evidence(&link.evidence),
    }));
    // An access problem or a failed read is not "nothing found".
    if branch.links.is_empty() && branch.issues.is_empty() {
        items.push(Item::Note(Level::Neutral, "No matches".into()));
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
