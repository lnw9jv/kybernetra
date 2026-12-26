//! The main window view: one navigation state for every panel.

use std::cell::Cell;
use std::ops::Range;
use std::sync::Arc;

use futures::StreamExt as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::{
    Action, App, AppContext as _, Context, Div, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent, KeyUpEvent,
    ModifiersChangedEvent, MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Rems,
    Render, ScrollHandle, ScrollStrategy, StatefulInteractiveElement as _, Styled, Subscription,
    Task, UniformListScrollHandle, Window, actions, div, point, prelude::FluentBuilder as _, px,
    rems, uniform_list,
};
use kybernetra::catalog::{Resource, display_label, display_labels, suggestion_labels};
use kybernetra::logs::{Container, LogBuffer, LogEnd, LogRequest};
use kybernetra::navigation::Navigation;
use kybernetra::picker::{Event as PickerEvent, Picker};
use kybernetra::session::{
    Back, CatalogState, DetailState, DetailTicket, Failure, ListState, Row, Session, Skipped,
    Ticket,
};
use kybernetra::topology::{Kind, ObjectRef};
use kybernetra_cluster::{Backend, Connector, ContextEntry, ContextId, Discovery, Source};

use crate::logs::{LogPane, LogSummary, Reading, end_text};
use crate::tabs::{MAX_TERMINALS, Tabs};
use crate::terminal::{ContainerPick, TerminalEvent, TerminalView};
use crate::topology::{self as view, Item, SNAPSHOT_NOTE};
use crate::yaml::{Leave, Stage, YamlPane, YamlSummary};

actions!(
    kybernetra,
    [
        OpenPicker,
        PickerUp,
        PickerDown,
        PickerConfirm,
        PickerCancel,
        Retry,
        SwitchContext,
        SelectorUp,
        SelectorDown,
        SelectorConfirm,
        ListUp,
        ListDown,
        ListConfirm,
        DetailsBack,
        DetailsRefresh,
        OpenLogs,
        OpenTerminal,
        NextTab,
        PreviousTab,
        PickUp,
        PickDown,
        PickConfirm,
        PickCancel,
        LogsClose,
        LogsConfirm,
        LogsUp,
        LogsDown,
        LogsContainers,
        LogsReopen,
        LogsFollow,
        LogsPrevious,
        LogsPageUp,
        LogsPageDown,
        LogsEnd,
        LogsLeft,
        LogsRight,
        OpenYaml,
        YamlClose,
        YamlReload,
        YamlReveal,
        YamlEdit,
        YamlReview,
        YamlBack,
        YamlContinue,
        YamlApply
    ]
);

/// Shows a tab, counted from Resources, which is 0.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = kybernetra, no_json)]
struct ShowTab(usize);

/// Register after `gpui_kit::init`: the picker keys sit at the same depth as
/// the kit's `Input` bindings and win because they are added later.
pub fn bind_keys(cx: &mut App) {
    let numbers = [
        "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9",
    ];
    let show = |(tab, key)| KeyBinding::new(key, ShowTab(tab), Some("Shell"));
    cx.bind_keys(numbers.into_iter().enumerate().map(show));
    cx.bind_keys([
        KeyBinding::new(":", OpenPicker, Some("ResourceView")),
        KeyBinding::new("up", PickerUp, Some("Picker > Input")),
        KeyBinding::new("down", PickerDown, Some("Picker > Input")),
        KeyBinding::new("enter", PickerConfirm, Some("Picker > Input")),
        KeyBinding::new("escape", PickerCancel, Some("Picker > Input")),
        // Not printable, so they work from anywhere; only `:` needs ResourceView.
        KeyBinding::new("cmd-k", SwitchContext, Some("Shell")),
        KeyBinding::new("cmd-r", Retry, Some("Shell")),
        // Cmd-Shift-[ and Cmd-Shift-], as macOS reports them.
        KeyBinding::new("cmd-{", PreviousTab, Some("Shell")),
        KeyBinding::new("cmd-}", NextTab, Some("Shell")),
        KeyBinding::new("up", SelectorUp, Some("ContextSelector")),
        KeyBinding::new("down", SelectorDown, Some("ContextSelector")),
        KeyBinding::new("enter", SelectorConfirm, Some("ContextSelector")),
        // The table and the details panel are separate contexts, so each
        // keeps its own highlight. The picker's input sits outside both.
        KeyBinding::new("up", ListUp, Some("ResourceTable")),
        KeyBinding::new("down", ListDown, Some("ResourceTable")),
        KeyBinding::new("enter", ListConfirm, Some("ResourceTable")),
        KeyBinding::new("up", ListUp, Some("Details")),
        KeyBinding::new("down", ListDown, Some("Details")),
        KeyBinding::new("enter", ListConfirm, Some("Details")),
        KeyBinding::new("escape", DetailsBack, Some("Details")),
        KeyBinding::new("r", DetailsRefresh, Some("Details")),
        KeyBinding::new("l", OpenLogs, Some("Details")),
        KeyBinding::new("t", OpenTerminal, Some("Details")),
        KeyBinding::new("up", PickUp, Some("ContainerPick")),
        KeyBinding::new("down", PickDown, Some("ContainerPick")),
        KeyBinding::new("enter", PickConfirm, Some("ContainerPick")),
        KeyBinding::new("escape", PickCancel, Some("ContainerPick")),
        KeyBinding::new("escape", LogsClose, Some("Logs")),
        KeyBinding::new("enter", LogsConfirm, Some("Logs")),
        KeyBinding::new("up", LogsUp, Some("Logs")),
        KeyBinding::new("down", LogsDown, Some("Logs")),
        KeyBinding::new("c", LogsContainers, Some("Logs")),
        KeyBinding::new("r", LogsReopen, Some("Logs")),
        KeyBinding::new("f", LogsFollow, Some("Logs")),
        KeyBinding::new("p", LogsPrevious, Some("Logs")),
        KeyBinding::new("pageup", LogsPageUp, Some("Logs")),
        KeyBinding::new("pagedown", LogsPageDown, Some("Logs")),
        KeyBinding::new("end", LogsEnd, Some("Logs")),
        KeyBinding::new("left", LogsLeft, Some("Logs")),
        KeyBinding::new("right", LogsRight, Some("Logs")),
        KeyBinding::new("y", OpenYaml, Some("ResourceTable")),
        KeyBinding::new("y", OpenYaml, Some("Details")),
        KeyBinding::new("escape", YamlClose, Some("Yaml")),
        KeyBinding::new("r", YamlReload, Some("Yaml")),
        KeyBinding::new("v", YamlReveal, Some("Yaml")),
        KeyBinding::new("e", YamlEdit, Some("Yaml")),
        // A draft is typed into, so no letters here. The second is as deep as
        // the editor's own Cmd-Enter.
        KeyBinding::new("cmd-enter", YamlReview, Some("YamlDraft")),
        KeyBinding::new("cmd-enter", YamlReview, Some("YamlDraft > Input")),
        KeyBinding::new("escape", YamlBack, Some("YamlDraft")),
        KeyBinding::new("escape", YamlBack, Some("YamlReview")),
        KeyBinding::new("n", YamlContinue, Some("YamlReview")),
        KeyBinding::new("cmd-enter", YamlApply, Some("YamlReview")),
        // In the editor's search field these are letters.
        KeyBinding::new("e", gpui_kit::NoAction, Some("Yaml > SearchPanel")),
        KeyBinding::new("r", gpui_kit::NoAction, Some("Yaml > SearchPanel")),
        KeyBinding::new("v", gpui_kit::NoAction, Some("Yaml > SearchPanel")),
    ]);
}

/// `Cluster <context or —>   Namespace <ns or —>   View <label or —>`. Once a
/// context is chosen the namespace is the one being connected to, even before
/// the catalog loads or when it fails. It is `—` for cluster-scoped kinds and
/// before any choice.
pub fn status_line(session: &Session) -> String {
    const NONE: &str = "\u{2014}";
    let items: &[Resource] = match session.catalog() {
        CatalogState::Ready(items) => items,
        _ => &[],
    };
    let context = session
        .target()
        .map_or(NONE, |target| target.context.as_str());
    let (namespace, view) = match session.navigation() {
        Some(nav) => (
            nav.request_namespace().unwrap_or(NONE).to_string(),
            display_label(&nav.selected, items),
        ),
        None => {
            let namespace = session
                .target()
                .map_or(NONE, |target| target.namespace.as_str());
            (namespace.to_string(), NONE.to_string())
        }
    };
    format!("Cluster {context}   Namespace {namespace}   View {view}")
}

/// The text a failure carries, from fixed strings, never server text.
pub fn failure_message(failure: &Failure) -> String {
    match failure {
        Failure::Forbidden(text) => format!("Access denied: {text}"),
        Failure::Unauthorized(text) => format!("Authentication failed: {text}"),
        Failure::Disconnected(text) => format!("Cannot reach cluster: {text}"),
        Failure::Config(text) => format!("Configuration error: {text}"),
        Failure::Unavailable(text) => format!("Not available: {text}"),
    }
}

pub(crate) fn outlined_button(
    id: &'static str,
    label: &'static str,
    border: gpui_kit::Hsla,
    hover: gpui_kit::Hsla,
) -> gpui_kit::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .px_3()
        .py_1()
        .border_1()
        .border_color(border)
        .rounded_md()
        .hover(move |button| button.bg(hover))
        .child(label)
}

/// Text that names the target. Names have no limit, so it scrolls rather than
/// push what is below it off the window.
pub(crate) fn target_text(
    id: &'static str,
    max_height: Rems,
    text: String,
) -> gpui_kit::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .max_h(max_height)
        .overflow_y_scroll()
        .child(
            div()
                .debug_selector(move || format!("{id}-text"))
                .child(text),
        )
}

/// Says discovery left groups out, so a kind that is not listed is not taken
/// for one that does not exist.
pub fn catalog_note(session: &Session) -> Option<String> {
    let skipped = session.skipped();
    if skipped.is_empty() {
        return None;
    }
    let parts: Vec<String> = [
        (skipped.forbidden, "access denied"),
        (skipped.unavailable, "unavailable"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, why)| format!("{count} {why}"))
    .collect();
    Some(format!(
        "Some API groups could not be fully read ({}); some kinds may be missing",
        parts.join(", ")
    ))
}

/// What the main area shows in place of rows, if anything. A catalog failure
/// outranks the list state. Rows kept after a dropped watch are not a message;
/// see [`stale_banner`].
pub fn list_message(session: &Session) -> Option<String> {
    session.target()?;
    match (session.catalog(), session.list()) {
        (CatalogState::Failed(failure), _) | (_, ListState::Failed(failure)) => {
            Some(failure_message(failure))
        }
        (CatalogState::Ready(items), _) if items.is_empty() => Some("No resource kinds".into()),
        (CatalogState::Ready(_), ListState::Ready(rows) | ListState::WatchDenied { rows, .. })
            if rows.is_empty() =>
        {
            Some("No resources".into())
        }
        (
            CatalogState::Ready(_),
            ListState::Ready(_) | ListState::Disconnected { .. } | ListState::WatchDenied { .. },
        ) => None,
        _ => Some("Loading\u{2026}".into()),
    }
}

/// Shown while the rows are not being watched. A dropped watch mentions last
/// known rows only when there are some: it can drop before its first snapshot.
pub fn stale_banner(session: &Session) -> Option<String> {
    match session.list() {
        ListState::Disconnected { rows, reason } if rows.is_empty() => {
            Some(format!("Disconnected: {reason}. Reconnecting\u{2026}"))
        }
        ListState::Disconnected { reason, .. } => Some(format!(
            "Disconnected: {reason}. Showing last known rows; reconnecting\u{2026}"
        )),
        ListState::WatchDenied { reason, .. } => Some(format!(
            "Live updates are off (access denied: {reason}). Choose the kind again to reload."
        )),
        _ => None,
    }
}

struct PickerUi {
    picker: Picker,
    input: Entity<InputState>,
    /// Tracked on the picker container, so moving between the query and a
    /// row is not "leaving" the picker.
    focus: FocusHandle,
    _query_changes: Subscription,
    _focus_out: Subscription,
}

pub struct Shell {
    session: Session,
    contexts: Vec<ContextEntry>,
    connector: Arc<dyn Connector>,
    /// The chosen entry's identity. Reconnects look it up by this, never by
    /// label or index.
    selected: Option<ContextId>,
    /// The selector's row that Enter would connect to.
    highlight: Option<usize>,
    backend: Option<Arc<dyn Backend>>,
    /// Dropping a task cancels its request, so switching away releases it.
    catalog_task: Option<Task<()>>,
    list_task: Option<Task<()>>,
    /// One object read at a time; dropping the task cancels its request.
    detail_task: Option<Task<()>>,
    /// The open log view, which takes the place of the table and the panel.
    logs: Option<LogPane>,
    logs_focus: FocusHandle,
    /// The open YAML view, which takes their place too.
    yaml: Option<YamlPane>,
    yaml_focus: FocusHandle,
    /// The question which container to open a terminal in.
    picking: Option<ContainerPick>,
    pick_focus: FocusHandle,
    tabs: Tabs,
    /// Whether the details panel had the keys when Resources was left.
    panel_had_keys: bool,
    /// Has the keys after a shell was left, so that its last key, still down,
    /// does nothing in what comes into view.
    landing_focus: FocusHandle,
    /// Quitting was just warned about in a line of its own, and whether its key
    /// was let go.
    quitting: Option<bool>,
    selector_focus: FocusHandle,
    table_focus: FocusHandle,
    details_focus: FocusHandle,
    /// The highlighted row key, including display-only rows without a UID.
    row_highlight: Option<String>,
    /// The link Enter would follow in the details panel.
    link_highlight: Option<ObjectRef>,
    /// Only the rows in view are built, so a large table stays cheap.
    table_scroll: UniformListScrollHandle,
    details_scroll: ScrollHandle,
    selector_scroll: ScrollHandle,
    picker_scroll: ScrollHandle,
    sidebar_scroll: ScrollHandle,
    /// The list height last drawn; a change (window resize) rescrolls to the highlight.
    picker_room: Cell<Pixels>,
    /// Set by Refresh: scroll the highlighted link into view once the new
    /// snapshot is shown, because items may have been added above it.
    scroll_link: Cell<bool>,
    /// Where focus was when the picker opened; a cancel gives it back.
    picker_return: Option<FocusHandle>,
    /// Set when a mouse-down dismissed the picker, so the same click does not
    /// also open the row under it. Cleared by the next mouse-down.
    swallow_click: bool,
    /// The highlighted row is scrolled into view once it is rendered. Set by
    /// opening, following a link or Back; arrows scroll for themselves.
    scroll_row: Cell<bool>,
    /// The highlighted row's key, index and the row count when last drawn, to
    /// notice an update moving it. No count once an update removed the row:
    /// only its place is left, for the next arrow.
    last_highlight: Cell<Option<(String, usize, Option<usize>)>>,
    /// Why the selector looks shorter than the user expects, for example a
    /// `$KUBECONFIG` that could not be loaded.
    notice: Option<String>,
    picker: Option<PickerUi>,
}

/// Distance of the picker from the window top, and what its own query line,
/// padding and border take besides the list.
const PICKER_TOP: f32 = 44.;
const PICKER_CHROME: f32 = 72.;
const PICKER_LEFT: f32 = 240.;
const PICKER_WIDTH: f32 = 440.;
const PICKER_MARGIN: f32 = 8.;

/// Paints a highlighted table row or link. Only the side that has the keys gets
/// the accent, so it is clear where Enter and Escape act.
pub(crate) fn mark<E: Styled>(row: E, has_keys: bool, cx: &App) -> E {
    let theme = cx.theme();
    if has_keys {
        row.bg(theme.list_active)
            .border_color(theme.list_active_border)
    } else {
        row.bg(theme.muted)
    }
}

/// Where `target` sits among the panel's items.
fn link_index(body: &[Item], target: &ObjectRef) -> Option<usize> {
    body.iter()
        .position(|i| matches!(i, Item::Link { target: t, .. } if **t == *target))
}

impl Shell {
    /// Starts at the context selector. Nothing connects until one is chosen.
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        contexts: Vec<ContextEntry>,
        connector: Arc<dyn Connector>,
    ) -> Self {
        // Keyboard-first: the selector takes keys before the first click.
        // Where Tab and Shift-Tab can take the keys.
        let stop = || cx.focus_handle().tab_stop(true);
        let (selector_focus, table_focus, details_focus) = (stop(), stop(), stop());
        window.focus(&selector_focus, cx);
        // The kit starts light whatever the system is set to.
        Theme::sync_system_appearance(Some(window), cx);
        cx.observe_window_appearance(window, |_, window, cx| {
            Theme::sync_system_appearance(Some(window), cx)
        })
        .detach();
        let shell = cx.weak_entity();
        // Going on with something else takes a warning about quitting back. An
        // element would not hear of keys that are bound to an action.
        App::intercept_keystrokes(cx, move |event, _, cx| {
            if event.keystroke.modifiers.platform {
                return;
            }
            shell
                .update(cx, |shell, cx| {
                    if shell.quitting.take().is_some() {
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
        let shell = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            shell
                .update(cx, |shell, cx| {
                    let leave = shell.may_quit(cx);
                    shell.let_go(|how| how == Leave::Quit); // a click holds nothing down
                    leave
                })
                .unwrap_or(true)
        });
        // Before the app's own Quit, which this lets through. On the app, for
        // an action on the window is skipped while the window is not active.
        let (shell, handle) = (cx.weak_entity(), window.window_handle());
        App::on_action(cx, move |_: &crate::Quit, cx| {
            let ask = shell.update(cx, |shell, cx| shell.may_quit(cx));
            if ask.unwrap_or(true) {
                return cx.propagate();
            }
            cx.stop_propagation(); // not implied without an active window
            // The warning must be seen. Later, for the window may be in use here.
            cx.defer(move |cx| {
                cx.activate(true);
                handle
                    .update(cx, |_, window, _| window.activate_window())
                    .ok();
            });
        });
        Shell {
            session: Session::default(),
            highlight: (!contexts.is_empty()).then_some(0),
            contexts,
            connector,
            selected: None,
            backend: None,
            catalog_task: None,
            list_task: None,
            detail_task: None,
            logs: None,
            logs_focus: cx.focus_handle(),
            yaml: None,
            yaml_focus: cx.focus_handle(),
            picking: None,
            pick_focus: cx.focus_handle(),
            tabs: Tabs::default(),
            panel_had_keys: false,
            landing_focus: cx.focus_handle(),
            quitting: None,
            selector_focus,
            table_focus,
            details_focus,
            row_highlight: None,
            link_highlight: None,
            table_scroll: UniformListScrollHandle::new(),
            details_scroll: ScrollHandle::new(),
            selector_scroll: ScrollHandle::new(),
            picker_scroll: ScrollHandle::new(),
            sidebar_scroll: ScrollHandle::new(),
            picker_room: Cell::new(px(0.)),
            scroll_link: Cell::new(false),
            picker_return: None,
            swallow_click: false,
            scroll_row: Cell::new(false),
            last_highlight: Cell::new(None),
            notice: None,
            picker: None,
        }
    }

    /// Shows `text` above the contexts, for something the user would otherwise
    /// only find on stderr.
    pub fn with_notice(mut self, text: impl Into<String>) -> Self {
        self.notice = Some(text.into());
        self
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// `None` until a context is chosen and its catalog has loaded.
    pub fn navigation(&self) -> Option<&Navigation> {
        self.session.navigation()
    }

    /// The kinds of the connected cluster; empty until its catalog is ready.
    fn items(&self) -> Arc<[Resource]> {
        match self.session.catalog() {
            CatalogState::Ready(items) => items.clone(),
            _ => Arc::from(Vec::new()),
        }
    }

    /// The selector row Enter would connect to. `None` without contexts.
    pub fn highlighted_context(&self) -> Option<usize> {
        self.highlight
    }

    /// Connects to the context at `index` in the selector, then discovers its
    /// kinds and opens its rows. Anything still running for a previous choice
    /// is cancelled first.
    pub fn choose_context(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.contexts.get(index).cloned() else {
            return;
        };
        let ticket = self
            .session
            .choose_context(&entry.label(), &entry.namespace);
        self.selected = Some(entry.id());
        self.highlight = Some(index);
        self.connect(entry, ticket, cx);
        // The selector is about to disappear and the table is where the arrows
        // belong; without this, Up/Down and Enter would be dead.
        self.table_focus.focus(window, cx);
    }

    /// Reloads the current context from its catalog on, reconnecting the entry
    /// that was chosen. It looks the entry up by identity: two entries can
    /// share a label.
    pub fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self
            .selected
            .as_ref()
            .and_then(|id| self.contexts.iter().find(|entry| entry.id() == *id))
            .cloned()
        else {
            return;
        };
        let Some(ticket) = self.session.retry() else {
            return;
        };
        // The picker, the log and the YAML view go away with the old connection;
        // a focus left inside one would leave every key dead. `render` does the same
        // for the panel.
        let lost_focus = self.picker.is_some()
            || self.logs.is_some()
            || self.yaml.is_some()
            || self.picking.is_some();
        self.connect(entry, ticket, cx);
        if lost_focus {
            self.table_focus.focus(window, cx);
        }
    }

    /// Back to the selector. Nothing connects, and everything running for the
    /// context just left is released. The highlight stays on that context.
    pub fn switch_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session.leave();
        self.selected = None;
        self.release_context();
        self.selector_focus.focus(window, cx);
        cx.notify();
    }

    /// Cancels everything that ran for the previous choice.
    fn release_context(&mut self) {
        self.list_task = None;
        self.detail_task = None;
        self.catalog_task = None;
        self.logs = None;
        self.yaml = None;
        self.picking = None;
        self.backend = None;
        self.picker = None;
        self.clear_highlights();
    }

    fn clear_highlights(&mut self) {
        self.row_highlight = None;
        self.link_highlight = None;
        self.picker_return = None;
    }

    /// Cancels what ran for any earlier choice, then connects and discovers.
    fn connect(&mut self, entry: ContextEntry, ticket: Ticket, cx: &mut Context<Self>) {
        self.release_context();

        let connector = self.connector.clone();
        self.catalog_task = Some(cx.spawn(async move |this, cx| {
            let result: Result<Discovery, Failure> = match connector.connect(&entry).await {
                Ok(backend) => {
                    let kept = backend.clone();
                    let namespace = backend.namespace();
                    if this
                        .update(cx, |this, cx| {
                            this.backend = Some(kept);
                            // The file may have changed since the list was made.
                            if let Some(namespace) = namespace {
                                this.session.set_namespace(ticket, &namespace);
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        return;
                    }
                    backend.discover().await
                }
                Err(failure) => Err(failure),
            };
            let (catalog, skipped) = match result {
                Ok(found) => (Ok(Arc::<[Resource]>::from(found.resources)), found.skipped),
                Err(failure) => (Err(failure), Skipped::default()),
            };
            this.update(cx, |this, cx| {
                this.apply_catalog(ticket, catalog, skipped, cx)
            })
            .ok();
        }));
        cx.notify();
    }

    fn apply_catalog(
        &mut self,
        ticket: Ticket,
        result: Result<Arc<[Resource]>, Failure>,
        skipped: Skipped,
        cx: &mut Context<Self>,
    ) {
        if let Some(list_ticket) = self.session.apply_discovery(ticket, result, skipped) {
            self.start_list(list_ticket, cx);
        }
        cx.notify();
    }

    /// Replaces the running watch with one for the selected kind.
    fn start_list(&mut self, ticket: Ticket, cx: &mut Context<Self>) {
        self.list_task = None; // release the old watch first
        // A new list starts at its top. A list that arrives within one frame
        // draws no empty table to reset the offset.
        self.table_scroll().set_offset(point(px(0.), px(0.)));
        let (Some(backend), Some(nav)) = (self.backend.clone(), self.session.navigation()) else {
            return;
        };
        // The picker, a link or Back can choose a kind the sidebar is not showing.
        if let Some(ix) = self.items().iter().position(|r| r.same_kind(&nav.selected)) {
            self.sidebar_scroll.scroll_to_item(ix);
        }
        let namespace = nav.request_namespace().map(str::to_owned);
        let mut updates = backend.watch(&nav.selected, namespace.as_deref());
        self.list_task = Some(cx.spawn(async move |this, cx| {
            while let Some(update) = updates.next().await {
                let applied = this.update(cx, |this, cx| {
                    this.session.apply_list(ticket, update);
                    // A snapshot may have refused the read that was running.
                    this.sync_detail_task();
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
            }
        }));
    }

    pub fn picker(&self) -> Option<&Picker> {
        self.picker.as_ref().map(|ui| &ui.picker)
    }

    pub fn picker_input(&self) -> Option<&Entity<InputState>> {
        self.picker.as_ref().map(|ui| &ui.input)
    }

    /// The only path that changes the kind; sidebar clicks and the picker use
    /// it. Choosing the kind already shown keeps its running watch.
    pub fn select(&mut self, resource: Resource, cx: &mut Context<Self>) {
        let changed = !self.session.shows_kind(&resource);
        if let Some(ticket) = self.session.select(resource) {
            self.sync_detail_task(); // a new kind ends the trail
            // Choosing the kind again only retries its list; the trail stays.
            if changed {
                self.row_highlight = None;
                self.link_highlight = None;
            }
            self.start_list(ticket, cx);
        }
        cx.notify();
    }

    /// Capture this when rendering a row, link, or Back action.
    pub fn origin(&self) -> Option<Ticket> {
        self.session.origin()
    }

    /// Reads the object of a row. Does nothing for a stale `origin` or a row
    /// that is not in the current list.
    pub fn open_object(&mut self, origin: Ticket, source: ObjectRef, cx: &mut Context<Self>) {
        let uid = source.uid.clone();
        if let Some(ticket) = self.session.open_object(origin, source) {
            self.row_highlight = Some(uid);
            self.scroll_row.set(true);
            self.link_highlight = None;
            self.scroll_details_to_top();
            self.start_detail(ticket, cx);
        }
    }

    /// Follows a link of the snapshot whose ticket the click captured.
    pub fn follow_link(
        &mut self,
        origin: Ticket,
        snapshot: DetailTicket,
        target: ObjectRef,
        cx: &mut Context<Self>,
    ) {
        let uid = target.uid.clone();
        let Some(opened) = self.session.follow_link(origin, snapshot, target) else {
            return;
        };
        self.row_highlight = Some(uid); // the table shows where the link led
        self.scroll_row.set(true);
        self.link_highlight = None;
        if let Some(list) = opened.list {
            self.start_list(list, cx);
        }
        self.scroll_details_to_top();
        self.start_detail(opened.detail, cx);
    }

    /// Another object starts at its first heading. Like the table's, the offset
    /// is only reset by a drawn "Loading…", which a fast read never gets.
    fn scroll_details_to_top(&self) {
        self.details_scroll.set_offset(point(px(0.), px(0.)));
    }

    /// Reads the object on screen again.
    pub fn refresh_detail(&mut self, origin: Ticket, cx: &mut Context<Self>) {
        if let Some(ticket) = self.session.refresh(origin) {
            self.scroll_link.set(self.link_highlight.is_some());
            self.start_detail(ticket, cx);
        }
    }

    /// Back to the previous object, read fresh. With nothing earlier the panel
    /// closes, and the object it showed is returned so the table can focus it.
    pub fn back(&mut self, origin: Ticket, cx: &mut Context<Self>) -> Option<ObjectRef> {
        match self.session.back(origin)? {
            Back::Opened(opened) => {
                self.link_highlight = None;
                self.row_highlight = self.session.detail().map(|d| d.source().uid.clone());
                self.scroll_row.set(true);
                if let Some(list) = opened.list {
                    self.start_list(list, cx);
                }
                self.scroll_details_to_top();
                self.start_detail(opened.detail, cx);
                None
            }
            Back::Closed(object) => {
                self.detail_task = None;
                self.link_highlight = None;
                self.row_highlight = Some(object.uid.clone());
                self.scroll_row.set(true);
                cx.notify();
                Some(object)
            }
        }
    }

    /// Runs the pending detail request in place of any earlier one.
    fn start_detail(&mut self, ticket: DetailTicket, cx: &mut Context<Self>) {
        self.detail_task = None; // release the old request first
        let (Some(backend), Some(DetailState::Loading(source))) =
            (self.backend.clone(), self.session.detail().cloned())
        else {
            return;
        };
        let catalog = self.items();
        self.detail_task = Some(cx.spawn(async move |this, cx| {
            let result = backend.topology(source, catalog).await;
            this.update(cx, |this, cx| {
                this.session.apply_topology(ticket, result);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Drops the running read once the session no longer waits for one.
    fn sync_detail_task(&mut self) {
        if self.session.pending_detail().is_none() {
            self.detail_task = None;
        }
    }

    pub fn table_focus(&self) -> &FocusHandle {
        &self.table_focus
    }

    pub fn details_focus(&self) -> &FocusHandle {
        &self.details_focus
    }

    pub fn details_scroll(&self) -> &ScrollHandle {
        &self.details_scroll
    }

    pub fn table_scroll(&self) -> ScrollHandle {
        self.table_scroll.0.borrow().base_handle.clone()
    }

    fn rows(&self) -> &[Row] {
        match self.session.list() {
            ListState::Ready(rows)
            | ListState::Disconnected { rows, .. }
            | ListState::WatchDenied { rows, .. } => rows,
            _ => &[],
        }
    }

    /// The row Enter would open, if it is still in the table.
    pub fn highlighted_row(&self) -> Option<&Row> {
        let key = self.row_highlight.as_deref()?;
        self.rows().iter().find(|row| row.key() == key)
    }

    /// The link Enter would follow, if the snapshot on screen still has it.
    pub fn highlighted_link(&self) -> Option<&ObjectRef> {
        let target = self.link_highlight.as_ref()?;
        self.current_links().contains(target).then_some(target)
    }

    fn current_links(&self) -> Vec<ObjectRef> {
        self.session.detail().map(view::links).unwrap_or_default()
    }

    /// Only the kinds topology understands open a panel; other tables stay plain.
    fn opens_rows(&self) -> bool {
        self.session
            .navigation()
            .is_some_and(|nav| Kind::of(&nav.selected).is_some())
    }

    /// The next index when the arrow is pressed. Nothing highlighted yet:
    /// Down starts at the first item and Up at the last.
    fn step(current: Option<usize>, len: usize, down: bool) -> Option<usize> {
        let last = len.checked_sub(1)?;
        Some(match (current, down) {
            (None, true) => 0,
            (None, false) => last,
            (Some(ix), true) => (ix + 1).min(last),
            (Some(ix), false) => ix.saturating_sub(1),
        })
    }

    fn table_step(&mut self, down: bool, cx: &mut Context<Self>) {
        // Where the highlighted row was last drawn, for when an update removed it.
        let was = self
            .last_highlight
            .get_mut()
            .as_ref()
            .filter(|(key, ..)| self.row_highlight.as_ref() == Some(key))
            .map(|(_, ix, _)| *ix);
        let rows = self.rows();
        let current = rows
            .iter()
            .position(|row| self.row_highlight.as_deref() == Some(row.key().as_ref()));
        let next = match (current, was, rows.len().checked_sub(1)) {
            // The row after the removed one has moved into its place.
            (None, Some(was), Some(last)) => {
                Some(if down { was } else { was.saturating_sub(1) }.min(last))
            }
            _ => Self::step(current, rows.len(), down),
        };
        let Some(next) = next else {
            return;
        };
        self.row_highlight = Some(rows[next].key().into_owned());
        self.table_scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        self.scroll_row.set(false);
        cx.notify();
    }

    fn link_step(&mut self, down: bool, cx: &mut Context<Self>) {
        let links = self.current_links();
        let current = self
            .highlighted_link()
            .and_then(|link| links.iter().position(|l| l == link));
        let Some(next) = Self::step(current, links.len(), down) else {
            return;
        };
        let target = links[next].clone();
        if let Some(item) = self
            .session
            .detail()
            .and_then(|detail| link_index(&view::body(detail), &target))
        {
            self.details_scroll.scroll_to_item(item);
        }
        self.link_highlight = Some(target);
        cx.notify();
    }

    fn table_up(&mut self, _: &ListUp, _: &mut Window, cx: &mut Context<Self>) {
        self.table_step(false, cx);
    }

    fn table_down(&mut self, _: &ListDown, _: &mut Window, cx: &mut Context<Self>) {
        self.table_step(true, cx);
    }

    fn table_confirm(&mut self, _: &ListConfirm, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.row_highlight.clone() {
            self.open_row(self.origin(), &key, window, cx);
        }
    }

    fn link_up(&mut self, _: &ListUp, _: &mut Window, cx: &mut Context<Self>) {
        self.link_step(false, cx);
    }

    fn link_down(&mut self, _: &ListDown, _: &mut Window, cx: &mut Context<Self>) {
        self.link_step(true, cx);
    }

    fn link_confirm(&mut self, _: &ListConfirm, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.highlighted_link().cloned() {
            self.open_link(
                self.origin(),
                self.session.shown_detail(),
                target,
                window,
                cx,
            );
        }
    }

    /// `true` once for the click that only dismissed the picker.
    fn swallowed_click(&mut self) -> bool {
        std::mem::take(&mut self.swallow_click)
    }

    /// Opens a row of the table and moves keys to the panel. `origin` is what
    /// the row was rendered with, so a click on a stale screen does nothing.
    fn open_row(
        &mut self,
        origin: Option<Ticket>,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(origin) = origin.filter(|_| self.opens_rows()) else {
            return;
        };
        let Some(source) = self
            .rows()
            .iter()
            .find(|row| row.key() == key)
            .and_then(|row| self.session.object_ref(row))
        else {
            return;
        };
        let before = self.session.pending_detail();
        self.open_object(origin, source, cx);
        // Only a read that was really started moves the keys; a refused open
        // must not pull focus to a panel that is already there.
        if self.session.pending_detail() != before {
            self.details_focus.focus(window, cx);
        }
    }

    /// What a link's click does. Only a followed link moves the keys.
    pub fn open_link(
        &mut self,
        origin: Option<Ticket>,
        snapshot: Option<DetailTicket>,
        target: ObjectRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(origin), Some(snapshot)) = (origin, snapshot) else {
            return;
        };
        let before = self.session.pending_detail();
        self.follow_link(origin, snapshot, target, cx);
        // As in `open_row`: a refused click must not take the keys.
        if self.session.pending_detail() != before {
            self.details_focus.focus(window, cx);
        }
    }

    /// Back, or close the panel and focus the table on the object it showed.
    fn go_back(&mut self, origin: Option<Ticket>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(origin) = origin else { return };
        if self.back(origin, cx).is_some() {
            self.table_focus.focus(window, cx);
        }
    }

    fn details_back(&mut self, _: &DetailsBack, window: &mut Window, cx: &mut Context<Self>) {
        self.go_back(self.origin(), window, cx);
    }

    fn details_refresh(&mut self, _: &DetailsRefresh, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(origin) = self.origin() {
            self.refresh_detail(origin, cx);
        }
    }

    /// Whether row `ix` of `len` was fully inside the table's viewport when
    /// last drawn. Every row has the same height.
    fn row_was_visible(&self, ix: usize, len: usize) -> bool {
        let state = self.table_scroll.0.borrow();
        let Some(size) = state.last_item_size.filter(|_| len > 0) else {
            return false;
        };
        let height = size.contents.height / len as f32;
        let top = height * ix + state.base_handle.offset().y;
        top >= px(0.) && top + height <= size.item.height
    }

    /// What a suggestion row's click does.
    pub fn click_suggestion(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.handle_picker(PickerEvent::Click(index), window, cx);
    }

    fn open_picker(&mut self, _: &OpenPicker, window: &mut Window, cx: &mut Context<Self>) {
        // The log view is left with Escape, not by going to another kind.
        if self.logs.is_some() || self.picking.is_some() || self.tabs.shown().is_some() {
            return;
        }
        // So is the YAML view, whose search field also takes a colon as text.
        if self.yaml.is_some() {
            cx.propagate();
            return;
        }
        // `:` does nothing until the catalog has loaded.
        let CatalogState::Ready(items) = self.session.catalog() else {
            return;
        };
        // An empty catalog leaves no navigation, and a picker could not close.
        if self.session.navigation().is_none() {
            return;
        }
        let picker = Picker::open(items.clone());
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Resource kind"));
        let query_changes = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            if let InputEvent::Change = event {
                let query = input.read(cx).value().to_string();
                this.handle_picker(PickerEvent::Query(query), window, cx);
            }
        });
        // Tab, a click, or anything else that moves focus outside closes the picker.
        let focus = cx.focus_handle();
        let focus_out = cx.on_focus_out(&focus, window, |_, _, window, cx| {
            // An inactive window reports no focus at all, so switching to
            // another app looks like focus leaving. The query is still wanted.
            if window.is_window_active() {
                // Told while a frame is being drawn, when a notify asks for no
                // other one and the closed picker would stay on screen.
                cx.defer_in(window, |this, window, cx| this.dismiss_picker(window, cx));
            }
        });
        self.picker_return = window.focused(cx);
        self.picker_scroll.set_offset(point(px(0.), px(0.)));
        input.update(cx, |input, cx| input.focus(window, cx));
        self.picker = Some(PickerUi {
            picker,
            input,
            focus,
            _query_changes: query_changes,
            _focus_out: focus_out,
        });
        cx.notify();
    }

    fn handle_picker(&mut self, event: PickerEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ui) = self.picker.as_mut() else {
            return;
        };
        let Some(mut next) = self.session.navigation().cloned() else {
            return;
        };
        // Enter or a click that closes the picker is a commit, even when the
        // picked kind is the one already shown.
        let commits = matches!(event, PickerEvent::Enter | PickerEvent::Click(_));
        ui.picker.handle(event, &mut next);
        let closed = !ui.picker.is_open();
        let highlighted = ui.picker.highlighted_index();
        if closed && commits {
            self.select(next.selected, cx);
        }
        if closed {
            self.picker = None;
            self.restore_picker_focus(window, cx);
        } else if let Some(ix) = highlighted {
            self.picker_scroll.scroll_to_item(ix);
        }
        cx.notify();
    }

    /// Closes the picker without navigating: focus left it, or a mouse-down
    /// landed outside it (non-focusable areas such as the status line).
    fn dismiss_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ui) = self.picker.take() else {
            return;
        };
        // Capture phase runs first; a focusable target still takes focus after this.
        if ui.input.focus_handle(cx).is_focused(window) {
            self.restore_picker_focus(window, cx);
        }
        self.picker_return = None;
        cx.notify();
    }

    /// Whatever asked for the picker gets the keys back. `render` moves them on
    /// if that was a panel the choice has closed.
    fn restore_picker_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = self.picker_return.take();
        asked
            .unwrap_or_else(|| self.table_focus.clone())
            .focus(window, cx);
    }

    pub fn log_summary(&self) -> Option<LogSummary> {
        self.logs.as_ref().map(LogPane::summary)
    }

    /// The Pod in the details panel, if that is what it shows.
    fn panel_pod(&self) -> Option<&ObjectRef> {
        self.session
            .detail()
            .map(DetailState::source)
            .filter(|source| Kind::of(&source.resource) == Some(Kind::Pod))
    }

    /// Opens the log view for the Pod in the panel.
    fn open_logs(&mut self, _: &OpenLogs, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pod) = self.panel_pod().cloned() else {
            return;
        };
        let context = self
            .session
            .target()
            .map_or_else(String::new, |target| target.context.clone());
        self.logs = Some(LogPane::new(context, pod));
        self.logs_focus.focus(window, cx);
        self.list_containers(cx);
    }

    fn list_containers(&mut self, cx: &mut Context<Self>) {
        let (Some(backend), Some(pane)) = (self.backend.clone(), self.logs.as_mut()) else {
            return;
        };
        pane.failed = None;
        let containers = backend.containers(pane.pod.clone());
        pane.task = Some(cx.spawn(async move |this, cx| {
            let found = containers.await;
            this.update(cx, |this, cx| this.containers_listed(found, cx))
                .ok();
        }));
        cx.notify();
    }

    fn containers_listed(&mut self, found: Result<Vec<Container>, LogEnd>, cx: &mut Context<Self>) {
        let Some(pane) = &mut self.logs else {
            return;
        };
        match found {
            Ok(found) => {
                pane.containers = found;
                if pane.containers.len() == 1 {
                    self.read_log(0, false, cx);
                } else {
                    pane.choose(Some(0));
                }
            }
            Err(end) => pane.failed = Some(end),
        }
        cx.notify();
    }

    /// Replaces the stream on screen with one container's log.
    pub(crate) fn read_log(&mut self, container: usize, previous: bool, cx: &mut Context<Self>) {
        let (Some(backend), Some(pane)) = (self.backend.clone(), self.logs.as_mut()) else {
            return;
        };
        let Some(chosen) = pane.containers.get(container) else {
            return;
        };
        let mut events = backend.logs(LogRequest {
            pod: pane.pod.clone(),
            container: chosen.name.clone(),
            previous,
        });
        pane.choosing = None;
        pane.check = None;
        pane.reading = Some(Reading {
            container,
            previous,
            buffer: LogBuffer::default(),
            end: None,
            following: true,
            notice: None,
            width: Default::default(),
        });
        pane.scroll = UniformListScrollHandle::new();
        // Assigning drops the earlier task, which closes its stream.
        pane.task = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let applied = this.update(cx, |this, cx| {
                    if let Some(pane) = &mut this.logs {
                        pane.apply(event);
                    }
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// Asks which container of the Pod in the panel to open a terminal in.
    fn open_terminal(&mut self, _: &OpenTerminal, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(backend), Some(pod)) = (self.backend.clone(), self.panel_pod().cloned()) else {
            return;
        };
        let context = self
            .session
            .target()
            .map_or_else(String::new, |target| target.context.clone());
        self.pick_focus.focus(window, cx);
        cx.notify();
        if self.tabs.is_full() {
            let text = format!("{MAX_TERMINALS} terminals are open, the most there can be.");
            self.picking = Some(ContainerPick::refused(
                context,
                pod,
                text + " Close one first.",
            ));
            return;
        }
        let containers = backend.containers(pod.clone());
        let task = cx.spawn_in(window, async move |this, cx| {
            let found = containers.await;
            this.update_in(cx, |this, window, cx| {
                let Some(pick) = &mut this.picking else {
                    return;
                };
                pick.listed(found);
                // Not from under another terminal, which has the keys.
                if pick.is_only_one() && this.tabs.shown().is_none() {
                    this.start_terminal(0, window, cx);
                }
                cx.notify();
            })
            .ok();
        });
        self.picking = Some(ContainerPick::new(context, pod, task));
    }

    pub(crate) fn start_terminal(
        &mut self,
        container: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(backend), Some(pick)) = (self.backend.clone(), &self.picking) else {
            return;
        };
        let Some(request) = pick.request(container) else {
            return;
        };
        let context = pick.context.clone();
        let view = cx.new(|cx| TerminalView::new(context, request, backend, window, cx));
        let events = cx.subscribe_in(&view, window, Self::terminal_event);
        self.picking = None;
        self.panel_had_keys = true; // `t` was pressed there
        self.quitting = None;
        view.focus_handle(cx).focus(window, cx);
        self.tabs.add(view, events);
        cx.notify();
    }

    fn terminal_event(
        &mut self,
        view: &Entity<TerminalView>,
        event: &TerminalEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Closing shows the tab first, so this one's shell ended by itself. What
        // it said last has not been read, so it stays, and its tab says so.
        if self.tabs.shown() != Some(view) {
            return;
        }
        self.tabs.remove_shown();
        // There is room now.
        self.picking.take_if(|pick| pick.is_refusal);
        match event {
            TerminalEvent::Left => self.landing_focus.focus(window, cx),
            TerminalEvent::Closed => self.focus_resources(window, cx),
        }
        cx.notify();
    }

    /// Shows a tab, counted from Resources, which is 0, and gives it the keys.
    pub(crate) fn show_tab(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        let from_resources = self.tabs.shown().is_none();
        if !self.tabs.show(tab) {
            return;
        }
        self.quitting = None;
        if from_resources {
            if self.picker.take().is_some() {
                self.restore_picker_focus(window, cx);
            }
            // Right after a shell was left, nothing in Resources has them yet.
            if !self.landing_focus.is_focused(window) {
                // The question about a container was asked from the panel.
                self.panel_had_keys =
                    self.picking.is_some() || self.details_focus.is_focused(window);
            }
        }
        match self.tabs.shown() {
            Some(view) => view.focus_handle(cx).focus(window, cx),
            None => self.focus_resources(window, cx),
        }
        cx.notify();
    }

    /// Gives the keys back to what Resources shows.
    fn focus_resources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = if self.session.target().is_none() {
            &self.selector_focus
        } else if self.logs.is_some() {
            &self.logs_focus
        } else if self.picking.is_some() {
            &self.pick_focus
        } else if self.yaml.is_some() {
            &self.yaml_focus
        } else if self.panel_had_keys && self.session.detail().is_some() {
            &self.details_focus
        } else {
            &self.table_focus
        };
        focus.focus(window, cx);
        self.focus_yaml(window, cx);
    }

    /// A key while nothing has them. One still down does nothing; any other
    /// goes where it would have gone.
    fn landing_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if event.is_held {
            return;
        }
        self.focus_resources(window, cx);
        let keystroke = event.keystroke.clone();
        // Not from within the key it repeats.
        window.defer(cx, move |window, cx| {
            window.dispatch_keystroke(keystroke, cx);
        });
    }

    fn show_tab_action(&mut self, tab: &ShowTab, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tab(tab.0, window, cx);
    }

    fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tab(self.tabs.next(true), window, cx);
    }

    fn previous_tab(&mut self, _: &PreviousTab, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tab(self.tabs.next(false), window, cx);
    }

    /// Its cross. It is shown first, for the warning is there.
    pub(crate) fn close_tab(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tab(tab, window, cx);
        if let Some(view) = self.tabs.shown().cloned() {
            view.update(cx, |view, cx| view.close_click(window, cx));
        }
    }

    fn pick_step(&mut self, down: bool, cx: &mut Context<Self>) {
        if let Some(pick) = &mut self.picking {
            pick.highlight(Self::step(pick.highlighted(), pick.containers.len(), down));
            cx.notify();
        }
    }

    fn pick_up(&mut self, _: &PickUp, _: &mut Window, cx: &mut Context<Self>) {
        self.pick_step(false, cx);
    }

    fn pick_down(&mut self, _: &PickDown, _: &mut Window, cx: &mut Context<Self>) {
        self.pick_step(true, cx);
    }

    fn pick_confirm(&mut self, _: &PickConfirm, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(container) = self.picking.as_ref().and_then(ContainerPick::highlighted) {
            self.start_terminal(container, window, cx);
        }
    }

    pub(crate) fn pick_cancel(
        &mut self,
        _: &PickCancel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.picking = None;
        self.details_focus.focus(window, cx);
        cx.notify();
    }

    /// The terminal on screen.
    pub fn terminal(&self) -> Option<Entity<TerminalView>> {
        self.tabs.shown().cloned()
    }

    /// What the tabs say, and which is on screen.
    pub fn tabs(&self, cx: &App) -> (Vec<String>, usize) {
        self.tabs.summary(cx)
    }

    /// The containers to choose from and what is said about them, while choosing.
    pub fn picking(&self) -> Option<(Vec<String>, Option<String>)> {
        self.picking.as_ref().map(ContainerPick::summary)
    }

    pub(crate) fn log_rows(&self, range: Range<usize>) -> Vec<Div> {
        self.logs
            .as_ref()
            .map_or_else(Vec::new, |pane| pane.rows(range))
    }

    pub(crate) fn logs_close(
        &mut self,
        _: &LogsClose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.logs = None;
        self.details_focus.focus(window, cx);
        cx.notify();
    }

    fn logs_confirm(&mut self, _: &LogsConfirm, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(container) = self.logs.as_ref().and_then(|pane| pane.choosing) {
            self.read_log(container, false, cx);
        }
    }

    fn logs_step(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(pane) = &mut self.logs else {
            return;
        };
        match pane.choosing {
            Some(current) => {
                pane.choose(Self::step(Some(current), pane.containers.len(), down));
            }
            None => pane.scroll_lines(down, false),
        }
        cx.notify();
    }

    fn logs_up(&mut self, _: &LogsUp, _: &mut Window, cx: &mut Context<Self>) {
        self.logs_step(false, cx);
    }

    fn logs_down(&mut self, _: &LogsDown, _: &mut Window, cx: &mut Context<Self>) {
        self.logs_step(true, cx);
    }

    fn logs_page(&mut self, down: bool, cx: &mut Context<Self>) {
        if let Some(pane) = &mut self.logs {
            pane.scroll_lines(down, true);
            cx.notify();
        }
    }

    fn logs_page_up(&mut self, _: &LogsPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.logs_page(false, cx);
    }

    fn logs_page_down(&mut self, _: &LogsPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.logs_page(true, cx);
    }

    fn set_following(&mut self, follow: impl FnOnce(bool) -> bool, cx: &mut Context<Self>) {
        if let Some(reading) = self.logs.as_mut().and_then(|pane| pane.reading.as_mut()) {
            reading.following = follow(reading.following);
            cx.notify();
        }
    }

    fn logs_follow(&mut self, _: &LogsFollow, _: &mut Window, cx: &mut Context<Self>) {
        self.set_following(|following| !following, cx);
    }

    fn logs_end(&mut self, _: &LogsEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.set_following(|_| true, cx);
    }

    /// Scrolling back with the mouse holds the view, as Up does.
    pub(crate) fn log_wheel(&mut self, back: bool, cx: &mut Context<Self>) {
        if back {
            self.set_following(|_| false, cx);
        }
    }

    fn logs_sideways(&mut self, right: bool, cx: &mut Context<Self>) {
        if let Some(pane) = &self.logs {
            pane.scroll_sideways(right);
            cx.notify();
        }
    }

    fn logs_left(&mut self, _: &LogsLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.logs_sideways(false, cx);
    }

    fn logs_right(&mut self, _: &LogsRight, _: &mut Window, cx: &mut Context<Self>) {
        self.logs_sideways(true, cx);
    }

    pub fn log_scroll_offset(&self) -> Option<gpui_kit::Point<Pixels>> {
        self.logs.as_ref().map(LogPane::offset)
    }

    /// The previous run, or back to the current one.
    fn logs_previous(&mut self, _: &LogsPrevious, _: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = &mut self.logs else {
            return;
        };
        let Some(reading) = &mut pane.reading else {
            return;
        };
        let container = reading.container;
        if reading.previous {
            self.read_log(container, false, cx);
            return;
        }
        // The restart count rises after a stream has ended, so ask again.
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let containers = backend.containers(pane.pod.clone());
        pane.check = Some(cx.spawn(async move |this, cx| {
            let found = containers.await;
            this.update(cx, |this, cx| this.open_previous(container, found, cx))
                .ok();
        }));
    }

    fn open_previous(
        &mut self,
        container: usize,
        found: Result<Vec<Container>, LogEnd>,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = &mut self.logs else {
            return;
        };
        match found {
            Ok(found) => {
                pane.containers = found;
                if pane
                    .containers
                    .get(container)
                    .is_some_and(|c| c.restarts > 0)
                {
                    self.read_log(container, true, cx);
                } else if let Some(reading) = &mut pane.reading {
                    reading.notice = Some("This container has not restarted.".into());
                }
            }
            // The question failed, not the stream: that one ends by itself.
            Err(end) => {
                if let Some(reading) = &mut pane.reading {
                    let text = end_text(&end);
                    reading.notice = Some(match end {
                        // It stays up while lines arrive: say what failed.
                        LogEnd::Failed(_) => format!("Previous run not checked. {text}"),
                        _ => text,
                    });
                }
            }
        }
        cx.notify();
    }

    fn logs_containers(&mut self, _: &LogsContainers, _: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = &mut self.logs else {
            return;
        };
        if let Some(reading) = pane.reading.take() {
            pane.task = None; // close the stream
            pane.choose(Some(reading.container));
            // Restarts and waiting reasons change while a log is read. If this
            // fails the old ones stay: opening a log says what is wrong.
            pane.check = self.backend.as_ref().map(|backend| {
                let containers = backend.containers(pane.pod.clone());
                cx.spawn(async move |this, cx| {
                    let Ok(found) = containers.await else { return };
                    this.update(cx, |this, cx| {
                        if let Some(pane) = &mut this.logs {
                            pane.containers = found;
                            cx.notify();
                        }
                    })
                    .ok();
                })
            });
            cx.notify();
        }
    }

    fn logs_reopen(&mut self, _: &LogsReopen, _: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = &self.logs else {
            return;
        };
        match &pane.reading {
            Some(reading) => self.read_log(reading.container, reading.previous, cx),
            None if pane.failed.is_some() => self.list_containers(cx),
            None => {}
        }
    }

    pub fn yaml_summary(&self, cx: &App) -> Option<YamlSummary> {
        self.yaml.as_ref().map(|pane| pane.summary(cx))
    }

    /// Opens the YAML of the highlighted row, of any kind.
    fn row_yaml(&mut self, _: &OpenYaml, window: &mut Window, cx: &mut Context<Self>) {
        let object = self
            .highlighted_row()
            .and_then(|row| self.session.any_object_ref(row));
        self.open_yaml(object, false, window, cx);
    }

    /// Opens the YAML of the object in the details panel.
    fn details_yaml(&mut self, _: &OpenYaml, window: &mut Window, cx: &mut Context<Self>) {
        let object = self.session.detail().map(|detail| detail.source().clone());
        self.open_yaml(object, true, window, cx);
    }

    fn open_yaml(
        &mut self,
        object: Option<ObjectRef>,
        from_details: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(object), Some(target)) = (object, self.session.target()) else {
            return;
        };
        self.yaml = Some(YamlPane::new(target.context.clone(), object, from_details));
        self.read_yaml(window, cx);
    }

    fn read_yaml(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(backend), Some(pane)) = (self.backend.clone(), self.yaml.as_mut()) else {
            return;
        };
        pane.loading();
        self.yaml_focus.focus(window, cx);
        let manifest = backend.manifest(pane.object.clone());
        pane.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = manifest.await;
            this.update_in(cx, |this, window, cx| {
                if let Some(pane) = &mut this.yaml {
                    pane.loaded(result, window, cx);
                }
                this.focus_yaml(window, cx);
            })
            .ok();
        }));
        cx.notify();
    }

    /// Gives the keys to a new editor, unless they went elsewhere meanwhile.
    fn focus_yaml(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.yaml_focus.contains_focused(window, cx)
            && let Some(pane) = &self.yaml
            && pane.stage() != Stage::Review
            && let Some(editor) = pane.editor()
        {
            editor.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    /// Whether the YAML view lets go. If not, it now says why.
    pub(crate) fn may_leave(&mut self, how: Leave, cx: &mut Context<Self>) -> bool {
        cx.notify();
        self.yaml
            .as_mut()
            .is_none_or(|pane| pane.may_leave(how, cx))
    }

    /// Whether to quit. If not, a warning is now on screen, one for all tabs.
    fn may_quit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.quit_warning(cx).is_none() {
            self.quitting = None;
            // Only its own view is concerned, and on screen.
            return self.may_leave(Leave::Quit, cx);
        }
        cx.notify();
        *self.quitting.get_or_insert(false)
    }

    /// What quitting would end, unless the YAML view is all there is to it and
    /// can say so itself.
    pub fn quit_warning(&self, cx: &App) -> Option<String> {
        let sessions = self.tabs.sessions(cx);
        let draft = self.yaml.as_ref().is_some_and(|pane| pane.is_at_stake(cx));
        if sessions == 0 && (!draft || self.tabs.shown().is_none()) {
            return None;
        }
        let terminals = match sessions {
            0 => None,
            1 => Some(
                "1 terminal is open and its shell may keep running in the container".to_owned(),
            ),
            n => Some(format!(
                "{n} terminals are open and their shells may keep running in the containers"
            )),
        };
        let draft = draft.then(|| "the YAML view in Resources has a change".to_owned());
        let parts: Vec<_> = terminals.into_iter().chain(draft).collect();
        let text = parts.join(", and ");
        Some(format!(
            "Not quit yet: {text}. Cmd-Q or closing the window again quits all the same."
        ))
    }

    /// Whether [`Self::quit_warning`] is on screen.
    pub fn is_quitting(&self) -> bool {
        self.quitting.is_some()
    }

    pub(crate) fn let_go(&mut self, of: impl Fn(Leave) -> bool) {
        if let Some(let_go) = &mut self.quitting {
            *let_go |= of(Leave::Quit);
        }
        if let Some(pane) = &mut self.yaml {
            pane.let_go(of);
        }
    }

    pub(crate) fn cmd_up(&mut self, cx: &mut Context<Self>) {
        if let Some(let_go) = &mut self.quitting {
            *let_go = true;
        }
        if let Some(terminal) = self.tabs.shown() {
            terminal.update(cx, |terminal, _| terminal.cmd_up());
        }
        if let Some(pane) = &mut self.yaml {
            pane.cmd_up();
        }
    }

    pub(crate) fn draft_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(pane) = &mut self.yaml {
            pane.draft_changed();
        }
        cx.notify();
    }

    pub(crate) fn yaml_edit(&mut self, _: &YamlEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.yaml_focus.focus(window, cx);
        if let Some(pane) = &mut self.yaml {
            pane.edit(cx);
        }
        self.focus_yaml(window, cx);
    }

    pub(crate) fn yaml_review(
        &mut self,
        _: &YamlReview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(backend), Some(pane)) = (self.backend.clone(), self.yaml.as_mut()) else {
            return;
        };
        let Some((base, draft)) = pane.ask(cx) else {
            return;
        };
        // The editor is not drawn during a review.
        self.yaml_focus.focus(window, cx);
        let review = backend.dry_run(pane.object.clone(), base, draft);
        pane.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = review.await;
            this.update_in(cx, |this, window, cx| {
                if let Some(pane) = &mut this.yaml {
                    pane.reviewed(result, cx);
                }
                this.focus_yaml(window, cx);
            })
            .ok();
        }));
        cx.notify();
    }

    pub(crate) fn yaml_apply(
        &mut self,
        _: &YamlApply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(backend), Some(pane)) = (self.backend.clone(), self.yaml.as_mut()) else {
            return;
        };
        let Some((base, draft)) = pane.approve() else {
            return;
        };
        self.yaml_focus.focus(window, cx);
        let apply = backend.apply(pane.object.clone(), base, draft);
        pane.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = apply.await;
            this.update_in(cx, |this, window, cx| {
                if let Some(pane) = &mut this.yaml {
                    pane.applied(result, window, cx);
                }
                this.focus_yaml(window, cx);
            })
            .ok();
        }));
        cx.notify();
    }

    pub(crate) fn yaml_back(&mut self, _: &YamlBack, window: &mut Window, cx: &mut Context<Self>) {
        self.yaml_focus.focus(window, cx);
        if let Some(pane) = &mut self.yaml {
            pane.back(window, cx);
        }
        self.focus_yaml(window, cx);
    }

    fn yaml_continue(&mut self, _: &YamlContinue, window: &mut Window, cx: &mut Context<Self>) {
        self.continue_draft(window, cx);
    }

    pub(crate) fn continue_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.yaml_focus.focus(window, cx);
        if let Some(pane) = &mut self.yaml {
            pane.continue_draft();
        }
        self.focus_yaml(window, cx);
    }

    pub(crate) fn yaml_close(
        &mut self,
        _: &YamlClose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.may_leave(Leave::Close, cx) {
            return;
        }
        let Some(pane) = self.yaml.take() else {
            return;
        };
        if pane.from_details && self.session.detail().is_some() {
            self.details_focus.focus(window, cx);
        } else {
            self.table_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn yaml_reload(&mut self, _: &YamlReload, window: &mut Window, cx: &mut Context<Self>) {
        self.read_yaml(window, cx);
    }

    fn yaml_reveal(&mut self, _: &YamlReveal, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_yaml(window, cx);
    }

    pub(crate) fn reveal_yaml(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.yaml_focus.focus(window, cx);
        if let Some(pane) = &mut self.yaml {
            pane.reveal(window, cx);
        }
        self.focus_yaml(window, cx);
    }

    fn picker_up(&mut self, _: &PickerUp, window: &mut Window, cx: &mut Context<Self>) {
        self.handle_picker(PickerEvent::Up, window, cx);
    }

    fn picker_down(&mut self, _: &PickerDown, window: &mut Window, cx: &mut Context<Self>) {
        self.handle_picker(PickerEvent::Down, window, cx);
    }

    fn picker_confirm(&mut self, _: &PickerConfirm, window: &mut Window, cx: &mut Context<Self>) {
        self.handle_picker(PickerEvent::Enter, window, cx);
    }

    fn picker_cancel(&mut self, _: &PickerCancel, window: &mut Window, cx: &mut Context<Self>) {
        self.handle_picker(PickerEvent::Escape, window, cx);
    }

    fn retry_action(&mut self, _: &Retry, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.shown().is_none() && self.may_leave(Leave::Reconnect, cx) {
            self.retry(window, cx);
        }
    }

    fn switch_context_action(
        &mut self,
        _: &SwitchContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.shown().is_none() && self.may_leave(Leave::SwitchContext, cx) {
            self.switch_context(window, cx);
        }
    }

    fn selector_up(&mut self, _: &SelectorUp, _: &mut Window, cx: &mut Context<Self>) {
        self.highlight = self.highlight.map(|ix| ix.saturating_sub(1));
        self.scroll_selector();
        cx.notify();
    }

    fn selector_down(&mut self, _: &SelectorDown, _: &mut Window, cx: &mut Context<Self>) {
        let last = self.contexts.len().saturating_sub(1);
        self.highlight = self.highlight.map(|ix| (ix + 1).min(last));
        self.scroll_selector();
        cx.notify();
    }

    fn scroll_selector(&self) {
        if let Some(ix) = self.highlight {
            self.selector_scroll.scroll_to_item(ix);
        }
    }

    fn selector_confirm(
        &mut self,
        _: &SelectorConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.highlight {
            self.choose_context(ix, window, cx);
        }
    }

    fn render_picker(&self, ui: &PickerUi, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (background, border, active, hover, muted) = (
            theme.background,
            theme.border,
            theme.list_active,
            theme.list_hover,
            theme.muted_foreground,
        );
        // The list must end inside the window: what is above it (offset, query
        // line, padding) is subtracted from the height that is left.
        let room = (window.viewport_size().height - px(PICKER_TOP + PICKER_CHROME))
            .clamp(px(40.), px(320.));
        // Beside the sidebar when there is room; in a narrow window it moves
        // left and shrinks so its right edge stays on screen.
        let window_width = window.viewport_size().width;
        let width = px(PICKER_WIDTH).min(window_width - px(2. * PICKER_MARGIN));
        let left = px(PICKER_LEFT).min(window_width - width - px(PICKER_MARGIN));
        let highlighted = ui.picker.highlighted_index();
        if self.picker_room.replace(room) != room
            && let Some(ix) = highlighted
        {
            self.picker_scroll.scroll_to_item(ix);
        }
        let items = self.items();
        let shown = ui.picker.matches();
        let labels = suggestion_labels(&items, &shown);
        let rows = shown.iter().copied().enumerate().map(|(ix, resource)| {
            let api_version = if resource.group.is_empty() {
                resource.version.clone()
            } else {
                format!("{}/{}", resource.group, resource.version)
            };
            h_flex()
                .id(("suggestion", ix))
                .debug_selector(|| format!("suggestion-{ix}"))
                .gap_3()
                .px_3()
                .py_1()
                .overflow_hidden()
                .when(highlighted == Some(ix), |row| row.bg(active))
                .when(highlighted != Some(ix), |row| {
                    row.hover(|row| row.bg(hover))
                })
                // The label carries the group of an ambiguous kind and wraps;
                // the side columns give way, so a long group stays inside.
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .debug_selector(|| format!("suggestion-label-{ix}"))
                        .child(labels[ix].clone()),
                )
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(90.))
                        .truncate()
                        .text_color(muted)
                        .child(resource.short_names.join(",")),
                )
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(150.))
                        .truncate()
                        .debug_selector(|| format!("suggestion-api-{ix}"))
                        .text_color(muted)
                        .child(api_version),
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.click_suggestion(ix, window, cx)),
                )
        });
        v_flex()
            .key_context("Picker")
            .track_focus(&ui.focus)
            .debug_selector(|| "picker".into())
            // Clicks on padding or the empty state keep keys in the query.
            .on_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                if let Some(ui) = &this.picker {
                    // Stops the container's own focus-on-click from taking focus back.
                    window.prevent_default();
                    ui.input.update(cx, |input, cx| input.focus(window, cx));
                }
            }))
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                this.swallow_click = this.picker.is_some();
                this.dismiss_picker(window, cx)
            }))
            .on_action(cx.listener(Self::picker_up))
            .on_action(cx.listener(Self::picker_down))
            .on_action(cx.listener(Self::picker_confirm))
            .on_action(cx.listener(Self::picker_cancel))
            // The picker floats over the table; rows beneath must not take its clicks.
            .occlude()
            .absolute()
            .top(px(PICKER_TOP))
            .left(left)
            .w(width)
            .p_2()
            .gap_1()
            .bg(background)
            .border_1()
            .border_color(border)
            .rounded_md()
            .shadow_lg()
            .child(h_flex().gap_1().child(":").child(Input::new(&ui.input)))
            .when(highlighted.is_none(), |list| {
                list.child(
                    div()
                        .debug_selector(|| "picker-empty".into())
                        .px_3()
                        .py_1()
                        .text_color(muted)
                        .child(match catalog_note(&self.session) {
                            Some(note) => format!("No matching resource kinds. {note}"),
                            None => "No matching resource kinds".into(),
                        }),
                )
            })
            .child(
                v_flex()
                    .id("suggestions")
                    .debug_selector(|| "suggestions".into())
                    .max_h(room)
                    .overflow_y_scroll()
                    .track_scroll(&self.picker_scroll)
                    .children(rows),
            )
    }
}

impl Shell {
    /// One row per context. Choosing a row is the only way to connect.
    fn render_selector(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (border, hover, muted, active) = (
            theme.border,
            theme.list_hover,
            theme.muted_foreground,
            theme.list_active,
        );
        let highlighted = self.highlight;
        let rows = self.contexts.iter().enumerate().map(|(ix, entry)| {
            let badge = match entry.source {
                Source::Demo => "Demo",
                Source::Kubeconfig => "Kubeconfig",
            };
            h_flex()
                .id(("context", ix))
                .debug_selector(|| format!("context-{ix}"))
                .gap_3()
                .px_3()
                .py_2()
                .border_1()
                .border_color(border)
                .rounded_md()
                .when(highlighted == Some(ix), |row| row.bg(active))
                .when(highlighted != Some(ix), |row| {
                    row.hover(|row| row.bg(hover))
                })
                .child(
                    div()
                        .debug_selector(|| format!("context-name-{ix}"))
                        .flex_1()
                        .min_w_0()
                        .child(entry.name.clone()),
                )
                .child(div().flex_shrink_0().text_color(muted).child(badge))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(muted)
                        .child(entry.cluster.clone()),
                )
                .when(entry.current, |row| {
                    row.child(
                        div()
                            .debug_selector(|| format!("context-current-{ix}"))
                            .flex_shrink_0()
                            .text_color(muted)
                            .child("(current)"),
                    )
                })
                .on_click(
                    cx.listener(move |this, _, window, cx| this.choose_context(ix, window, cx)),
                )
        });
        v_flex()
            .key_context("ContextSelector")
            .track_focus(&self.selector_focus)
            .on_action(cx.listener(Self::selector_up))
            .on_action(cx.listener(Self::selector_down))
            .on_action(cx.listener(Self::selector_confirm))
            .debug_selector(|| "context-selector".into())
            .flex_1()
            .min_w_0()
            .h_full()
            .p_4()
            .gap_2()
            .child(div().text_color(muted).child("Choose a context to connect"))
            .children(self.notice.clone().map(|text| {
                div()
                    .debug_selector(|| "selector-notice".into())
                    .text_color(muted)
                    .child(text)
            }))
            .when(self.contexts.is_empty(), |list| {
                list.child(div().text_color(muted).child("No contexts available"))
            })
            .child(
                v_flex()
                    .id("contexts")
                    .debug_selector(|| "contexts".into())
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .overflow_y_scroll()
                    .track_scroll(&self.selector_scroll)
                    .children(rows),
            )
    }

    fn render_view(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (active, hover, muted, border) = (
            theme.list_active,
            theme.list_hover,
            theme.muted_foreground,
            theme.border,
        );
        let items = self.items();
        let selected = self.session.navigation().map(|nav| nav.selected.clone());
        let kind_labels = display_labels(&items);

        let sidebar = v_flex()
            .id("sidebar")
            .debug_selector(|| "sidebar".into())
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll)
            .w(px(220.))
            .h_full()
            .py_2()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(border)
            .children(items.iter().enumerate().map(|(ix, resource)| {
                let is_selected = selected
                    .as_ref()
                    .is_some_and(|kind| resource.same_kind(kind));
                let target = resource.clone();
                div()
                    .id(("kind", ix))
                    .px_3()
                    .py_1()
                    .when(is_selected, |row| row.bg(active))
                    // Hover would replace the active tint, so a click would look undone.
                    .when(!is_selected, |row| row.hover(|row| row.bg(hover)))
                    .debug_selector(|| format!("kind-{}", kind_labels[ix]))
                    .child(kind_labels[ix].clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !this.swallowed_click() {
                            this.select(target.clone(), cx);
                            // Choosing a kind moves to its list, also when the
                            // keys were on the panel.
                            this.table_focus.focus(window, cx);
                        }
                    }))
            }));

        let rows = self.rows();
        // Rows of the right kind are in once a list was read; a row that is not
        // among them is gone, and the request must not wait for it to return.
        // A disconnect before the first list has read nothing yet.
        let read = match self.session.list() {
            ListState::Ready(_) | ListState::WatchDenied { .. } => true,
            ListState::Disconnected { rows, .. } => !rows.is_empty(),
            _ => false,
        };
        if self.scroll_row.get() && read {
            if let Some(ix) = rows
                .iter()
                .position(|row| self.row_highlight.as_deref() == Some(row.key().as_ref()))
            {
                self.table_scroll
                    .scroll_to_item(ix, ScrollStrategy::Nearest);
            }
            self.scroll_row.set(false);
        }
        // An update can move the highlighted row. Follow it only when the user
        // could see it before, so a table they scrolled away stays put.
        let highlight_at = rows
            .iter()
            .position(|row| self.row_highlight.as_deref() == Some(row.key().as_ref()));
        let last = self
            .last_highlight
            .take()
            .filter(|(key, ..)| self.row_highlight.as_ref() == Some(key));
        if let (Some(ix), Some((_, was, Some(len)))) = (highlight_at, &last)
            && *was != ix
            && self.row_was_visible(*was, *len)
        {
            self.table_scroll
                .scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        self.last_highlight.set(match highlight_at {
            Some(ix) => self
                .row_highlight
                .clone()
                .map(|key| (key, ix, Some(rows.len()))),
            None => last.map(|(key, was, _)| (key, was, None)),
        });
        let origin = self.origin();
        let opens = self.opens_rows();
        let message = list_message(&self.session);
        let failed = matches!(self.session.catalog(), CatalogState::Failed(_))
            || matches!(self.session.list(), ListState::Failed(_));
        let banner = stale_banner(&self.session);
        let button =
            |id: &'static str, label: &'static str| outlined_button(id, label, border, hover);
        let table = v_flex()
            .debug_selector(|| "resource-table".into())
            .track_focus(&self.table_focus)
            .key_context("ResourceTable")
            .on_action(cx.listener(Self::table_up))
            .on_action(cx.listener(Self::table_down))
            .on_action(cx.listener(Self::table_confirm))
            .on_action(cx.listener(Self::row_yaml))
            .flex_1()
            .min_w(px(120.))
            .h_full()
            .child(
                div()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .text_color(muted)
                    .child("NAME"),
            )
            .children(banner.map(|text| {
                div()
                    .debug_selector(|| "stale-banner".into())
                    .px_3()
                    .py_1()
                    .text_color(muted)
                    .child(text)
            }))
            .children(catalog_note(&self.session).map(|text| {
                div()
                    .debug_selector(|| "catalog-note".into())
                    .px_3()
                    .py_1()
                    .text_color(muted)
                    .child(text)
            }))
            .children(message.map(|text| div().px_3().py_1().text_color(muted).child(text)))
            .when(failed, |table| {
                table.child(
                    h_flex()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .child(button("retry-button", "Retry").on_click(cx.listener(
                            |this, _, window, cx| {
                                if !this.swallowed_click() {
                                    this.retry(window, cx);
                                }
                            },
                        )))
                        .child(button("switch-context-button", "Switch context").on_click(
                            cx.listener(|this, _, window, cx| {
                                if !this.swallowed_click() {
                                    this.switch_context(window, cx);
                                }
                            }),
                        )),
                )
            })
            .child(
                uniform_list(
                    "rows",
                    rows.len(),
                    cx.processor(move |this, range, window, cx| {
                        let has_keys = this.table_focus.is_focused(window);
                        this.render_rows(range, origin, opens, has_keys, cx)
                    }),
                )
                .debug_selector(|| "rows".into())
                .flex_1()
                .min_h_0()
                .track_scroll(&self.table_scroll),
            );

        let has_keys = self.details_focus.is_focused(window);
        let details = view::panel(&self.session)
            .map(|panel| self.render_details(&panel, origin, has_keys, button, cx));
        h_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(sidebar)
            .child(table)
            .children(details)
    }

    /// The table rows in `range`. Each is one line, so all have one height.
    fn render_rows(
        &self,
        range: Range<usize>,
        origin: Option<Ticket>,
        opens: bool,
        has_keys: bool,
        cx: &mut Context<Self>,
    ) -> Vec<gpui_kit::Stateful<Div>> {
        let rows = self.rows();
        let end = range.end.min(rows.len());
        (range.start.min(end)..end)
            .map(|ix| {
                let row = &rows[ix];
                let name = row.name.clone();
                let key = row.key().into_owned();
                let text = if row.name.is_empty() {
                    "Incomplete: missing name".to_string()
                } else if opens && row.uid.is_empty() {
                    format!("{} (Incomplete: missing UID)", row.name)
                } else {
                    row.name.clone()
                };
                div()
                    .id(("row", ix))
                    .debug_selector(move || format!("row-{name}"))
                    .px_3()
                    .py_1()
                    .truncate()
                    // Room for the accent, so a highlight does not shift the text.
                    .border_l_2()
                    .when(self.row_highlight.as_deref() == Some(key.as_str()), |row| {
                        mark(row, has_keys, cx)
                    })
                    .when(
                        opens && !row.name.is_empty() && !row.uid.is_empty(),
                        |row| {
                            row.on_click(cx.listener(move |this, _, window, cx| {
                                if !this.swallowed_click() {
                                    this.open_row(origin, &key, window, cx);
                                }
                            }))
                        },
                    )
                    .child(text)
            })
            .collect()
    }

    /// The opened object: who it is, how we got here, and what it links to.
    fn render_details(
        &self,
        panel: &view::Panel,
        origin: Option<Ticket>,
        has_keys: bool,
        button: impl Fn(&'static str, &'static str) -> gpui_kit::Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let (hover, muted, border) = (theme.list_hover, theme.muted_foreground, theme.border);
        let snapshot = self.session.shown_detail();
        let highlighted = self.highlighted_link();
        // After Refresh, keep the highlighted link in view once its snapshot is shown.
        if self.scroll_link.get() && !matches!(self.session.detail(), Some(DetailState::Loading(_)))
        {
            if let Some(ix) = highlighted.and_then(|target| link_index(&panel.body, target)) {
                self.details_scroll.scroll_to_item(ix);
            }
            self.scroll_link.set(false);
        }
        let items = panel.body.iter().enumerate().map(|(ix, item)| match item {
            Item::Heading(text) => div()
                .px_3()
                .pt_2()
                .pb_1()
                .border_b_1()
                .border_color(border)
                .child(text.clone())
                .into_any_element(),
            Item::Note(text) => div()
                .pl_6()
                .pr_3()
                .py_1()
                .text_color(muted)
                .child(text.clone())
                .into_any_element(),
            Item::Link {
                target,
                label,
                evidence,
            } => {
                let (click_target, selector) = ((**target).clone(), format!("link-{label}"));
                div()
                    .id(("link", ix))
                    .debug_selector(move || selector.clone())
                    .pl_6()
                    .pr_3()
                    .py_1()
                    .gap_1()
                    .flex()
                    .flex_col()
                    .border_l_2()
                    .when(highlighted == Some(&**target), |link| {
                        mark(link, has_keys, cx)
                    })
                    .when(highlighted != Some(&**target), |link| {
                        link.hover(|link| link.bg(hover))
                    })
                    .child(div().child(label.clone()))
                    .child(div().text_color(muted).child(evidence.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !this.swallowed_click() {
                            this.open_link(origin, snapshot, click_target.clone(), window, cx);
                        }
                    }))
                    .into_any_element()
            }
        });
        v_flex()
            .key_context("Details")
            .track_focus(&self.details_focus)
            .on_action(cx.listener(Self::link_up))
            .on_action(cx.listener(Self::link_down))
            .on_action(cx.listener(Self::link_confirm))
            .on_action(cx.listener(Self::details_back))
            .on_action(cx.listener(Self::details_refresh))
            .on_action(cx.listener(Self::open_logs))
            .on_action(cx.listener(Self::open_terminal))
            .on_action(cx.listener(Self::details_yaml))
            .debug_selector(|| "details".into())
            .w(px(380.))
            // Gives way to a narrow window instead of running off it.
            .min_w_0()
            .h_full()
            .border_l_1()
            .border_color(border)
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .p_2()
                    .child(button("details-back", "Back").on_click(cx.listener(
                        move |this, _, window, cx| {
                            if !this.swallowed_click() {
                                this.go_back(origin, window, cx);
                            }
                        },
                    )))
                    .child(button("details-refresh", "Refresh").on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let (false, Some(origin)) = (this.swallowed_click(), origin) {
                                this.refresh_detail(origin, cx);
                            }
                        },
                    )))
                    .child(button("details-yaml", "YAML").on_click(cx.listener(
                        |this, _, window, cx| {
                            if !this.swallowed_click() {
                                this.details_yaml(&OpenYaml, window, cx);
                            }
                        },
                    )))
                    .children(self.panel_pod().map(|_| {
                        button("details-logs", "Logs").on_click(cx.listener(
                            |this, _, window, cx| {
                                if !this.swallowed_click() {
                                    this.open_logs(&OpenLogs, window, cx);
                                }
                            },
                        ))
                    }))
                    .children(self.panel_pod().map(|_| {
                        button("details-terminal", "Terminal").on_click(cx.listener(
                            |this, _, window, cx| {
                                if !this.swallowed_click() {
                                    this.open_terminal(&OpenTerminal, window, cx);
                                }
                            },
                        ))
                    })),
            )
            .child(
                v_flex()
                    .px_3()
                    .pb_1()
                    .children(panel.identity.iter().map(|(label, value)| {
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(100.))
                                    .flex_shrink_0()
                                    .text_color(muted)
                                    .child(*label),
                            )
                            .child(div().flex_1().min_w_0().child(value.clone()))
                    })),
            )
            .child(
                div()
                    .debug_selector(|| "details-trail".into())
                    .px_3()
                    .py_1()
                    .text_color(muted)
                    .child(panel.trail.clone()),
            )
            .when(
                matches!(self.session.detail(), Some(DetailState::Ready { .. })),
                |panel| {
                    panel.child(
                        div()
                            .debug_selector(|| "snapshot-note".into())
                            .px_3()
                            .pb_1()
                            .text_color(muted)
                            .child(SNAPSHOT_NOTE),
                    )
                },
            )
            .child(
                div()
                    .id("details-items")
                    .debug_selector(|| "details-items".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.details_scroll)
                    .children(items),
            )
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A panel that went away (sidebar click, new kind) must not keep the keys.
        if self.session.detail().is_none() && self.details_focus.is_focused(window) {
            self.table_focus.focus(window, cx);
        }
        let theme = cx.theme();
        let (background, foreground, border) = (theme.background, theme.foreground, theme.border);

        let picker = self
            .picker
            .as_ref()
            .map(|ui| self.render_picker(ui, window, cx));
        let terminal = self.tabs.shown().cloned();
        let on_terminal = terminal.is_some();
        let tabs = self.tabs.render(cx);
        let quitting = self.quitting.and_then(|_| self.quit_warning(cx));
        let main = if let Some(terminal) = terminal {
            div().size_full().child(terminal)
        } else if self.session.target().is_none() {
            self.render_selector(cx)
        } else if let Some(pane) = &self.logs {
            pane.render(window, cx)
                .key_context("Logs")
                .track_focus(&self.logs_focus)
                .on_action(cx.listener(Self::logs_close))
                .on_action(cx.listener(Self::logs_confirm))
                .on_action(cx.listener(Self::logs_up))
                .on_action(cx.listener(Self::logs_down))
                .on_action(cx.listener(Self::logs_containers))
                .on_action(cx.listener(Self::logs_reopen))
                .on_action(cx.listener(Self::logs_follow))
                .on_action(cx.listener(Self::logs_previous))
                .on_action(cx.listener(Self::logs_page_up))
                .on_action(cx.listener(Self::logs_page_down))
                .on_action(cx.listener(Self::logs_end))
                .on_action(cx.listener(Self::logs_left))
                .on_action(cx.listener(Self::logs_right))
        } else if let Some(pick) = &self.picking {
            pick.render(cx)
                .key_context("ContainerPick")
                .track_focus(&self.pick_focus)
                .on_action(cx.listener(Self::pick_up))
                .on_action(cx.listener(Self::pick_down))
                .on_action(cx.listener(Self::pick_confirm))
                .on_action(cx.listener(Self::pick_cancel))
        } else if let Some(pane) = &self.yaml {
            pane.render(cx)
                .key_context(match pane.stage() {
                    Stage::View => "Yaml",
                    Stage::Edit => "YamlDraft",
                    Stage::Review => "YamlReview",
                })
                .track_focus(&self.yaml_focus)
                .on_action(cx.listener(Self::yaml_close))
                .on_action(cx.listener(Self::yaml_reload))
                .on_action(cx.listener(Self::yaml_reveal))
                .on_action(cx.listener(Self::yaml_edit))
                .on_action(cx.listener(Self::yaml_review))
                .on_action(cx.listener(Self::yaml_back))
                .on_action(cx.listener(Self::yaml_continue))
                .on_action(cx.listener(Self::yaml_apply))
        } else {
            self.render_view(window, cx)
        };

        v_flex()
            .key_context("Shell")
            .on_action(cx.listener(Self::switch_context_action))
            .on_action(cx.listener(Self::retry_action))
            .on_action(cx.listener(Self::show_tab_action))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::previous_tab))
            .relative()
            .size_full()
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, _| {
                this.swallow_click = false; // each press starts clean
            }))
            .capture_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                if event.keystroke.key == "escape" {
                    this.let_go(|how| how == Leave::Back);
                }
            }))
            // macOS reports no key-up while Cmd is down.
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                if !event.modifiers.platform {
                    this.cmd_up(cx);
                }
            }))
            // Nor is a click in the menu told, but the pointer passes on its way.
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if !event.modifiers.platform {
                    this.cmd_up(cx);
                }
            }))
            .bg(background)
            .text_color(foreground)
            .children(tabs)
            .children(quitting.map(|warning| {
                div()
                    .debug_selector(|| "quit-warning".into())
                    .flex_none()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .child(warning)
            }))
            // A terminal names its own cluster, which may be another one.
            .when(!on_terminal, |shell| {
                shell.child(
                    div()
                        .flex_none()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(border)
                        .child(target_text(
                            "shell-target",
                            rems(5.),
                            status_line(&self.session),
                        )),
                )
            })
            .child(
                div()
                    .track_focus(&self.landing_focus)
                    .on_key_down(cx.listener(Self::landing_key))
                    .on_key_up(cx.listener(|this, event: &KeyUpEvent, window, cx| {
                        // The Enter of `exit`, or Ctrl-D. One typed before it
                        // may come up while that is still down.
                        if matches!(event.keystroke.key.as_str(), "enter" | "d") {
                            this.focus_resources(window, cx);
                        }
                    })),
            )
            .child(
                // Text inputs must stay outside this context so `:` reaches them.
                h_flex()
                    .key_context("ResourceView")
                    .on_action(cx.listener(Self::open_picker))
                    .flex_1()
                    .min_h_0()
                    .child(main),
            )
            // A sibling of ResourceView, so `:` typed in the query stays text.
            .children(picker)
    }
}
