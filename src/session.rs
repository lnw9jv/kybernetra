//! What the user is looking at on one cluster, and which async results may
//! still change it. No I/O: callers run the requests and hand results back.
//!
//! Every request starts with a [`Ticket`]. A result is applied only when its
//! ticket is the latest one for that kind of request, so a slow response from
//! a context or kind the user already left changes nothing.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::catalog::Resource;
use crate::columns::Extra;
use crate::health::Health;
use crate::navigation::{Navigation, Scope};
use crate::topology::{Branch, ObjectRef, Snapshot, TopologyError, resolve};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub namespace: Option<String>,
    pub uid: String,
    /// Unix seconds.
    pub created: Option<i64>,
    /// Only for the kinds of [`crate::health::has_health`].
    pub health: Option<Health>,
    pub extra: Extra,
    /// `None` for none. Shared, for every snapshot copies its rows.
    pub labels: Option<Arc<BTreeMap<String, String>>>,
}

impl Row {
    /// A display key only. A name cannot verify the identity of a topology target.
    pub fn key(&self) -> std::borrow::Cow<'_, str> {
        if self.uid.is_empty() {
            format!(
                "{}/{}",
                self.namespace.as_deref().unwrap_or_default(),
                self.name
            )
            .into()
        } else {
            self.uid.as_str().into()
        }
    }
}

/// When the data of each namespace last arrived, in Unix seconds. A list that is one
/// watch, whatever its scope, is under `""`.
pub type Received = BTreeMap<String, i64>;

/// Proof that a topology result belongs to the latest detail request. It comes
/// from the same counter as [`Ticket`] but is a separate type, so a list ticket
/// can never stand in for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DetailTicket(u64);

/// What the detail panel holds. Link targets are only ever taken from `Ready`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DetailState {
    Loading(ObjectRef),
    Ready {
        // Boxed: it is far larger than the other variants.
        snapshot: Box<Snapshot>,
        branches: Vec<Branch>,
    },
    /// A fresh table snapshot or a read confirmed the object is gone.
    Gone(ObjectRef),
    /// The name now belongs to a different UID.
    Replaced(ObjectRef),
    Failed(ObjectRef, TopologyError),
}

impl DetailState {
    pub fn source(&self) -> &ObjectRef {
        match self {
            DetailState::Loading(source)
            | DetailState::Gone(source)
            | DetailState::Replaced(source)
            | DetailState::Failed(source, _) => source,
            DetailState::Ready { snapshot, .. } => &snapshot.source.object,
        }
    }
}

/// A detail request to run, and the list request to start when the link or
/// Back changed the kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    pub detail: DetailTicket,
    pub list: Option<Ticket>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Back {
    /// The previous object is being read again.
    Opened(Opened),
    /// Nothing earlier: the panel closed. The object it showed, so the table
    /// can focus its row if it is still there.
    Closed(ObjectRef),
}

/// Why a request failed. The text is safe to show: callers build it from
/// fixed strings and details Kybernetra chose, never from server text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Unauthorized(String),
    Forbidden(String),
    Disconnected(String),
    Config(String),
    /// The server no longer serves this kind, for example a deleted CRD.
    Unavailable(String),
}

/// API groups discovery could not read, so a missing kind is not mistaken for
/// an absent one. Counts only: the group names are not needed to explain it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skipped {
    pub forbidden: usize,
    pub unavailable: usize,
}

impl Skipped {
    pub fn is_empty(&self) -> bool {
        self.forbidden == 0 && self.unavailable == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchUpdate {
    Snapshot(Vec<Row>),
    Failed(Failure),
    /// The list was read but watching it is refused: its rows are still the
    /// user's to see, though they will not change. Carries what was refused.
    WatchDenied(String),
    /// Of several namespaces read together, some have trouble. The rows are of
    /// all that could be read.
    Partial {
        rows: Vec<Row>,
        troubles: Vec<Trouble>,
    },
    /// Of several namespaces being read again, some are refused while others have
    /// yet to answer: their rows are to go now.
    Refused(Vec<Trouble>),
}

/// What a list whose watch says no more, and never answered, is told to be.
pub const LIST_ENDED: &str = "the list ended without an answer";

/// What is wrong with one of several namespaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trouble {
    pub namespace: String,
    pub why: Why,
    /// Its list was read, perhaps as empty, and what was read still stands.
    pub known: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// Its last rows stay when it is only disconnected, and are dropped otherwise.
    Failed(Failure),
    /// Its rows will not change; see [`WatchUpdate::WatchDenied`].
    NotWatched,
    /// Its watch says no more; its rows are the last known.
    Ended,
}

impl Trouble {
    /// Whether the watch tries again by itself.
    pub fn is_retried(&self) -> bool {
        matches!(self.why, Why::Failed(Failure::Disconnected(_)))
    }
}

/// Proof that a result belongs to the latest request. Only [`Session`] makes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub context: String,
    pub scope: Scope,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CatalogState {
    #[default]
    Idle,
    Loading,
    Ready(Arc<[Resource]>),
    Failed(Failure),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ListState {
    #[default]
    Idle,
    Loading,
    Ready(Vec<Row>),
    /// The watch dropped; the last rows stay visible.
    Disconnected {
        rows: Vec<Row>,
        reason: String,
    },
    /// Listed once, with live updates refused; see [`WatchUpdate::WatchDenied`].
    WatchDenied {
        rows: Vec<Row>,
        reason: String,
    },
    /// See [`WatchUpdate::Partial`].
    Partial {
        rows: Vec<Row>,
        troubles: Vec<Trouble>,
    },
    /// The watch says no more and nothing was refused: these rows, read before,
    /// are the last known.
    Ended {
        rows: Vec<Row>,
    },
    Failed(Failure),
}

#[derive(Default)]
pub struct Session {
    target: Option<Target>,
    nav: Option<Navigation>,
    catalog: CatalogState,
    skipped: Skipped,
    list: ListState,
    /// Goes up with every change of `list`.
    revision: u64,
    /// The last kind the user picked, offered again after a context switch.
    /// A default chosen by `default_kind` does not replace it.
    remembered: Option<Resource>,
    namespace_return: Option<Resource>,
    /// The user picked the scope, so a reconnect must not replace it.
    namespace_chosen: bool,
    next: u64,
    catalog_ticket: Option<Ticket>,
    list_ticket: Option<Ticket>,
    /// The list is being read again while what is known of it stays.
    refreshing: bool,
    /// The latest request has read its list, so the user may see its rows.
    list_read: bool,
    /// The list of this kind and scope has been read, perhaps as empty.
    list_known: bool,
    /// Of `list`, and gone with its rows.
    received: Received,
    /// The discovery ticket whose catalog is installed. Object actions carry
    /// it, so one from an earlier visit to the same context is rejected.
    origin: Option<Ticket>,
    detail: Option<DetailState>,
    pending_detail: Option<DetailTicket>,
    /// The ticket of the snapshot on screen; link clicks must carry it.
    shown_detail: Option<DetailTicket>,
    /// Identities only, oldest first.
    history: Vec<ObjectRef>,
}

impl Session {
    pub fn target(&self) -> Option<&Target> {
        self.target.as_ref()
    }

    pub fn navigation(&self) -> Option<&Navigation> {
        self.nav.as_ref()
    }

    pub fn catalog(&self) -> &CatalogState {
        &self.catalog
    }

    /// Groups the installed catalog is missing. Empty unless the catalog is ready.
    pub fn skipped(&self) -> Skipped {
        self.skipped
    }

    pub fn list(&self) -> &ListState {
        &self.list
    }

    /// When data of `namespace` last arrived, in Unix seconds; see [`Received`].
    /// `None` when nothing of it is known.
    pub fn received(&self, namespace: &str) -> Option<i64> {
        self.received.get(namespace).copied()
    }

    /// Tells two states of [`Self::list`] apart without comparing their rows.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Capture this when rendering a row, link, or Back action.
    pub fn origin(&self) -> Option<Ticket> {
        self.origin
    }

    pub fn detail(&self) -> Option<&DetailState> {
        self.detail.as_ref()
    }

    pub fn pending_detail(&self) -> Option<DetailTicket> {
        self.pending_detail
    }

    /// The ticket of the snapshot on screen, for link actions.
    pub fn shown_detail(&self) -> Option<DetailTicket> {
        self.shown_detail
    }

    pub fn history(&self) -> &[ObjectRef] {
        &self.history
    }

    /// The identity of a row of the selected kind, `None` for a cluster-scoped
    /// kind, missing name or UID, or before the catalog is ready.
    pub fn object_ref(&self, row: &Row) -> Option<ObjectRef> {
        self.any_object_ref(row)
            .filter(|object| object.resource.namespaced)
    }

    /// [`Self::object_ref`] for any kind. A cluster-scoped object has an empty
    /// namespace.
    pub fn any_object_ref(&self, row: &Row) -> Option<ObjectRef> {
        if row.name.is_empty() || row.uid.is_empty() {
            return None;
        }
        let nav = self.nav.as_ref()?;
        let namespace = if nav.selected.namespaced {
            row.namespace.clone()?
        } else {
            String::new()
        };
        Some(ObjectRef {
            resource: nav.selected.clone(),
            namespace,
            name: row.name.clone(),
            uid: row.uid.clone(),
        })
    }

    /// Starts loading `context`. Earlier catalog and list tickets stop working.
    pub fn choose_context(&mut self, context: &str, namespace: &str) -> Ticket {
        self.namespace_chosen = false;
        self.namespace_return = None;
        self.begin(Target {
            context: context.into(),
            scope: Scope::one(namespace),
        })
    }

    /// Takes the namespace the connection for `ticket` reported, before its
    /// catalog arrives. A stale ticket, or a namespace the user picked, leaves
    /// it as it is.
    pub fn set_namespace(&mut self, ticket: Ticket, namespace: &str) {
        if self.catalog_ticket != Some(ticket) || self.namespace_chosen {
            return;
        }
        if let Some(target) = &mut self.target {
            target.scope = Scope::one(namespace);
        }
    }

    /// Reloads the current target from the catalog on. `None` without a target.
    pub fn retry(&mut self) -> Option<Ticket> {
        let target = self.target.clone()?;
        Some(self.begin(target))
    }

    /// Installs what discovery found and the groups it had to leave out.
    /// Returns the ticket for the first list request, or `None` when the
    /// ticket is stale, which records nothing, or there is nothing to list.
    pub fn apply_discovery(
        &mut self,
        ticket: Ticket,
        result: Result<Arc<[Resource]>, Failure>,
        skipped: Skipped,
    ) -> Option<Ticket> {
        if self.catalog_ticket != Some(ticket) {
            return None;
        }
        self.catalog_ticket = None; // a ticket applies once
        let items = match result {
            Ok(items) => items,
            Err(failure) => {
                self.catalog = CatalogState::Failed(failure);
                return None;
            }
        };
        self.skipped = skipped;
        self.catalog = CatalogState::Ready(items.clone());
        self.origin = Some(ticket);
        let selected = self.default_kind(&items)?;
        let target = self.target.as_ref()?;
        self.nav = Some(Navigation {
            context: target.context.clone(),
            scope: target.scope.clone(),
            selected,
        });
        Some(self.begin_list())
    }

    /// Whether `resource` is the kind already selected.
    pub fn shows_kind(&self, resource: &Resource) -> bool {
        self.nav
            .as_ref()
            .is_some_and(|n| n.selected.same_kind(resource))
    }

    /// Changes the kind in the same context. `None` before the catalog is
    /// ready, or when `resource` is already selected and its watch is still
    /// running. A watch that ended in a failure is started again.
    pub fn select(&mut self, resource: Resource) -> Option<Ticket> {
        let nav = self.nav.as_mut()?;
        // A click on the current default is still the user's choice.
        self.remembered = Some(resource.clone());
        if nav.selected.same_kind(&resource) {
            // The failed watch has ended; choosing the kind again is the way
            // to try once more without reloading the catalog.
            return self.ended().then(|| self.begin_list());
        }
        if !resource.namespaced && nav.selected.namespaced {
            self.namespace_return = Some(nav.selected.clone());
        }
        nav.select(resource);
        self.clear_detail(); // unrelated navigation ends the trail
        Some(self.begin_list())
    }

    pub fn rows(&self) -> &[Row] {
        match self.list() {
            ListState::Ready(rows)
            | ListState::Disconnected { rows, .. }
            | ListState::WatchDenied { rows, .. }
            | ListState::Partial { rows, .. }
            | ListState::Ended { rows } => rows,
            _ => &[],
        }
    }

    /// Only the current core Namespace table may change the request scope.
    pub fn choose_namespace(&mut self, origin: Ticket, key: &str) -> Option<Ticket> {
        if !self.accepts(origin) || !self.nav.as_ref()?.selected.is_namespace() {
            return None;
        }
        let name = self
            .rows()
            .iter()
            .find(|row| !row.uid.is_empty() && row.key() == key && !row.name.is_empty())?
            .name
            .clone();
        let CatalogState::Ready(items) = &self.catalog else {
            return None;
        };
        self.nav.as_mut()?.scope = Scope::one(name.as_str());
        self.target.as_mut()?.scope = Scope::one(name);
        self.namespace_chosen = true;
        // A reconnect discovers again, so the kind left behind may be gone.
        let back = self.namespace_return.take().and_then(|left| {
            items
                .iter()
                .find(|r| r.group == left.group && r.plural == left.plural && r.namespaced)
        });
        if let Some(kind) = back
            .or_else(|| {
                items
                    .iter()
                    .find(|r| r.group == "apps" && r.plural == "deployments" && r.namespaced)
            })
            .or_else(|| items.iter().find(|r| r.namespaced))
            .cloned()
        {
            return self.select(kind);
        }
        Some(self.begin_list())
    }

    /// Lists the kind on screen in `scope`. `None` when `origin` is stale, the kind
    /// is cluster-scoped, or the list of that scope is already running.
    pub fn choose_scope(&mut self, origin: Ticket, scope: Scope) -> Option<Ticket> {
        if !self.accepts(origin) {
            return None;
        }
        let nav = self.nav.as_mut().filter(|nav| nav.selected.namespaced)?;
        self.namespace_chosen = true; // even when it is the one in use
        if nav.scope == scope {
            return self.ended().then(|| self.begin_list());
        }
        nav.scope.clone_from(&scope);
        self.target.as_mut()?.scope = scope;
        self.clear_detail(); // its object may not be in the new list
        Some(self.begin_list())
    }

    /// Reads the list on screen again. Its rows stay until an answer replaces them.
    /// `None` when `origin` is stale or an answer is already awaited.
    pub fn refresh_list(&mut self, origin: Ticket) -> Option<Ticket> {
        if !self.accepts(origin) || self.refreshing {
            return None;
        }
        match self.list {
            ListState::Loading => None,
            ListState::Idle | ListState::Failed(_) => Some(self.begin_list()),
            _ => {
                self.refreshing = true;
                self.list_read = false;
                let ticket = self.ticket();
                self.list_ticket = Some(ticket);
                Some(ticket)
            }
        }
    }

    /// Whether the rows on screen are being read again.
    pub fn is_refreshing(&self) -> bool {
        self.refreshing
    }

    /// While several namespaces are read again, what is known of each, with an
    /// entry also for one read as empty. No entries else.
    pub fn known_rows(&self) -> BTreeMap<String, Vec<Row>> {
        let mut known = BTreeMap::new();
        let Some(nav) = self.nav.as_ref().filter(|_| self.refreshing) else {
            return known;
        };
        let names = nav.scope.names();
        if !nav.selected.namespaced || names.len() < 2 {
            return known;
        }
        let troubles: &[Trouble] = match &self.list {
            ListState::Partial { troubles, .. } => troubles,
            _ => &[],
        };
        let lost = |name: &str| troubles.iter().any(|t| t.namespace == name && !t.known);
        for name in names.into_iter().filter(|name| !lost(name)) {
            known.insert(name, Vec::new());
        }
        for row in self.rows() {
            let namespace = row.namespace.as_ref();
            if let Some(rows) = namespace.and_then(|namespace| known.get_mut(namespace)) {
                rows.push(row.clone());
            }
        }
        known
    }

    /// The watch of `ticket` says no more. Whatever still waited for it is told.
    /// `false`, changing nothing, when nothing did.
    pub fn end_list(&mut self, ticket: Ticket) -> bool {
        let loading = self.list == ListState::Loading;
        let down = matches!(self.list, ListState::Disconnected { .. });
        if self.list_ticket != Some(ticket) || !(loading || self.refreshing || down) {
            return false;
        }
        self.refreshing = false;
        self.revision += 1;
        self.list = if !loading && self.list_known {
            let rows = self.take_rows();
            ListState::Ended { rows }
        } else {
            ListState::Failed(Failure::Unavailable(LIST_ENDED.into()))
        };
        true
    }

    /// Whether a watch gave up, so that choosing the same again retries it.
    fn ended(&self) -> bool {
        if self.refreshing {
            return false;
        }
        match &self.list {
            ListState::Failed(_) | ListState::WatchDenied { .. } | ListState::Ended { .. } => true,
            ListState::Partial { troubles, .. } => troubles.iter().any(|t| !t.is_retried()),
            _ => false,
        }
    }

    /// Returns `false`, changing nothing, when `ticket` is not the latest list request.
    pub fn apply_list(&mut self, ticket: Ticket, update: WatchUpdate) -> bool {
        if self.list_ticket != Some(ticket) {
            return false;
        }
        self.revision += 1;
        if let WatchUpdate::Refused(refused) = update {
            self.refuse(refused);
            return true;
        }
        self.refreshing = false;
        self.list = match update {
            WatchUpdate::Refused(_) => return true, // handled above
            WatchUpdate::Snapshot(rows) => {
                (self.list_read, self.list_known) = (true, true);
                self.reconcile_detail(&rows);
                ListState::Ready(rows)
            }
            WatchUpdate::Partial { rows, troubles } => {
                self.forget_times(&troubles);
                (self.list_read, self.list_known) = (true, true);
                // Rows missing from a namespace in trouble prove nothing.
                let shown = self.detail.as_ref().map(|detail| detail.source());
                let known =
                    shown.is_some_and(|o| troubles.iter().all(|t| t.namespace != o.namespace));
                if known {
                    self.reconcile_detail(&rows);
                }
                ListState::Partial { rows, troubles }
            }
            WatchUpdate::Failed(Failure::Disconnected(reason)) => {
                let rows = self.take_rows();
                ListState::Disconnected { rows, reason }
            }
            WatchUpdate::Failed(failure) => ListState::Failed(failure),
            WatchUpdate::WatchDenied(reason) if self.list_read => {
                let rows = self.take_rows();
                ListState::WatchDenied { rows, reason }
            }
            // Nothing was read: an ordinary refusal. Rows of before prove nothing.
            WatchUpdate::WatchDenied(reason) => ListState::Failed(Failure::Forbidden(reason)),
        };
        if matches!(self.list, ListState::Failed(_)) {
            self.received.clear();
        }
        true
    }

    /// Takes the times told with an update, after [`Self::apply_list`]. A stale
    /// ticket changes nothing.
    pub fn note_received(&mut self, ticket: Ticket, received: Received) {
        if self.list_ticket == Some(ticket) {
            self.received.extend(received);
        }
    }

    /// The time of a namespace goes when nothing of it is known any more.
    fn forget_times(&mut self, troubles: &[Trouble]) {
        for trouble in troubles.iter().filter(|trouble| !trouble.known) {
            self.received.remove(&trouble.namespace);
        }
    }

    /// The rows of the list, which is left empty.
    fn take_rows(&mut self) -> Vec<Row> {
        match std::mem::take(&mut self.list) {
            ListState::Ready(rows)
            | ListState::Disconnected { rows, .. }
            | ListState::WatchDenied { rows, .. }
            | ListState::Partial { rows, .. }
            | ListState::Ended { rows } => rows,
            ListState::Idle | ListState::Loading | ListState::Failed(_) => Vec::new(),
        }
    }

    /// Drops the rows of the namespaces in `refused` and names them. Rows that go
    /// this way are not gone from the cluster, so the panel stays as it is.
    fn refuse(&mut self, refused: Vec<Trouble>) {
        self.forget_times(&refused);
        let mut troubles = match &mut self.list {
            ListState::Partial { troubles, .. } => std::mem::take(troubles),
            _ => Vec::new(),
        };
        let mut rows = self.take_rows();
        let lost = |namespace: &str| refused.iter().any(|t| t.namespace == namespace);
        rows.retain(|row| !row.namespace.as_deref().is_some_and(lost));
        troubles.retain(|old| !lost(&old.namespace));
        troubles.extend(refused);
        troubles.sort_by(|a, b| a.namespace.cmp(&b.namespace));
        self.list = ListState::Partial { rows, troubles };
    }

    fn begin(&mut self, target: Target) -> Ticket {
        self.target = Some(target);
        self.nav = None;
        self.origin = None;
        self.clear_detail();
        self.catalog = CatalogState::Loading;
        self.skipped = Skipped::default();
        self.revision += 1;
        self.list = ListState::Idle;
        self.list_ticket = None;
        (self.refreshing, self.list_read, self.list_known) = (false, false, false);
        self.received.clear();
        let ticket = self.ticket();
        self.catalog_ticket = Some(ticket);
        ticket
    }

    fn begin_list(&mut self) -> Ticket {
        self.revision += 1;
        self.list = ListState::Loading;
        (self.refreshing, self.list_read, self.list_known) = (false, false, false);
        self.received.clear();
        let ticket = self.ticket();
        self.list_ticket = Some(ticket);
        ticket
    }

    fn clear_detail(&mut self) {
        self.detail = None;
        self.pending_detail = None;
        self.shown_detail = None;
        self.history.clear();
    }

    fn detail_ticket(&mut self) -> DetailTicket {
        self.next += 1;
        DetailTicket(self.next)
    }

    /// Catalog installed, and `origin` is the discovery that installed it.
    fn accepts(&self, origin: Ticket) -> bool {
        self.origin == Some(origin)
            && matches!(self.catalog, CatalogState::Ready(_))
            && self.nav.is_some()
    }

    /// Makes `source` the detail being read; earlier requests stop counting.
    fn begin_detail(&mut self, source: ObjectRef) -> DetailTicket {
        let ticket = self.detail_ticket();
        self.detail = Some(DetailState::Loading(source));
        self.pending_detail = Some(ticket);
        self.shown_detail = None;
        ticket
    }

    /// Shows `resource` in the table without touching the detail trail.
    fn retarget(&mut self, resource: &Resource) -> Option<Ticket> {
        let nav = self.nav.as_mut()?;
        // What is on screen is what a retry or a context switch should return to.
        self.remembered = Some(resource.clone());
        if nav.selected.same_kind(resource) {
            return None;
        }
        nav.select(resource.clone());
        Some(self.begin_list())
    }

    /// The row of `object` in the current table.
    pub fn row_of(&self, object: &ObjectRef) -> Option<&Row> {
        let nav = self.nav.as_ref()?;
        let listed = !object.name.is_empty()
            && !object.uid.is_empty()
            && nav.selected.same_kind(&object.resource)
            && nav.scope.contains(&object.namespace);
        self.rows().iter().filter(|_| listed).find(|row| {
            row.name == object.name
                && row.uid == object.uid
                && row.namespace.as_deref() == Some(object.namespace.as_str())
        })
    }

    /// Starts a trail at a row of the current table. `None` when `origin` is
    /// not the installed discovery, or the row is not in the current list.
    pub fn open_object(&mut self, origin: Ticket, source: ObjectRef) -> Option<DetailTicket> {
        if !self.accepts(origin) || self.row_of(&source).is_none() {
            return None;
        }
        self.history.clear();
        Some(self.begin_detail(source))
    }

    /// Follows a link of the snapshot on screen. `snapshot` must be its
    /// ticket, so a click on links from before a refresh does nothing. A
    /// target of another kind moves the table there; start `Opened::list`.
    pub fn follow_link(
        &mut self,
        origin: Ticket,
        snapshot: DetailTicket,
        target: ObjectRef,
    ) -> Option<Opened> {
        if !self.accepts(origin) || self.shown_detail != Some(snapshot) {
            return None;
        }
        let Some(DetailState::Ready {
            snapshot: shown,
            branches,
        }) = &self.detail
        else {
            return None;
        };
        if !branches
            .iter()
            .flat_map(|b| &b.links)
            .any(|l| l.target == target)
        {
            return None;
        }
        let current = shown.source.object.clone();
        let list = self.retarget(&target.resource);
        self.history.push(current);
        let detail = self.begin_detail(target);
        Some(Opened { detail, list })
    }

    /// Reads the object on screen again. Links from the old snapshot stop working.
    pub fn refresh(&mut self, origin: Ticket) -> Option<DetailTicket> {
        if !self.accepts(origin) {
            return None;
        }
        let source = self.detail.as_ref()?.source().clone();
        Some(self.begin_detail(source))
    }

    /// Goes to the previous object by identity, to be read fresh, or closes
    /// the panel when there is none.
    pub fn back(&mut self, origin: Ticket) -> Option<Back> {
        if !self.accepts(origin) {
            return None;
        }
        let current = self.detail.as_ref()?.source().clone();
        let Some(previous) = self.history.pop() else {
            self.clear_detail();
            return Some(Back::Closed(current));
        };
        let list = self.retarget(&previous.resource);
        let detail = self.begin_detail(previous);
        Some(Back::Opened(Opened { detail, list }))
    }

    /// Closes the panel however long the trail is. The object it showed, as for
    /// [`Back::Closed`].
    pub fn close_detail(&mut self, origin: Ticket) -> Option<ObjectRef> {
        if !self.accepts(origin) {
            return None;
        }
        let current = self.detail.as_ref()?.source().clone();
        self.clear_detail();
        Some(current)
    }

    /// Applies the result of the pending detail request. `false`, changing
    /// nothing, for any other ticket. A result about another object ends the
    /// request as `Failed`.
    pub fn apply_topology(
        &mut self,
        ticket: DetailTicket,
        result: Result<Snapshot, TopologyError>,
    ) -> bool {
        let Some(DetailState::Loading(source)) = &self.detail else {
            return false;
        };
        if self.pending_detail != Some(ticket) {
            return false;
        }
        let source = source.clone();
        let next = match result {
            Ok(snapshot) => {
                let same = &snapshot.source.object;
                if (&same.namespace, &same.name, &same.uid)
                    != (&source.namespace, &source.name, &source.uid)
                    || !same.resource.same_kind(&source.resource)
                {
                    // A backend bug: end the request visibly, never spin.
                    let failure = Failure::Disconnected("unexpected response".into());
                    DetailState::Failed(source, TopologyError::Failure(failure))
                } else {
                    let branches = resolve(&snapshot);
                    self.shown_detail = Some(ticket);
                    DetailState::Ready {
                        snapshot: Box::new(snapshot),
                        branches,
                    }
                }
            }
            Err(TopologyError::Missing) => DetailState::Gone(source),
            Err(TopologyError::Replaced) => DetailState::Replaced(source),
            Err(other) => DetailState::Failed(source, other),
        };
        self.pending_detail = None; // a ticket applies once
        self.detail = Some(next);
        true
    }

    /// A fresh table snapshot that lacks the object on screen, or holds its
    /// name under another UID, proves it is gone or replaced. That holds while
    /// the read is still loading too: its answer is then refused, so a result
    /// about the old object cannot bring its links back. Stale and failed
    /// lists prove nothing and never reach here.
    fn reconcile_detail(&mut self, rows: &[Row]) {
        let (Some(detail), Some(nav)) = (&self.detail, &self.nav) else {
            return;
        };
        if matches!(
            detail,
            DetailState::Gone(_) | DetailState::Replaced(_) | DetailState::Failed(..)
        ) {
            return;
        }
        let shown = detail.source();
        if !nav.selected.same_kind(&shown.resource) {
            return;
        }
        let row = rows.iter().find(|r| {
            r.name == shown.name && r.namespace.as_deref() == Some(shown.namespace.as_str())
        });
        let next = match row {
            None => DetailState::Gone(shown.clone()),
            Some(row) if row.uid.is_empty() => {
                DetailState::Failed(shown.clone(), TopologyError::MissingUid)
            }
            Some(row) if row.uid != shown.uid => DetailState::Replaced(shown.clone()),
            Some(_) => return,
        };
        self.detail = Some(next);
        self.pending_detail = None;
        self.shown_detail = None;
    }

    fn ticket(&mut self) -> Ticket {
        self.next += 1;
        Ticket(self.next)
    }

    /// The remembered kind if this catalog has it, else Deployments, Pods, or
    /// the first entry.
    fn default_kind(&self, items: &[Resource]) -> Option<Resource> {
        let find = |group: &str, plural: &str| {
            items
                .iter()
                .find(|item| item.group == group && item.plural == plural)
        };
        self.remembered
            .as_ref()
            .and_then(|kind| find(&kind.group, &kind.plural))
            .or_else(|| find("apps", "deployments"))
            .or_else(|| find("", "pods"))
            .or_else(|| items.first())
            .cloned()
    }
}
