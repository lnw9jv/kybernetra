//! What the detail panel says, as plain data. `shell` draws it; keeping the
//! words here lets tests read them without a window.

use std::collections::{BTreeMap, BTreeSet};

use kybernetra::events::{Events, ObjectEvent};
use kybernetra::health::{Level, PodSummary, age};
use kybernetra::pod::{Condition, ContainerState, Ended, Now, PodState, Quoted, Resources};
use kybernetra::session::{DetailState, ListState, Row, Session};
use kybernetra::topology::{
    Branch, ContainerKind, Evidence, Facts, Issue, IssueKind, Kind, ObjectRef, PodHealth, Relation,
    TopologyError, Unread,
};

use crate::shell::failure_message;

/// Shown with every loaded snapshot: nothing here updates by itself.
pub const SNAPSHOT_NOTE: &str = "This list was read when opened. Refresh to read it again.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Heading(String),
    Note(Level, String),
    Link {
        relation: Relation,
        // Boxed: an object identity is far larger than the other variants.
        target: Box<ObjectRef>,
        label: String,
        evidence: String,
    },
    /// Boxed as the target of a link is. Its Debug leaves the message out.
    Event(Box<ObjectEvent>),
    State(Level, Box<StateItem>),
}

/// A part of the state of a Pod.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(clippy::large_enum_variant, reason = "`Item` boxes it")]
pub enum StateItem {
    /// What the cluster says about the Pod itself, for example that it was evicted.
    Pod {
        reason: String,
        message: Quoted,
    },
    Condition(Condition),
    Container(ContainerState),
    Annotation {
        key: String,
        value: Quoted,
    },
}

/// What stands under a title. No Debug: a message may quote a container.
pub enum Line {
    Facts(String),
    Message(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panel {
    pub kind: String,
    pub name: String,
    /// Namespace, where it has one, and UID. The context is in the sidebar. Before
    /// them, from the snapshot, a Pod's QoS class, and its Node and IP without a row.
    pub identity: Vec<(&'static str, String)>,
    /// From the table, so it moves on while the relationships do not. `None`
    /// when the object is not listed there. The Node and IP of a Pod are the
    /// snapshot's where the row is stale or has none.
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
    let mut row = session.row_of(source).cloned();
    // While the list is read again, its state and rows are still the old ones.
    let live = !session.is_refreshing()
        && match session.list() {
            ListState::Ready(_) => true,
            ListState::Partial { troubles, .. } => {
                troubles.iter().all(|t| t.namespace != source.namespace)
            }
            _ => false,
        };
    let state = match detail {
        DetailState::Ready { snapshot, .. } => snapshot
            .source
            .pod
            .as_ref()
            .and_then(|pod| pod.state.as_ref()),
        _ => None,
    };
    let mut identity = vec![];
    if let Some(state) = state {
        for (label, value) in [
            ("Node", &state.node),
            ("IP", &state.ip),
            ("QoS", &state.qos),
        ] {
            let cell = row.as_mut().and_then(|row| {
                let ix = row.extra.columns.iter().position(|c| c.title == label)?;
                row.extra.cells.get_mut(ix)
            });
            match cell {
                // What the table says is newer, unless it is stale or does not know.
                Some(cell) if live && !cell.is_empty() => {}
                Some(cell) if !value.is_empty() => cell.clone_from(value),
                Some(_) => {}
                None => identity.push((label, value.clone())),
            }
        }
    }
    identity.extend([
        ("Namespace", source.namespace.clone()),
        ("UID", source.uid.clone()),
    ]);
    identity.retain(|(_, value)| !value.is_empty());
    Some(Panel {
        kind: source.resource.kind.clone(),
        name: source.name.clone(),
        identity,
        row,
        trail: trail.join(" \u{203a} "),
        body: body(detail),
    })
}

/// The links on screen, in the order the arrows visit them.
pub fn links(detail: &DetailState) -> Vec<(Relation, ObjectRef)> {
    let DetailState::Ready { branches, .. } = detail else {
        return Vec::new();
    };
    let links = branches.iter().flat_map(|branch| {
        branch
            .links
            .iter()
            .map(|link| (branch.relation, link.target.clone()))
    });
    links.collect()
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
        IssueKind::MissingOptional | IssueKind::UnavailableKind | IssueKind::NotLinked => {
            Level::Neutral
        }
        IssueKind::MissingTarget
        | IssueKind::InvalidName
        | IssueKind::MissingName
        | IssueKind::MissingUid
        | IssueKind::Transient
        | IssueKind::NotOwned => Level::Warning,
    }
}

pub fn body(state: &DetailState) -> Vec<Item> {
    let mut items = before_events(state);
    if let DetailState::Ready { snapshot, .. } = state {
        items.extend(events(&snapshot.events));
        items.extend(metadata(&snapshot.source));
    }
    items
}

fn before_events(state: &DetailState) -> Vec<Item> {
    let note = |level, text: String| vec![Item::Note(level, text)];
    match state {
        DetailState::Loading(_) => note(Level::Neutral, "Loading\u{2026}".into()),
        DetailState::Gone(_) => note(Level::Warning, error_text(&TopologyError::Missing)),
        DetailState::Replaced(_) => note(Level::Warning, error_text(&TopologyError::Replaced)),
        DetailState::Failed(_, error) => note(error_level(error), error_text(error)),
        DetailState::Ready { snapshot, branches } => {
            let kind = Kind::of(&snapshot.source.object.resource);
            let own = |b: &Branch| b.relation != Relation::OwnedBy;
            let unread = (!branches.iter().any(own))
                .then(|| Item::Note(Level::Neutral, NO_RELATIONSHIPS.into()));
            let pod = snapshot.source.pod.iter();
            let mut items = health_items(snapshot.pod_health.as_ref());
            items.extend(
                pod.flat_map(|pod| pod_state(pod.state.as_ref()))
                    .chain(unread)
                    .chain(branches.iter().flat_map(|b| branch(kind, b))),
            );
            items
        }
    }
}

fn health_items(health: Option<&PodHealth>) -> Vec<Item> {
    let Some(health) = health else {
        return vec![];
    };
    let mut items = vec![Item::Heading("Pod health".into())];
    match health {
        PodHealth::Known(summary) => {
            items.push(Item::Note(summary.level, summary_text(summary)));
            for (word, count) in &summary.reasons {
                items.push(Item::Note(Level::Neutral, format!("{count} {word}")));
            }
            if !summary.left_out.is_empty() {
                let groups: Vec<String> = summary
                    .left_out
                    .iter()
                    .map(|(word, count)| format!("{count} {word}"))
                    .collect();
                items.push(Item::Note(
                    Level::Neutral,
                    format!("Not counted: {}", groups.join(", ")),
                ));
            }
            if let Some(rollout) = &summary.rollout {
                items.push(Item::Note(Level::Neutral, format!("Deployment: {rollout}")));
            }
        }
        PodHealth::Unknown(kind, unread) => {
            let kinds = match kind {
                Kind::Pod => "Pods",
                Kind::ReplicaSet => "ReplicaSets",
                _ => "objects",
            };
            let text = match unread {
                Unread::Forbidden => format!("Unknown: {kinds} may not be read"),
                Unread::Incomplete => format!("Unknown: not all {kinds} could be read"),
                Unread::UnavailableKind => {
                    format!("Unknown: this cluster does not serve {kinds}")
                }
                Unread::Changed => "Unknown: Pods changed while they were read. Press r".into(),
            };
            items.push(Item::Note(Level::Warning, text));
        }
    }
    items
}

fn summary_text(summary: &PodSummary) -> String {
    if summary.desired == 0 && summary.active == 0 {
        "Scaled to 0".into()
    } else if summary.active == 0 {
        format!("No Pods, {} desired", summary.desired)
    } else if summary.active == summary.desired {
        format!("{} of {} Pods ready", summary.ready, summary.active)
    } else {
        format!(
            "{} of {} Pods ready, {} desired",
            summary.ready, summary.active, summary.desired
        )
    }
}

const NO_RELATIONSHIPS: &str = "Relationships from this kind are not read yet";

fn heading(relation: Relation, source: Option<Kind>) -> &'static str {
    match (relation, source) {
        (Relation::Owns, Some(Kind::Deployment)) => "Owns ReplicaSets",
        (Relation::Owns, Some(Kind::ReplicaSet)) => "Owns Pods",
        (Relation::Owns, _) => "Owns",
        (Relation::Mounts, _) => "Mounts ConfigMaps",
        (Relation::Claims, _) => "Uses PersistentVolumeClaims",
        (Relation::SelectedBy, _) => "Selected by Services",
        (Relation::OwnedBy, _) => "Owned by",
        (Relation::Endpoints, _) => "Endpoints",
    }
}

fn branch(source: Option<Kind>, branch: &Branch) -> Vec<Item> {
    let mut items = vec![Item::Heading(heading(branch.relation, source).into())];
    items.extend(
        branch
            .issues
            .iter()
            .map(|i| Item::Note(issue_level(i.kind), issue(branch.relation, i))),
    );
    items.extend(branch.links.iter().map(|link| Item::Link {
        relation: branch.relation,
        target: Box::new(link.target.clone()),
        label: format!("{} {}", link.target.resource.kind, link.target.name),
        evidence: evidence(&link.evidence),
    }));
    // An access problem or a failed read is not "nothing found".
    if branch.links.is_empty() && branch.issues.is_empty() {
        let empty = if branch.relation == Relation::Endpoints {
            "No endpoints"
        } else {
            "No matches"
        };
        items.push(Item::Note(Level::Neutral, empty.into()));
    }
    items
}

fn pod_state(state: Option<&PodState>) -> Vec<Item> {
    let Some(state) = state else {
        let text = "Incomplete: the state of this Pod could not be read";
        return vec![Item::Note(Level::Warning, text.into())];
    };
    let item = |item| Item::State(state_level(&item, &state.phase), Box::new(item));
    let mut items = vec![];
    if !(state.reason.is_empty() && state.message.0.is_empty()) {
        items.push(item(StateItem::Pod {
            reason: state.reason.clone(),
            message: state.message.clone(),
        }));
    }
    items.push(Item::Heading("Conditions".into()));
    if state.conditions.is_empty() {
        let text = "No conditions reported";
        items.push(Item::Note(Level::Neutral, text.into()));
    }
    let conditions = state.conditions.iter().cloned();
    items.extend(conditions.map(|c| item(StateItem::Condition(c))));
    items.push(Item::Heading("Containers".into()));
    if state.resources != Resources::default() {
        let requests = amounts(&state.resources.requests);
        let limits = amounts(&state.resources.limits);
        let text = format!("Whole Pod: requests {requests}; limits {limits}");
        items.push(Item::Note(Level::Neutral, text));
    }
    let containers = state.containers.iter().cloned();
    items.extend(containers.map(|c| item(StateItem::Container(c))));
    items
}

/// `phase` is that of the Pod.
pub fn state_level(item: &StateItem, phase: &str) -> Level {
    match item {
        StateItem::Pod { reason, .. } => {
            if reason == "Evicted" || phase == "Failed" {
                Level::Bad
            } else {
                Level::Neutral
            }
        }
        StateItem::Annotation { .. } => Level::Neutral,
        StateItem::Condition(c) => match (c.kind.as_str(), c.status.as_str()) {
            _ if c.reason == "PodCompleted" => Level::Neutral,
            (
                "PodScheduled"
                | "Initialized"
                | "ContainersReady"
                | "Ready"
                | "PodReadyToStartContainers",
                status,
            ) => {
                if status == "True" {
                    Level::Good
                } else if phase == "Succeeded" {
                    // Its sandbox is stopped, as it should be.
                    Level::Neutral
                } else {
                    Level::Warning
                }
            }
            ("DisruptionTarget", "True") => Level::Warning,
            // Which way is good is known only to whoever set it.
            _ => Level::Neutral,
        },
        StateItem::Container(c) => match &c.now {
            Now::NotStarted | Now::Unknown => Level::Neutral,
            Now::Waiting { reason, .. } => match reason.as_str() {
                "" | "ContainerCreating" | "PodInitializing" => Level::Neutral,
                _ => Level::Bad,
            },
            Now::Running { .. } if !serves(c) => Level::Neutral,
            Now::Running { .. } if c.ready => Level::Good,
            Now::Running { .. } => Level::Warning,
            Now::Ended(ended) => match ended.exit_code {
                Some(0) => Level::Neutral,
                // A sidecar that was stopped once the others were done.
                Some(_) if c.sidecar && phase == "Succeeded" => Level::Neutral,
                Some(_) => Level::Bad,
                None => Level::Warning,
            },
        },
    }
}

/// Whether the Pod is ready only when this container is.
fn serves(container: &ContainerState) -> bool {
    container.kind == ContainerKind::Regular || container.sidecar
}

/// `Ready: False`, `app: CrashLoopBackOff`
pub fn state_title(item: &StateItem) -> String {
    match item {
        StateItem::Pod { reason, .. } if reason.is_empty() => "Pod status".into(),
        StateItem::Pod { reason, .. } => reason.clone(),
        StateItem::Condition(c) => format!("{}: {}", c.kind, c.status),
        StateItem::Annotation { key, .. } => key.clone(),
        StateItem::Container(c) => {
            let state = match &c.now {
                Now::NotStarted => "Not started".into(),
                Now::Unknown => "State unknown".into(),
                Now::Waiting { reason, .. } if reason.is_empty() => "Waiting".into(),
                Now::Waiting { reason, .. } => reason.clone(),
                Now::Running { .. } => "Running".into(),
                Now::Ended(ended) => match (ended.reason.as_str(), ended.signal, ended.exit_code) {
                    ("", Some(signal), _) => format!("Signal {signal}"),
                    ("", None, Some(code)) => format!("Exit code {code}"),
                    ("", None, None) => "Stopped".into(),
                    (reason, ..) => reason.into(),
                },
            };
            format!("{}: {state}", c.name)
        }
    }
}

/// The lines under the title, none of them empty. `now` is in Unix seconds.
pub fn state_lines(item: &StateItem, now: i64) -> Vec<Line> {
    let since = |at: Option<i64>| at.map(|at| format!("since {} ago", age(Some(at), now)));
    let message = |text: &Quoted| Line::Message(text.0.clone());
    let lines = match item {
        StateItem::Pod { message: text, .. } | StateItem::Annotation { value: text, .. } => {
            vec![message(text)]
        }
        StateItem::Condition(c) => {
            let facts = [Some(c.reason.clone()), since(c.since)];
            vec![facts_line(facts), message(&c.message)]
        }
        StateItem::Container(c) => {
            let kind = match c.kind {
                ContainerKind::Init if c.sidecar => "sidecar",
                ContainerKind::Init => "init",
                ContainerKind::Regular => "",
                ContainerKind::Ephemeral => "ephemeral",
            };
            let (unready, started) = match c.now {
                Now::Running { since: at } => (serves(c) && !c.ready, since(at)),
                _ => (false, None),
            };
            let restarts = match c.restarts {
                0 => None,
                1 => Some("1 restart".into()),
                restarts => Some(format!("{restarts} restarts")),
            };
            let unready = unready.then(|| "not ready".into());
            let mut lines = vec![facts_line([Some(kind.into()), unready, started, restarts])];
            match &c.now {
                Now::Waiting { message: text, .. } => lines.push(message(text)),
                // The title has the reason.
                Now::Ended(ended) => {
                    lines.push(Line::Facts(format!("Stopped: {}", stop(ended, now))));
                    lines.push(message(&ended.message));
                }
                Now::NotStarted | Now::Unknown | Now::Running { .. } => {}
            }
            if let Some(last) = &c.last {
                let reason = Some(last.reason.clone()).filter(|reason| !reason.is_empty());
                let facts = reason.into_iter().chain([stop(last, now)]);
                let facts = facts.collect::<Vec<_>>().join(", ");
                lines.push(Line::Facts(format!("Last stopped: {facts}")));
                lines.push(message(&last.message));
            }
            lines
        }
    };
    let is_said = |line: &Line| match line {
        Line::Facts(text) | Line::Message(text) => !text.is_empty(),
    };
    lines.into_iter().filter(is_said).collect()
}

/// What a container was given: its image, and what it may use.
pub fn container_setup(container: &ContainerState) -> Vec<Line> {
    let images = [
        ("Image", &container.image),
        ("Image ID", &container.image_id),
    ];
    let images = images.into_iter().filter(|(_, text)| !text.is_empty());
    let resources = &container.resources;
    images
        .map(|(label, text)| (label, text.clone()))
        .chain([
            ("Requests", amounts(&resources.requests)),
            ("Limits", amounts(&resources.limits)),
        ])
        .map(|(label, text)| Line::Facts(format!("{label}: {text}")))
        .collect()
}

fn amounts(amounts: &BTreeMap<String, String>) -> String {
    if amounts.is_empty() {
        return "none".into();
    }
    let each: Vec<_> = amounts
        .iter()
        .map(|(name, n)| format!("{name} {n}"))
        .collect();
    each.join(", ")
}

fn facts_line<const N: usize>(facts: [Option<String>; N]) -> Line {
    let known = facts.into_iter().flatten().filter(|fact| !fact.is_empty());
    Line::Facts(known.collect::<Vec<_>>().join(", "))
}

/// `exit code 137, signal 9, 2m ago, ran for 1h`
fn stop(ended: &Ended, now: i64) -> String {
    let code = ended.exit_code.map(|code| format!("exit code {code}"));
    let ran = ended.started.zip(ended.finished);
    let facts = [
        Some(code.unwrap_or_else(|| "exit code unknown".into())),
        ended.signal.map(|signal| format!("signal {signal}")),
        ended
            .finished
            .map(|at| format!("{} ago", age(Some(at), now))),
        ran.map(|(from, to)| format!("ran for {}", age(Some(from), to))),
    ];
    facts.into_iter().flatten().collect::<Vec<_>>().join(", ")
}

fn events(events: &Events) -> Vec<Item> {
    let mut items = vec![Item::Heading("Events".into())];
    if let Some(kind) = events.issue {
        let text = match kind {
            IssueKind::Forbidden => "Access denied: cannot list events",
            IssueKind::UnavailableKind => "Unavailable: this cluster does not serve events",
            _ => "Incomplete: some events could not be read",
        };
        items.push(Item::Note(issue_level(kind), text.into()));
    } else if events.newest.is_empty() {
        let text = "No events. Clusters keep them only for a while, by default one hour.";
        items.push(Item::Note(Level::Neutral, text.into()));
    }
    let newest = events.newest.iter().cloned();
    items.extend(newest.map(|event| Item::Event(Box::new(event))));
    let older = match events.older {
        0 => return items,
        1 => "1 older event is not shown".into(),
        older => format!("{older} older events are not shown"),
    };
    items.push(Item::Note(Level::Neutral, older));
    items
}

/// Labels and annotations of a Pod. Last in the panel: they explain least.
fn metadata(source: &Facts) -> Vec<Item> {
    let Some(pod) = &source.pod else {
        return vec![];
    };
    let mut items = vec![];
    if !source.labels.is_empty() {
        items.push(Item::Heading("Labels".into()));
        let labels = source.labels.iter();
        items.extend(labels.map(|(k, v)| Item::Note(Level::Neutral, format!("{k}={v}"))));
    }
    if !pod.annotations.is_empty() {
        items.push(Item::Heading("Annotations".into()));
        items.extend(pod.annotations.iter().cloned().map(|(key, value)| {
            Item::State(
                Level::Neutral,
                Box::new(StateItem::Annotation { key, value }),
            )
        }));
    }
    items
}

pub fn event_level(event: &ObjectEvent) -> Level {
    match event.kind.as_str() {
        "Warning" => Level::Warning,
        _ => Level::Neutral,
    }
}

/// `Warning: BackOff`
pub fn event_title(event: &ObjectEvent) -> String {
    match (event.kind.as_str(), event.reason.as_str()) {
        ("", "") => "Event".into(),
        (kind, "") => kind.into(),
        ("", reason) => reason.into(),
        (kind, reason) => format!("{kind}: {reason}"),
    }
}

/// `5m ago, 12 times over 1h, kubelet, container app`. `now` is in Unix seconds.
pub fn event_facts(event: &ObjectEvent, now: i64) -> String {
    let since = |at: i64| age(Some(at.div_euclid(1_000_000)), now);
    let last = event.last.map(|at| format!("{} ago", since(at)));
    let times = (event.count > 1).then(|| match event.first {
        Some(first) => format!("{} times over {}", event.count, since(first)),
        None => format!("{} times", event.count),
    });
    let source = Some(event.source.clone()).filter(|source| !source.is_empty());
    let container = event.container.as_ref();
    let facts = [
        Some(last.unwrap_or_else(|| "time unknown".into())),
        times,
        source,
        container.map(|name| format!("container {name}")),
    ];
    facts.into_iter().flatten().collect::<Vec<_>>().join(", ")
}

fn issue(relation: Relation, issue: &Issue) -> String {
    let target = issue.target.as_deref();
    if relation == Relation::Endpoints {
        match (issue.kind, target) {
            (IssueKind::NotLinked, Some(text)) => return text.to_owned(),
            (IssueKind::NotLinked, None) => return "An endpoint cannot be opened from here".into(),
            _ => {}
        }
    }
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
        (IssueKind::InvalidName, _) if relation == Relation::Claims => {
            "Incomplete: invalid PersistentVolumeClaim name".into()
        }
        (IssueKind::InvalidName, _) => "Incomplete: invalid ConfigMap name".into(),
        (IssueKind::MissingName, _) => "Incomplete: missing object name".into(),
        (IssueKind::MissingUid, Some(name)) => format!("Incomplete: missing UID for {name}"),
        (IssueKind::MissingUid, None) => "Incomplete: missing object UID".into(),
        (IssueKind::Transient, Some(name)) => format!("Incomplete: {name} could not be read"),
        (IssueKind::Transient, None) => "Incomplete: some objects could not be read".into(),
        (IssueKind::NotLinked, Some(name)) => format!("{name} cannot be opened from here"),
        (IssueKind::NotLinked, None) => "The owner cannot be opened from here".into(),
        (IssueKind::NotOwned, Some(name)) => {
            format!("Conflict: {name} was not created for this Pod")
        }
        (IssueKind::NotOwned, None) => {
            "Conflict: this PersistentVolumeClaim was not created for this Pod".into()
        }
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
        Evidence::Claim(link) => link.text(),
        Evidence::Selector(selector) => {
            let pairs: Vec<String> = selector.iter().map(|(k, v)| format!("{k}={v}")).collect();
            format!("selector {}", pairs.join(", "))
        }
        Evidence::Endpoint(link) => link.text(),
    }
}
