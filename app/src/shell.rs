//! The main window view: one navigation state for every panel.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::{
    Action, Animation, AnimationExt as _, AnyElement, App, AppContext as _, Bounds, ClickEvent,
    Context, Div, Entity, FocusHandle, Focusable as _, FontWeight, InteractiveElement as _,
    IntoElement, KeyBinding, KeyDownEvent, KeyUpEvent, ModifiersChangedEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Rems, Render, ScrollHandle,
    ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled, Subscription, Task,
    UniformListScrollHandle, Window, WindowBackgroundAppearance, actions, canvas, div, point,
    prelude::FluentBuilder as _, px, relative, rgb, uniform_list,
};
use jiff::{Timestamp, ZonedDateTime};
use kybernetra::catalog::{Resource, suggestion_labels};
use kybernetra::cluster::{Access, Restriction, Revision};
use kybernetra::health::{Level, age};
use kybernetra::logs::{Container, LogBuffer, LogEnd, LogRequest};
use kybernetra::manifest::{ApplyError, DraftError};
use kybernetra::navigation::{Navigation, Scope};
use kybernetra::picker::{Event as PickerEvent, Picker};
use kybernetra::sections::Group;
use kybernetra::session::{
    Back, CatalogState, DetailState, DetailTicket, Failure, ListState, Row, Session, Skipped,
    Ticket, Trouble, WatchUpdate, Why,
};
use kybernetra::topology::{Kind, ObjectRef, Relation};
use kybernetra_cluster::policy::{Remedy, describe, refusal};
use kybernetra_cluster::settings::Store;
use kybernetra_cluster::{
    Backend, Connector, ContextEntry, ContextId, Discovery, Source, watch_together,
};

use crate::chrome::{self, list_state, place, surface};
use crate::context_menu::{self, ContextMenu, MenuSummary};
use crate::logs::{LogPane, LogSummary, Reading, end_text};
use crate::namespace_menu::{self, NamespaceMenu};
use crate::policy;
use crate::sidebar::{self, Groups, Line};
use crate::table::{self, Layout, ROW, cells, heading, layout, now};
use crate::table_tools::{
    ClearFilters, EscapeSearch, LeaveSearch, OpenCopyMenu, OpenSortMenu, OpenStatusMenu,
    SearchTable, TableTools,
};
use crate::tabs::{MAX_TERMINALS, Tabs};
use crate::terminal::{ContainerPick, TerminalEvent, TerminalView};
use crate::theme::{palette, selected};
use crate::topology::{self as view, Item, SNAPSHOT_NOTE, StateItem};
use crate::ui::{SMALL, TEXT, button, icon_button, keep_end, note, once, symbol};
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
        ListRefresh,
        SwitchContext,
        ChooseNamespace,
        ToggleKeyHints,
        SelectorUp,
        SelectorDown,
        SelectorConfirm,
        MenuUp,
        MenuDown,
        MenuConfirm,
        MenuToggle,
        MenuCancel,
        ListUp,
        ListDown,
        ListConfirm,
        DetailsBack,
        DetailsRefresh,
        DetailsClose,
        DetailsPageUp,
        DetailsPageDown,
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
        YamlApply,
        ChangePolicy,
        ChangeProduction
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
        KeyBinding::new("?", ToggleKeyHints, Some("Shell")),
        // There it is text, as in a terminal.
        KeyBinding::new("?", gpui_kit::NoAction, Some("Picker")),
        KeyBinding::new("?", gpui_kit::NoAction, Some("NamespaceMenu")),
        KeyBinding::new("?", gpui_kit::NoAction, Some("YamlDraft")),
        KeyBinding::new("?", gpui_kit::NoAction, Some("Yaml > SearchPanel")),
        KeyBinding::new("cmd-k", SwitchContext, Some("Shell")),
        KeyBinding::new("cmd-r", Retry, Some("Shell")),
        KeyBinding::new("cmd-l", ChangePolicy, Some("ResourceTable")),
        KeyBinding::new("cmd-l", ChangePolicy, Some("Details")),
        KeyBinding::new("cmd-l", ChangePolicy, Some("Yaml")),
        KeyBinding::new("cmd-l", ChangePolicy, Some("YamlDraft")),
        KeyBinding::new("cmd-l", ChangePolicy, Some("YamlDraft > Input")),
        KeyBinding::new("cmd-p", ChangeProduction, Some("ResourceTable")),
        KeyBinding::new("cmd-p", ChangeProduction, Some("Details")),
        // Cmd-Shift-[ and Cmd-Shift-], as macOS reports them.
        KeyBinding::new("cmd-{", PreviousTab, Some("Shell")),
        KeyBinding::new("cmd-}", NextTab, Some("Shell")),
        KeyBinding::new("up", SelectorUp, Some("ContextSelector")),
        KeyBinding::new("down", SelectorDown, Some("ContextSelector")),
        KeyBinding::new("enter", SelectorConfirm, Some("ContextSelector")),
        KeyBinding::new("up", MenuUp, Some("ContextMenu")),
        KeyBinding::new("down", MenuDown, Some("ContextMenu")),
        KeyBinding::new("enter", MenuConfirm, Some("ContextMenu")),
        KeyBinding::new("escape", MenuCancel, Some("ContextMenu")),
        KeyBinding::new("n", ChooseNamespace, Some("ResourceTable")),
        KeyBinding::new("n", ChooseNamespace, Some("Details")),
        KeyBinding::new("r", ListRefresh, Some("ResourceTable")),
        KeyBinding::new("up", MenuUp, Some("NamespaceMenu > Input")),
        KeyBinding::new("down", MenuDown, Some("NamespaceMenu > Input")),
        KeyBinding::new("enter", MenuConfirm, Some("NamespaceMenu > Input")),
        // No name of a namespace has a space in it.
        KeyBinding::new("space", MenuToggle, Some("NamespaceMenu > Input")),
        KeyBinding::new("escape", MenuCancel, Some("NamespaceMenu > Input")),
        KeyBinding::new("up", MenuUp, Some("TableMenu")),
        KeyBinding::new("down", MenuDown, Some("TableMenu")),
        KeyBinding::new("enter", MenuConfirm, Some("TableMenu")),
        KeyBinding::new("escape", MenuCancel, Some("TableMenu")),
        KeyBinding::new("/", SearchTable, Some("ResourceTable")),
        KeyBinding::new("f", OpenStatusMenu, Some("ResourceTable")),
        KeyBinding::new("s", OpenSortMenu, Some("ResourceTable")),
        KeyBinding::new("c", OpenCopyMenu, Some("ResourceTable")),
        KeyBinding::new("escape", ClearFilters, Some("ResourceTable")),
        KeyBinding::new(":", gpui_kit::NoAction, Some("TableSearch")),
        KeyBinding::new("?", gpui_kit::NoAction, Some("TableSearch")),
        KeyBinding::new("enter", LeaveSearch, Some("TableSearch > Input")),
        KeyBinding::new("escape", EscapeSearch, Some("TableSearch > Input")),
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
        KeyBinding::new("cmd-w", DetailsClose, Some("Details")),
        KeyBinding::new("pageup", DetailsPageUp, Some("Details")),
        KeyBinding::new("pagedown", DetailsPageDown, Some("Details")),
        KeyBinding::new("cmd-w", DetailsClose, Some("ResourceTable")),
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
        // Others have yet to answer, so nothing is known to be empty.
        (CatalogState::Ready(_), ListState::Partial { rows, .. })
            if rows.is_empty() && session.is_refreshing() =>
        {
            Some("Loading\u{2026}".into())
        }
        (CatalogState::Ready(_), ListState::Ready(rows) | ListState::WatchDenied { rows, .. })
            if rows.is_empty() =>
        {
            Some("No resources".into())
        }
        // With all of them in trouble, nothing is known to be empty.
        (CatalogState::Ready(_), ListState::Partial { rows, troubles })
            if rows.is_empty()
                && (session.navigation())
                    .is_some_and(|nav| troubles.len() < nav.scope.names().len()) =>
        {
            Some("No resources in the other namespaces".into())
        }
        (
            CatalogState::Ready(_),
            ListState::Ready(_)
            | ListState::Disconnected { .. }
            | ListState::WatchDenied { .. }
            | ListState::Partial { .. }
            | ListState::Ended { .. },
        ) => None,
        _ => Some("Loading\u{2026}".into()),
    }
}

/// The local time of `at`, in Unix seconds, with its date unless that is today's.
/// `now` has the time zone.
pub fn clock(at: i64, now: &ZonedDateTime) -> Option<String> {
    let at = Timestamp::from_second(at).ok()?;
    let at = at.to_zoned_datetime(now.time_zone().clone());
    let format = if at.date() == now.date() {
        "%H:%M"
    } else {
        "%Y-%m-%d %H:%M"
    };
    Some(at.strftime(format).to_string())
}

/// Shown while the rows are not being watched, with when their data last came. A
/// dropped watch mentions last known rows only when there are some: it can drop
/// before its first snapshot. `now` is asked only when there is a time to show.
pub fn stale_banner(session: &Session, now: impl FnOnce() -> ZonedDateTime) -> Option<String> {
    if let ListState::Partial { troubles, .. } = session.list() {
        return Some(partial_banner(session, troubles, &now()));
    }
    // While the list is read again, `r` does nothing and is not offered. In the panel
    // it reads the panel again, so the table is named.
    let again = if session.is_refreshing() {
        ""
    } else {
        " Press r in the table to retry."
    };
    let last = || {
        let last = session.received("").and_then(|at| clock(at, &now()));
        let last = last.map(|at| format!(" Last data received {at}."));
        last.unwrap_or_default()
    };
    match session.list() {
        ListState::Disconnected { rows, reason } if rows.is_empty() => Some(format!(
            "Disconnected: {reason}.{} Reconnecting\u{2026}",
            last()
        )),
        ListState::Disconnected { reason, .. } => Some(format!(
            "Disconnected: {reason}.{} Showing last known rows; reconnecting\u{2026}",
            last()
        )),
        ListState::WatchDenied { reason, .. } => Some(format!(
            "Live updates are off (access denied: {reason}).{}{again}",
            last()
        )),
        ListState::Ended { rows } => {
            let kept = if rows.is_empty() {
                "It was empty when last read."
            } else {
                "Showing last known rows."
            };
            Some(format!(
                "The list stopped answering.{} {kept}{again}",
                last()
            ))
        }
        _ => None,
    }
}

/// Names each namespace in trouble, those with the same one and the same time together.
fn partial_banner(session: &Session, troubles: &[Trouble], now: &ZonedDateTime) -> String {
    let mut parts: Vec<(String, Vec<&str>)> = Vec::new();
    for trouble in troubles {
        let last = session.received(&trouble.namespace);
        let last = last.and_then(|at| clock(at, now));
        let last = last.map(|at| format!(", last data {at}"));
        let what = match &trouble.why {
            // Its text names the one namespace, which would keep them apart.
            Why::Failed(Failure::Forbidden(_)) => "Access denied".into(),
            Why::Failed(Failure::Disconnected(reason)) => {
                let rows = if trouble.known {
                    ", last known rows"
                } else {
                    ""
                };
                let kept = last.as_deref().unwrap_or(rows);
                format!("Disconnected ({reason}){kept}, reconnecting\u{2026}")
            }
            Why::Failed(failure) => failure_message(failure),
            Why::NotWatched => {
                let kept = last.unwrap_or_default();
                format!("Live updates are off (access denied){kept}")
            }
            Why::Ended => {
                let kept = last.as_deref().unwrap_or(", last known rows");
                format!("Stopped answering{kept}")
            }
        };
        match parts.iter_mut().find(|(said, _)| *said == what) {
            Some((_, names)) => names.push(&trouble.namespace),
            None => parts.push((what, vec![&trouble.namespace])),
        }
    }
    let parts = parts.iter();
    let mut text = parts
        .map(|(what, names)| format!("{}: {what}", names.join(", ")))
        .collect::<Vec<_>>()
        .join("; ");
    let rejected = |t: &Trouble| matches!(t.why, Why::Failed(Failure::Unauthorized(_)));
    if troubles.iter().any(rejected) {
        // Only a new connection reads the credentials again.
        text += ". Reconnect (\u{2318}R) to retry.";
    } else if !session.is_refreshing() && troubles.iter().any(|trouble| !trouble.is_retried()) {
        text += ". Press r in the table to retry.";
    }
    text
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

/// The keys on screen, until they were there long enough to be read.
struct KeyHints {
    /// Fading out.
    leaving: bool,
    /// Tells one showing from the next, so that each fades in anew.
    showing: usize,
    /// Dropped with a showing, so that it cannot end a later one.
    _task: Task<()>,
}

/// Between two updates of a table read in several namespaces.
const SEVERAL_PAUSE: Duration = Duration::from_millis(100);
const HINTS_STAY: Duration = Duration::from_secs(5);
const HINTS_FADE_IN: Duration = Duration::from_millis(150);
const HINTS_FADE_OUT: Duration = Duration::from_millis(500);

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
    /// What the active connection may do, as last read.
    access: Access,
    /// Whether the cluster is marked as production, as last read.
    production: bool,
    /// The settings file, for the words shown when it cannot be used.
    store: Store,
    /// What the last policy change had to say.
    policy_notice: Option<String>,
    /// The revision a first press asked to turn read-only on under.
    policy_asked: Option<Revision>,
    /// The read or the policy change that is running.
    access_task: Option<Task<()>>,
    /// Looks at the access once a second while a draft is open.
    look_task: Option<Task<()>>,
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
    link_highlight: Option<(Relation, ObjectRef)>,
    /// Links followed to reach each earlier object, newest last.
    link_trail: Vec<(Relation, ObjectRef)>,
    /// Only the rows in view are built, so a large table stays cheap.
    table_scroll: UniformListScrollHandle,
    details_scroll: ScrollHandle,
    selector_scroll: ScrollHandle,
    picker_scroll: ScrollHandle,
    sidebar_scroll: ScrollHandle,
    /// The list height last drawn; a change (window resize) rescrolls to the highlight.
    picker_room: Cell<Pixels>,
    /// Set by the arrows and by Refresh: scroll the highlighted link into view
    /// when it is next drawn. After Refresh, items may have been added above it.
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
    /// Draws again each minute, for ages move without an update.
    _tick: Task<()>,
    /// No glass: a plain background instead.
    opaque: bool,
    context_menu: Option<ContextMenu>,
    /// Where what opens the menu was last drawn.
    menu_anchor: Rc<Cell<Bounds<Pixels>>>,
    namespace_menu: Option<NamespaceMenu>,
    namespace_anchor: Rc<Cell<Bounds<Pixels>>>,
    groups: Groups,
    /// The key of the Cmd shortcut that did something and may still be down, so
    /// that it does nothing more.
    held: Option<char>,
    /// The same for the Escape that closed the menu of contexts.
    escape_held: bool,
    key_hints: Option<KeyHints>,
    /// The key that asked for them is still down.
    ask_held: bool,
    /// The key that is down, and whether it was already when it was last heard of.
    down: Option<String>,
    repeats: bool,
    pub(crate) tools: TableTools,
    #[cfg(feature = "baseline")]
    pub(crate) baseline: crate::baseline::Probe,
}

/// What the picker's own query line, padding and border take besides the list,
/// and about how high one of its rows is.
const PICKER_CHROME: f32 = 54.;
const PICKER_ROW: f32 = 29.;
const PICKER_WIDTH: f32 = 440.;
const PICKER_MARGIN: f32 = 8.;

/// Paints a highlighted table row or link. Only the side that has the keys gets
/// the accent, so it is clear where Enter and Escape act.
pub(crate) fn mark<E: Styled>(row: E, has_keys: bool, cx: &App) -> E {
    let theme = cx.theme();
    if has_keys {
        row.bg(selected(cx)).border_color(theme.list_active_border)
    } else {
        row.bg(theme.muted)
    }
}

/// Something the cluster reported: a symbol, a title, and the lines under it.
fn entry(
    kind: &str,
    name: &str,
    level: Level,
    title: String,
    lines: Vec<view::Line>,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .debug_selector(|| format!("{kind}-{name}"))
        .items_start()
        .gap(px(6.))
        .px(px(14.))
        .py_1()
        .child(div().flex_none().pt(px(5.)).child(symbol(level, cx)))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .debug_selector(|| format!("{kind}-title-{name}"))
                        .child(title),
                )
                .children(lines.into_iter().enumerate().map(|(ix, line)| {
                    let line_of = div().text_size(px(12.));
                    match line {
                        view::Line::Facts(text) => line_of
                            .debug_selector(|| format!("{kind}-line-{ix}-{name}"))
                            .text_color(muted)
                            .child(text),
                        view::Line::Message(text) => line_of
                            .debug_selector(|| format!("{kind}-message-{name}"))
                            .child(text),
                    }
                })),
        )
        .into_any_element()
}

/// Where `target` sits among the panel's items.
fn link_index(body: &[Item], target: &(Relation, ObjectRef)) -> Option<usize> {
    body.iter().position(
        |i| matches!(i, Item::Link { relation, target: t, .. } if (*relation, &**t) == (target.0, &target.1)),
    )
}

impl Shell {
    /// Starts at the context selector. Nothing connects until one is chosen.
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        contexts: Vec<ContextEntry>,
        connector: Arc<dyn Connector>,
        store: Store,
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
            let escape = event.keystroke.key == "escape";
            let asks = event.keystroke.key == "?" || event.keystroke.key == "/";
            let held = shell.update(cx, |shell, cx| {
                if escape {
                    shell.clear_policy_asked(cx);
                }
                if shell.quitting.take().is_some() {
                    cx.notify();
                }
                shell.held = None; // Cmd is up
                shell.repeats = shell.down.as_ref() == Some(&event.keystroke.key);
                shell.down = Some(event.keystroke.key.clone());
                shell.escape_held &= escape;
                shell.ask_held &= asks;
                shell.escape_held
            });
            if held.unwrap_or(false) {
                cx.stop_propagation(); // or it would go on to close what is behind
            }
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
        let opaque = chrome::reduce_transparency();
        set_background(opaque, window);
        // The setting has no event of its own, but changing it takes going to
        // another app and back.
        cx.observe_window_activation(window, |shell, window, cx| {
            // Whatever was held may have come up elsewhere.
            (shell.held, shell.escape_held, shell.ask_held) = (None, false, false);
            shell.down = None;
            if window.is_window_active() {
                shell.set_opaque(chrome::reduce_transparency(), window, cx);
            }
        })
        .detach();
        let tick = cx.spawn(async move |shell, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(60))
                    .await;
                if shell.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        Shell {
            session: Session::default(),
            highlight: (!contexts.is_empty()).then_some(0),
            contexts,
            connector,
            selected: None,
            backend: None,
            access: Access::Checking,
            production: false,
            store,
            policy_notice: None,
            policy_asked: None,
            access_task: None,
            look_task: None,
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
            link_trail: Vec::new(),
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
            _tick: tick,
            opaque,
            context_menu: None,
            menu_anchor: Rc::default(),
            namespace_menu: None,
            namespace_anchor: Rc::default(),
            groups: Groups::default(),
            held: None,
            escape_held: false,
            key_hints: None,
            ask_held: false,
            down: None,
            repeats: false,
            tools: TableTools::new(window, cx),
            #[cfg(feature = "baseline")]
            baseline: Default::default(),
        }
    }

    /// Shows `text` above the contexts, for something the user would otherwise
    /// only find on stderr.
    pub fn with_notice(mut self, text: impl Into<String>) -> Self {
        self.notice = Some(text.into());
        self
    }

    /// What the active connection may do, as last read.
    pub fn access(&self) -> &Access {
        &self.access
    }

    /// Whether the cluster is marked as production, as last read.
    pub fn production(&self) -> bool {
        self.production
    }

    /// What the sidebar says about the active connection's access.
    pub fn policy_text(&self) -> String {
        policy::words(&self.access, &self.store)
    }

    /// What the last policy change had to say.
    pub fn policy_notice(&self) -> Option<&str> {
        self.policy_notice.as_deref()
    }

    /// Puts a plain background in the place of the glass, or takes it away.
    pub fn set_opaque(&mut self, opaque: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.opaque != opaque {
            self.opaque = opaque;
            set_background(opaque, window);
            cx.notify();
        }
    }

    /// Shows the keys of the view for a while, or lets them go early.
    pub(crate) fn toggle_key_hints(&mut self, cx: &mut Context<Self>) {
        let showing = self.key_hints.as_ref().map_or(0, |hints| hints.showing);
        let leaving = self.key_hints.as_ref().is_some_and(|hints| !hints.leaving);
        let task = cx.spawn(async move |this, cx| {
            let clock = cx.background_executor().clone();
            if !leaving {
                clock.timer(HINTS_STAY).await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(hints) = &mut this.key_hints {
                        hints.leaving = true;
                    }
                    cx.notify();
                });
            }
            clock.timer(HINTS_FADE_OUT).await;
            let _ = this.update(cx, |this, cx| {
                this.key_hints = None;
                cx.notify();
            });
        });
        self.key_hints = Some(KeyHints {
            leaving,
            showing: showing + usize::from(!leaving),
            _task: task,
        });
        cx.notify();
    }

    fn toggle_key_hints_action(
        &mut self,
        _: &ToggleKeyHints,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !std::mem::replace(&mut self.ask_held, true) {
            self.toggle_key_hints(cx);
        }
    }

    /// Whether the key an action came from was down before, perhaps in another view.
    pub(crate) fn key_repeats(&self) -> bool {
        self.repeats
    }

    pub(crate) fn asks_for_keys(&self) -> bool {
        self.ask_held
    }

    /// Whether the keys on screen are on their way out.
    pub fn key_hints_leave(&self) -> bool {
        self.key_hints.as_ref().is_some_and(|hints| hints.leaving)
    }

    /// What can be pressed in the view on screen, and what it does.
    pub fn key_bar(&self, window: &Window, cx: &App) -> Vec<(&'static str, &'static str)> {
        const MOVE: (&str, &str) = ("\u{2191}\u{2193}", "Move");
        const SCROLL: (&str, &str) = ("\u{2191}\u{2193}", "Scroll");
        const ENTER: &str = "\u{21b5}";
        const CANCEL: (&str, &str) = ("esc", "Cancel");
        const CLOSE: (&str, &str) = ("\u{2318}W", "Close");
        const NAMESPACE: (&str, &str) = ("n", "Namespace");
        const CHOOSE: [(&str, &str); 3] = [MOVE, (ENTER, "Choose"), CANCEL];
        let policy_key = describe(&self.access)
            .remedy
            .map(|remedy| ("\u{2318}L", remedy.label()));
        let production_key = (self.backend.is_some()
            && !matches!(self.access, Access::Restricted(Restriction::Build)))
        .then_some(("\u{2318}P", Remedy::SetProduction(!self.production).label()));
        if let Some(terminal) = self.tabs.shown() {
            let terminal = terminal.read(cx);
            let mut keys = vec![("\u{2318}C", "Copy")];
            if terminal.is_open() {
                keys.push(("\u{2318}V", "Paste"));
            }
            if terminal.has_ended() {
                keys.push((ENTER, "New session"));
            }
            keys.extend([
                ("\u{2318}\u{2191}\u{2193}", "Scroll"),
                CLOSE,
                ("\u{2318}1", "Resources"),
            ]);
            if self.tabs.count() > 1 {
                keys.push(("\u{2318}\u{21e7}[ ]", "Other tabs"));
            }
            return keys;
        }
        if self.session.target().is_none() {
            return vec![MOVE, (ENTER, "Connect"), ("\u{2318}Q", "Quit")];
        }
        if self.context_menu.is_some() {
            return vec![MOVE, (ENTER, "Connect"), CANCEL];
        }
        if self.namespace_menu.is_some() {
            return vec![MOVE, ("space", "Tick"), (ENTER, "Choose"), CANCEL];
        }
        if self.tools.menu.is_some() {
            return CHOOSE.into();
        }
        if self.picker.is_some() {
            return vec![MOVE, (ENTER, "Open"), CANCEL];
        }
        let mut keys = Vec::new();
        if let Some(pane) = &self.logs {
            if pane.choosing.is_some() {
                return CHOOSE.into();
            }
            if pane.reading.is_some() {
                keys.extend([
                    SCROLL,
                    ("\u{21de}\u{21df}", "Page"),
                    ("\u{2190}\u{2192}", "Sideways"),
                    ("End", "Latest"),
                    ("f", "Follow"),
                    ("p", "Previous run"),
                    ("c", "Container"),
                    ("r", "Reopen"),
                ]);
            } else if pane.failed.is_some() {
                keys.push(("r", "Try again"));
            }
            keys.push(("esc", "Close"));
        } else if let Some(pick) = &self.picking {
            return match pick.highlighted() {
                Some(_) => CHOOSE.into(),
                None => vec![CANCEL],
            };
        } else if let Some(pane) = &self.yaml {
            keys = pane.keys(&self.access);
            if pane.stage() != Stage::Review {
                keys.extend(policy_key);
            }
        } else if self.details_focus.contains_focused(window, cx) {
            if !self.current_links().is_empty() {
                keys.push(MOVE);
            }
            if self.highlighted_link().is_some() {
                keys.push((ENTER, "Follow"));
            }
            if self.details_scroll.max_offset().y > px(0.) {
                keys.push(("\u{21de}\u{21df}", "Scroll"));
            }
            if self.panel_pod().is_some() {
                keys.push(("l", "Logs"));
                if matches!(self.access, Access::Writable(_)) {
                    keys.push(("t", "Terminal"));
                }
            }
            keys.extend([
                ("y", "YAML"),
                ("r", "Refresh"),
                ("esc", "Back"),
                CLOSE,
                ("\u{21e5}", "Table"),
                (":", "Go to kind"),
            ]);
            keys.extend(self.has_namespaces().then_some(NAMESPACE));
            keys.extend(policy_key);
            keys.extend(production_key);
        } else if self.search_input().focus_handle(cx).is_focused(window) {
            let filtered = self.table_view().is_filtered();
            let escape = if filtered { "Clear filters" } else { "Table" };
            keys.extend([(ENTER, "Table"), ("esc", escape)]);
        } else {
            if !self.table_view().is_empty() {
                keys.push(MOVE);
            }
            let row = self.highlighted_row();
            if row.is_some_and(|row| self.can_open(row)) {
                keys.push((ENTER, "Open"));
            }
            if row.is_some_and(|row| self.session.any_object_ref(row).is_some()) {
                keys.push(("y", "YAML"));
            }
            if self.session.navigation().is_some() {
                keys.push(("/", "Search"));
                if self.table_view().is_filtered() {
                    keys.push(("esc", "Clear filters"));
                }
                keys.extend(self.has_status().then_some(("f", self.filter_title())));
                keys.push(("s", "Sort"));
                keys.extend(row.map(|_| ("c", "Copy")));
                let reading = self.session.is_refreshing()
                    || matches!(self.session.list(), ListState::Loading);
                keys.extend((!reading).then_some(("r", "Refresh")));
            }
            if self.session.detail().is_some() {
                keys.extend([("\u{21e5}", "Details"), ("\u{2318}W", "Close details")]);
            }
            if self.session.navigation().is_some() {
                keys.push((":", "Go to kind"));
            }
            keys.extend(self.has_namespaces().then_some(NAMESPACE));
            keys.extend(policy_key);
            keys.extend(production_key);
        }
        // Whatever Resources shows.
        keys.extend([("\u{2318}K", "Switch context"), ("\u{2318}R", "Reconnect")]);
        if self.tabs.count() > 0 {
            keys.push(("\u{2318}2\u{2013}9", "Terminals"));
        }
        keys
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    #[cfg(feature = "baseline")]
    pub fn baseline(&self) -> &crate::baseline::Probe {
        &self.baseline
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
        self.reset_tools(cx);
        self.highlight = Some(index);
        self.connect(entry, ticket, window, cx);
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
            || self.context_menu.is_some()
            || self.namespace_menu.is_some()
            || self.tools.menu.is_some()
            || self.logs.is_some()
            || self.yaml.is_some()
            || self.picking.is_some();
        self.connect(entry, ticket, window, cx);
        if lost_focus {
            self.table_focus.focus(window, cx);
        }
    }

    /// Which entry is in use, by identity: two may share a name.
    fn context_in_use(&self) -> Option<usize> {
        let id = self.selected.as_ref()?;
        self.contexts.iter().position(|entry| entry.id() == *id)
    }

    /// Opens the menu of contexts. Nothing changes until one is chosen there.
    pub fn open_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.target().is_none() || self.tabs.shown().is_some() {
            return;
        }
        if self.picker.take().is_some() {
            self.restore_picker_focus(window, cx);
        }
        self.close_namespace_menu(window, cx);
        self.close_tool(window, cx);
        let from = window.focused(cx);
        let focus = cx.focus_handle();
        let focus_out = cx.on_focus_out(&focus, window, |_, _, window, cx| {
            // As for the picker: another app in front is no reason to close.
            if window.is_window_active() {
                cx.defer_in(window, |this, window, cx| {
                    this.close_context_menu(window, cx)
                });
            }
        });
        focus.focus(window, cx);
        let highlight = self.context_in_use().unwrap_or(0);
        let scroll = ScrollHandle::new();
        scroll.scroll_to_item(highlight);
        self.context_menu = Some(ContextMenu {
            highlight,
            focus,
            scroll,
            from,
            asked: None,
            _focus_out: focus_out,
        });
        cx.notify();
    }

    pub fn context_menu(&self) -> Option<MenuSummary> {
        self.context_menu.as_ref().map(|menu| MenuSummary {
            highlight: menu.highlight,
            warning: self.menu_warning(),
        })
    }

    fn menu_warning(&self) -> Option<String> {
        self.context_menu.as_ref()?.asked?;
        self.yaml.as_ref()?.switch_warning()
    }

    /// Closes the menu with nothing chosen, and a draft is as safe as before.
    pub(crate) fn close_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        if menu.asked.is_some()
            && let Some(pane) = &mut self.yaml
        {
            pane.stay();
        }
        // Unless something else was given the keys meanwhile.
        if menu.focus.is_focused(window) {
            let has_view = self.logs.is_some() || self.picking.is_some() || self.yaml.is_some();
            match menu.from.filter(|_| !has_view) {
                Some(from) => from.focus(window, cx),
                None => self.focus_resources(window, cx),
            }
        }
        cx.notify();
    }

    /// Whether the kind on screen is one of a namespace.
    fn has_namespaces(&self) -> bool {
        let nav = self.session.navigation();
        nav.is_some_and(|nav| nav.selected.namespaced)
    }

    /// Opens the menu of namespaces and reads them for as long as it is open.
    pub fn open_namespace_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(nav) = self
            .session
            .navigation()
            .filter(|nav| nav.selected.namespaced)
        else {
            return;
        };
        if self.namespace_menu.is_some()
            || self.context_menu.is_some()
            || self.picker.is_some()
            || self.logs.is_some()
            || self.yaml.is_some()
            || self.picking.is_some()
            || self.tabs.shown().is_some()
        {
            return;
        }
        let current = nav.scope.clone();
        let ticked = current.names();
        // The kubeconfig may name another one since the contexts were listed.
        let own = self
            .backend
            .as_ref()
            .and_then(|backend| backend.namespace());
        let own = own.or_else(|| Some(self.contexts[self.context_in_use()?].namespace.clone()));
        let mut known = Vec::from_iter(ticked.clone());
        known.extend(own.filter(|own| !ticked.contains(own)));
        let first = ticked.first().cloned();
        let kind = self
            .items()
            .iter()
            .find(|kind| kind.is_namespace())
            .cloned();
        let updates = kind.zip(self.backend.clone());
        let updates = updates.map(|(kind, backend)| backend.watch(&kind, None));
        let trouble = updates
            .is_none()
            .then(|| "The cluster does not list its namespaces".into());
        let task = updates.map(|mut updates| {
            cx.spawn(async move |this, cx| {
                while let Some(update) = updates.next().await {
                    let shown = this.update(cx, |this, cx| {
                        if let Some(menu) = &mut this.namespace_menu {
                            menu.update(update, cx);
                            cx.notify();
                        }
                    });
                    if shown.is_err() {
                        break;
                    }
                }
            })
        });
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search namespaces"));
        let query_changes = cx.subscribe(&input, |this, _, event, cx| {
            if let (InputEvent::Change, Some(menu)) = (event, &mut this.namespace_menu) {
                menu.moved = false;
                menu.refresh(None, cx);
                cx.notify();
            }
        });
        let from = window.focused(cx);
        let focus = cx.focus_handle();
        let focus_out = cx.on_focus_out(&focus, window, |_, _, window, cx| {
            // As for the picker: another app in front is no reason to close.
            if window.is_window_active() {
                cx.defer_in(window, |this, window, cx| {
                    this.close_namespace_menu(window, cx)
                });
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        let mut menu = NamespaceMenu {
            input,
            focus,
            scroll: UniformListScrollHandle::new(),
            from,
            current,
            ticked,
            touched: false,
            known,
            listed: None,
            trouble,
            choices: Vec::new(),
            highlight: 0,
            moved: false,
            _task: task,
            _query_changes: query_changes,
            _focus_out: focus_out,
        };
        menu.refresh(Some(first), cx);
        self.namespace_menu = Some(menu);
        cx.notify();
    }

    /// What the menu of namespaces offers, `None` for all of them, and which of
    /// them Enter would choose.
    pub fn namespace_menu(&self) -> Option<(&[Option<String>], usize)> {
        let menu = self.namespace_menu.as_ref()?;
        Some((&menu.choices, menu.highlight))
    }

    /// The names ticked in the menu of namespaces.
    pub fn ticked_namespaces(&self) -> Option<&BTreeSet<String>> {
        self.namespace_menu.as_ref().map(|menu| &menu.ticked)
    }

    pub(crate) fn namespace_rows(
        &self,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<gpui_kit::Stateful<Div>> {
        let menu = self.namespace_menu.as_ref();
        menu.map_or_else(Vec::new, |menu| menu.rows(range, cx))
    }

    pub(crate) fn focus_namespace_query(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = &self.namespace_menu {
            menu.input.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    pub(crate) fn close_namespace_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.namespace_menu.take() else {
            return;
        };
        // Unless something else was given the keys meanwhile.
        if menu.input.focus_handle(cx).is_focused(window) {
            match menu.from {
                Some(from) => from.focus(window, cx),
                None => self.focus_resources(window, cx),
            }
        }
        cx.notify();
    }

    /// Shows the kind on screen in `scope`.
    pub fn choose_scope(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        self.close_namespace_menu(window, cx);
        let changed = self
            .session
            .navigation()
            .is_some_and(|nav| nav.scope != scope);
        let origin = self.origin();
        let ticket = origin.and_then(|origin| self.session.choose_scope(origin, scope));
        if ticket.is_some() {
            self.finish_selection(ticket, changed, cx);
            self.table_focus.focus(window, cx);
        }
    }

    fn choose_namespace_action(
        &mut self,
        _: &ChooseNamespace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_namespace_menu(window, cx);
    }

    fn menu_step(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.step_tool(down, cx) {
            return;
        }
        if let Some(menu) = &mut self.namespace_menu {
            if let Some(to) = Self::step(Some(menu.highlight), menu.choices.len(), down) {
                menu.highlight = to;
                menu.moved = true;
                menu.show_highlight();
            }
            return cx.notify();
        }
        let count = self.contexts.len();
        let Some(menu) = &mut self.context_menu else {
            return;
        };
        if let Some(to) = Self::step(Some(menu.highlight), count, down) {
            menu.highlight = to;
            menu.scroll.scroll_to_item(to);
        }
        if menu.asked.take().is_some()
            && let Some(pane) = &mut self.yaml
        {
            pane.stay();
        }
        cx.notify();
    }

    pub(crate) fn menu_up(&mut self, _: &MenuUp, _: &mut Window, cx: &mut Context<Self>) {
        self.menu_step(false, cx);
    }

    pub(crate) fn menu_down(&mut self, _: &MenuDown, _: &mut Window, cx: &mut Context<Self>) {
        self.menu_step(true, cx);
    }

    pub(crate) fn menu_confirm(
        &mut self,
        _: &MenuConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(menu) = &self.tools.menu {
            self.choose_tool(menu.highlight, window, cx);
        } else if let Some(menu) = &self.namespace_menu {
            if let Some(scope) = menu.confirmed(cx) {
                self.choose_scope(scope, window, cx);
            }
        } else if let Some(menu) = &self.context_menu {
            self.choose_from_menu(menu.highlight, window, cx);
        }
    }

    pub(crate) fn menu_toggle(&mut self, _: &MenuToggle, _: &mut Window, cx: &mut Context<Self>) {
        // All namespaces have no box: Space there must not cost the ticks.
        let choice = self.namespace_menu.as_ref().and_then(|m| m.highlighted());
        if let Some(name) = choice.flatten() {
            self.tick_namespace(name, cx);
        }
    }

    pub(crate) fn tick_namespace(&mut self, name: String, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.namespace_menu {
            menu.toggle(name, cx);
            cx.notify();
        }
    }

    pub(crate) fn menu_cancel(
        &mut self,
        _: &MenuCancel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.escape_held = true;
        self.close_tool(window, cx);
        self.close_namespace_menu(window, cx);
        self.close_context_menu(window, cx);
    }

    pub(crate) fn click_context(
        &mut self,
        ix: usize,
        click: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The rest of a double click has not read what the first one brought up.
        if click.click_count() > 1 && self.menu_warning().is_some() {
            return;
        }
        // A click holds nothing down, neither now nor after its warning.
        self.let_go(|how| how == Leave::SwitchContext);
        self.choose_from_menu(ix, window, cx);
        self.let_go(|how| how == Leave::SwitchContext);
    }

    fn choose_from_menu(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.context_in_use() == Some(ix) {
            return self.close_context_menu(window, cx);
        }
        let Some(menu) = &mut self.context_menu else {
            return;
        };
        menu.highlight = ix;
        // A warning about one context is no leave to choose another.
        if menu.asked.replace(ix) != Some(ix)
            && let Some(pane) = &mut self.yaml
        {
            pane.stay();
        }
        if self.may_leave(Leave::SwitchContext, cx) {
            self.choose_context(ix, window, cx);
        }
    }

    pub(crate) fn toggle_group(&mut self, group: &Group, cx: &mut Context<Self>) {
        self.groups.toggle(group);
        cx.notify();
    }

    /// Shows the kind on screen in the sidebar, wherever it was chosen.
    fn reveal_kind(&mut self) {
        let Some(chosen) = self.session.navigation().map(|nav| nav.selected.clone()) else {
            return;
        };
        self.groups.open(Group::of(&chosen));
        let items = self.items();
        let lines = sidebar::lines(&items, &self.groups, Some(&chosen));
        let at = lines
            .iter()
            .position(|line| matches!(line, Line::Kind(ix, _) if items[*ix].same_kind(&chosen)));
        if let Some(at) = at {
            self.sidebar_scroll.scroll_to_item(at);
        }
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
        self.access = Access::Checking;
        self.production = false;
        self.policy_notice = None;
        self.policy_asked = None;
        self.access_task = None;
        self.look_task = None;
        self.picker = None;
        self.context_menu = None;
        self.namespace_menu = None;
        self.tools.menu = None;
        self.clear_highlights();
    }

    fn clear_highlights(&mut self) {
        self.row_highlight = None;
        self.link_highlight = None;
        self.link_trail.clear();
        self.picker_return = None;
    }

    /// Cancels what ran for any earlier choice, then connects and discovers.
    fn connect(
        &mut self,
        entry: ContextEntry,
        ticket: Ticket,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.release_context();

        #[cfg(feature = "baseline")]
        self.baseline.connects();
        let connector = self.connector.clone();
        let store = self.store.clone();
        self.catalog_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result: Result<Discovery, Failure> = match connector.connect(&entry, store).await {
                Ok(backend) => {
                    let kept = backend.clone();
                    let namespace = backend.namespace();
                    if this
                        .update_in(cx, |this, window, cx| {
                            this.backend = Some(kept);
                            this.read_access(window, cx);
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

    /// Keeps the production mark as last read, notifying when it differs.
    fn set_production(&mut self, production: bool, cx: &mut Context<Self>) {
        if self.production != production {
            self.production = production;
            cx.notify();
        }
    }

    /// The one place for an access that was read or set.
    pub(crate) fn set_access(
        &mut self,
        access: Access,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = matches!(
            (&self.access, &access),
            (Access::Writable(was), Access::Writable(now)) if was == now
        );
        let changed = self.access != access;
        self.access = access;
        let withdrawn = self
            .yaml
            .as_mut()
            .is_some_and(|pane| pane.access_changed(&self.access));
        if !same {
            self.clear_policy_asked(cx);
        }
        if changed {
            self.policy_notice = None;
            if !withdrawn && let Some(pane) = &mut self.yaml {
                pane.policy_changed(None);
            }
        }
        if withdrawn {
            self.focus_yaml(window, cx);
        }
        if changed || withdrawn {
            cx.notify();
        }
    }

    /// Clears a pending confirmation to turn read-only on and its warning.
    fn clear_policy_asked(&mut self, cx: &mut Context<Self>) {
        let asked = self.policy_asked.take().is_some();
        let warned = self.policy_notice.as_deref() == Some(policy::TURN_ON_WARNING);
        if warned {
            self.policy_notice = None;
        }
        if let Some(pane) = &mut self.yaml {
            pane.clear_turn_on_warning();
        }
        if asked || warned {
            cx.notify();
        }
    }

    /// Reads what the active connection may do, unless a read or a change is
    /// already running.
    fn read_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.access_task.is_some() {
            return;
        }
        self.replace_access_read(window, cx);
    }

    /// Replaces whatever access read or change is running with a fresh read.
    fn replace_access_read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let task = cx.spawn_in(window, async move |this, cx| {
            let (access, production) = cx
                .background_spawn({
                    let backend = backend.clone();
                    async move { (backend.access().await, backend.production().await) }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this
                    .backend
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &backend))
                {
                    this.set_production(production, cx);
                    this.set_access(access, window, cx);
                }
                this.access_task = None;
            });
        });
        self.access_task = Some(task);
    }

    /// Runs the one action the current access offers, if any. Turning
    /// read-only on is asked twice; the second press holds at once.
    fn policy_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let Some(remedy) = describe(&self.access).remedy else {
            return;
        };
        let asked = self.policy_asked.take();
        // Only a warning on screen right now counts as the first press.
        let warned = match &self.yaml {
            Some(pane) => pane.says(policy::TURN_ON_WARNING),
            None => self.policy_notice.as_deref() == Some(policy::TURN_ON_WARNING),
        };
        let confirmed = matches!(&remedy, Remedy::TurnReadOnlyOn)
            && warned
            && matches!(
                (&self.access, &asked),
                (Access::Writable(revision), Some(asked)) if revision == asked
            );
        self.clear_policy_asked(cx);
        if let Remedy::TurnReadOnlyOn = remedy {
            let Access::Writable(revision) = &self.access else {
                return;
            };
            if !confirmed {
                self.policy_asked = Some(revision.clone());
                self.policy_notice = Some(policy::TURN_ON_WARNING.to_owned());
                if let Some(pane) = &mut self.yaml {
                    pane.policy_changed(Some(policy::TURN_ON_WARNING.to_owned()));
                }
                cx.notify();
                return;
            }
            // The cluster is held before any background work starts.
            if !backend.hold_read_only() {
                self.replace_access_read(window, cx);
                return;
            }
            self.set_access(Access::Restricted(Restriction::Unsaved), window, cx);
            self.start_policy_action(backend, remedy, window, cx);
            return;
        }
        self.start_policy_action(backend, remedy, window, cx);
    }

    /// Runs `remedy` on the background executor and applies its result.
    fn start_policy_action(
        &mut self,
        backend: Arc<dyn Backend>,
        remedy: Remedy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = cx.spawn_in(window, async move |this, cx| {
            let (notice, access, production) = cx
                .background_spawn({
                    let backend = backend.clone();
                    async move {
                        let (notice, access) = policy::act(backend.clone(), remedy).await;
                        (notice, access, backend.production().await)
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this
                    .backend
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &backend))
                {
                    this.set_production(production, cx);
                    this.set_access(access, window, cx);
                    this.policy_notice = notice.clone();
                    if notice.is_some()
                        && let Some(pane) = &mut this.yaml
                    {
                        pane.policy_changed(notice);
                    }
                }
                this.access_task = None;
                cx.notify();
            });
        });
        self.access_task = Some(task);
    }

    fn change_policy(&mut self, _: &ChangePolicy, window: &mut Window, cx: &mut Context<Self>) {
        if self.held.replace('l') == Some('l') {
            return;
        }
        self.policy_action(window, cx);
    }

    /// Sets or clears the production mark of the cluster.
    fn production_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        if matches!(self.access, Access::Restricted(Restriction::Build)) {
            return;
        }
        self.clear_policy_asked(cx);
        self.start_policy_action(backend, Remedy::SetProduction(!self.production), window, cx);
    }

    fn change_production(
        &mut self,
        _: &ChangeProduction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.held.replace('p') == Some('p') {
            return;
        }
        self.production_action(window, cx);
    }

    fn apply_catalog(
        &mut self,
        ticket: Ticket,
        result: Result<Arc<[Resource]>, Failure>,
        skipped: Skipped,
        cx: &mut Context<Self>,
    ) {
        if let Some(list_ticket) = self.session.apply_discovery(ticket, result, skipped) {
            #[cfg(feature = "baseline")]
            self.baseline.catalog_installed(skipped);
            self.start_list(list_ticket, cx);
        }
        cx.notify();
    }

    /// Replaces the running watch with one for the selected kind.
    fn start_list(&mut self, ticket: Ticket, cx: &mut Context<Self>) {
        self.list_task = None; // release the old watch first
        // A new list starts at its top. A list that arrives within one frame
        // draws no empty table to reset the offset. The same list read again
        // stays where it is.
        if !self.session.is_refreshing() {
            self.table_scroll().set_offset(point(px(0.), px(0.)));
        }
        self.prepare_tools(cx);
        let (Some(backend), Some(nav)) = (self.backend.clone(), self.session.navigation()) else {
            return;
        };
        #[cfg(feature = "baseline")]
        self.baseline.list_starts(ticket, &nav.selected);
        let namespaces = nav.request_namespaces();
        let several = namespaces.len() > 1;
        let known = self.session.known_rows();
        let mut updates = watch_together(&*backend, &nav.selected, &namespaces, known);
        self.list_task = Some(cx.spawn(async move |this, cx| {
            while let Some(told) = updates.next().await {
                // Rows that may no longer be read never wait to go.
                let is_refused = matches!(told.update, WatchUpdate::Refused(_));
                let applied = this.update(cx, |this, cx| {
                    if this.session.apply_list(ticket, told.update) {
                        this.session.note_received(ticket, told.received);
                    }
                    #[cfg(feature = "baseline")]
                    this.baseline.list_changed(ticket, this.session.list());
                    // A snapshot may have refused the read that was running.
                    this.sync_detail_task();
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
                if several && !is_refused {
                    // Each watch is paced, but not all of them together.
                    cx.background_executor().timer(SEVERAL_PAUSE).await;
                }
            }
            let _ = this.update(cx, |this, cx| {
                if this.session.end_list(ticket) {
                    cx.notify();
                }
            });
        }));
    }

    /// Reads the list on screen again, keeping what was asked of the table and
    /// what is open beside it.
    pub(crate) fn refresh_table(&mut self, cx: &mut Context<Self>) {
        let origin = self.origin();
        if let Some(ticket) = origin.and_then(|origin| self.session.refresh_list(origin)) {
            self.start_list(ticket, cx);
            cx.notify();
        }
    }

    pub fn picker(&self) -> Option<&Picker> {
        self.picker.as_ref().map(|ui| &ui.picker)
    }

    pub fn picker_input(&self) -> Option<&Entity<InputState>> {
        self.picker.as_ref().map(|ui| &ui.input)
    }

    /// Sidebar and picker selections keep a running watch on the same kind.
    pub fn select(&mut self, resource: Resource, cx: &mut Context<Self>) {
        let changed = !self.session.shows_kind(&resource);
        let ticket = self.session.select(resource);
        self.finish_selection(ticket, changed, cx);
    }

    fn finish_selection(
        &mut self,
        ticket: Option<Ticket>,
        reset_highlights: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(ticket) = ticket {
            self.sync_detail_task(); // a new kind ends the trail
            // Choosing the kind again only retries its list; the trail stays.
            if reset_highlights {
                self.row_highlight = None;
                self.link_highlight = None;
                self.link_trail.clear();
            }
            self.start_list(ticket, cx);
        }
        self.reveal_kind();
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
            self.link_trail.clear();
            self.scroll_details_to_top();
            self.start_detail(ticket, cx);
        }
    }

    /// Follows a link of the snapshot whose ticket the click captured.
    pub fn follow_link(
        &mut self,
        origin: Ticket,
        snapshot: DetailTicket,
        relation: Relation,
        target: ObjectRef,
        cx: &mut Context<Self>,
    ) {
        let uid = target.uid.clone();
        let Some(opened) = self.session.follow_link(origin, snapshot, target.clone()) else {
            return;
        };
        self.link_trail.push((relation, target));
        self.row_highlight = Some(uid); // the table shows where the link led
        self.scroll_row.set(true);
        self.link_highlight = None;
        if let Some(list) = opened.list {
            self.start_list(list, cx);
            self.reveal_kind();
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
                self.link_highlight = self.link_trail.pop();
                self.scroll_link.set(self.link_highlight.is_some());
                self.row_highlight = self.session.detail().map(|d| d.source().uid.clone());
                self.scroll_row.set(true);
                if let Some(list) = opened.list {
                    self.start_list(list, cx);
                    self.reveal_kind();
                }
                self.scroll_details_to_top();
                self.start_detail(opened.detail, cx);
                None
            }
            Back::Closed(object) => {
                self.left_details(&object, cx);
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

    /// For rows in another order, or others of them.
    pub(crate) fn show_highlight_from_top(&mut self) {
        self.table_scroll().set_offset(point(px(0.), px(0.)));
        self.scroll_row.set(true);
    }

    /// Where the highlighted row is on screen, if it is.
    fn highlight_at(&self) -> Option<usize> {
        let key = self.row_highlight.as_deref()?;
        self.table_view().position(self.session.rows(), key)
    }

    /// Whether the highlighted row is in the list, and only a filter hides it.
    fn highlight_is_hidden(&self) -> bool {
        let key = self.row_highlight.as_deref();
        let mut rows = self.session.rows().iter();
        self.highlight_at().is_none() && rows.any(|row| Some(row.key().as_ref()) == key)
    }

    /// The row Enter would open, if it is still on screen.
    pub fn highlighted_row(&self) -> Option<&Row> {
        let at = self.table_view().source_index(self.highlight_at()?)?;
        self.session.rows().get(at)
    }

    /// The link Enter would follow, if the snapshot on screen still has it.
    pub fn highlighted_link(&self) -> Option<&ObjectRef> {
        self.highlighted_pair().map(|(_, target)| target)
    }

    fn highlighted_pair(&self) -> Option<&(Relation, ObjectRef)> {
        let pair = self.link_highlight.as_ref()?;
        self.current_links().contains(pair).then_some(pair)
    }

    fn current_links(&self) -> Vec<(Relation, ObjectRef)> {
        self.session.detail().map(view::links).unwrap_or_default()
    }

    /// Namespace rows switch scope. Topology rows open a panel.
    fn opens_rows(&self) -> bool {
        self.session
            .navigation()
            .is_some_and(|nav| nav.selected.is_namespace() || Kind::of(&nav.selected).is_some())
    }

    /// A row without a name and UID cannot be told apart, so nothing opens it.
    fn can_open(&self, row: &Row) -> bool {
        self.opens_rows() && self.session.any_object_ref(row).is_some()
    }

    /// The next index when the arrow is pressed. Nothing highlighted yet:
    /// Down starts at the first item and Up at the last.
    pub(crate) fn step(current: Option<usize>, len: usize, down: bool) -> Option<usize> {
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
        let current = self.highlight_at();
        let len = self.table_view().len();
        let next = match (current, was, len.checked_sub(1)) {
            // The row after the removed one has moved into its place.
            (None, Some(was), Some(last)) => {
                Some(if down { was } else { was.saturating_sub(1) }.min(last))
            }
            _ => Self::step(current, len, down),
        };
        let Some(next) = next else {
            return;
        };
        let source = self.table_view().source_index(next);
        let Some(row) = source.and_then(|ix| self.session.rows().get(ix)) else {
            return;
        };
        self.row_highlight = Some(row.key().into_owned());
        self.table_scroll
            .scroll_to_item(next, ScrollStrategy::Nearest);
        self.scroll_row.set(false);
        cx.notify();
    }

    fn link_step(&mut self, down: bool, cx: &mut Context<Self>) {
        let links = self.current_links();
        let current = self
            .highlighted_pair()
            .and_then(|link| links.iter().position(|l| l == link));
        let Some(next) = Self::step(current, links.len(), down) else {
            return;
        };
        self.link_highlight = Some(links[next].clone());
        self.scroll_link.set(true); // drawing knows where it is
        cx.notify();
    }

    fn table_up(&mut self, _: &ListUp, _: &mut Window, cx: &mut Context<Self>) {
        self.table_step(false, cx);
    }

    fn table_down(&mut self, _: &ListDown, _: &mut Window, cx: &mut Context<Self>) {
        self.table_step(true, cx);
    }

    fn table_confirm(&mut self, _: &ListConfirm, window: &mut Window, cx: &mut Context<Self>) {
        // One still down has closed a menu or left the search field.
        if self.repeats {
            return;
        }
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
        if let Some((relation, target)) = self.highlighted_pair().cloned() {
            self.open_link(
                self.origin(),
                self.session.shown_detail(),
                relation,
                target,
                window,
                cx,
            );
        }
    }

    /// `true` once for the click that only dismissed the picker.
    pub(crate) fn swallowed_click(&mut self) -> bool {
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
        // Neither a filter nor an update may have taken it off the screen.
        let shown = self.table_view().position(self.session.rows(), key);
        if shown.is_none() {
            return;
        }
        if let Some(ticket) = self.session.choose_namespace(origin, key) {
            self.finish_selection(Some(ticket), true, cx);
            self.table_focus.focus(window, cx);
            return;
        }
        let Some(source) = self
            .session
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
        relation: Relation,
        target: ObjectRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(origin), Some(snapshot)) = (origin, snapshot) else {
            return;
        };
        let before = self.session.pending_detail();
        self.follow_link(origin, snapshot, relation, target, cx);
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

    /// Closes the panel at once and leaves the table on the object it showed.
    pub(crate) fn close_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let closed = self
            .origin()
            .and_then(|origin| self.session.close_detail(origin));
        if let Some(object) = closed {
            self.left_details(&object, cx);
            self.table_focus.focus(window, cx);
        }
    }

    fn left_details(&mut self, object: &ObjectRef, cx: &mut Context<Self>) {
        self.detail_task = None;
        self.link_highlight = None;
        self.link_trail.clear();
        self.row_highlight = Some(object.uid.clone());
        self.scroll_row.set(true);
        cx.notify();
    }

    /// A page less a little, so that the line one was at stays in view.
    fn details_page(&mut self, down: bool, cx: &mut Context<Self>) {
        let scroll = &self.details_scroll;
        let page = (scroll.bounds().size.height - px(40.)).max(px(40.));
        let mut offset = scroll.offset();
        offset.y += if down { -page } else { page };
        scroll.set_offset(offset); // drawing keeps it within the list
        cx.notify();
    }

    fn details_page_up(&mut self, _: &DetailsPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.details_page(false, cx);
    }

    fn details_page_down(&mut self, _: &DetailsPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.details_page(true, cx);
    }

    fn details_close(&mut self, _: &DetailsClose, window: &mut Window, cx: &mut Context<Self>) {
        if self.held.replace('w') != Some('w') {
            self.close_details(window, cx);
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
        if self.context_menu.is_some()
            || self.logs.is_some()
            || self.picking.is_some()
            || self.tabs.shown().is_some()
        {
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
    /// landed outside it (non-focusable areas such as a heading).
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
        self.read_access(window, cx);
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
        let Access::Writable(revision) = &self.access else {
            self.picking = Some(ContainerPick::refused(context, pod, refusal(&self.access)));
            return;
        };
        let revision = revision.clone();
        let containers = backend.containers(pod.clone());
        let task = cx.spawn_in(window, async move |this, cx| {
            let found = containers.await;
            this.update_in(cx, |this, window, cx| {
                let Some(pick) = &mut this.picking else {
                    return;
                };
                pick.listed(found);
                // Not from under another terminal or the menu, which has the keys.
                let hidden = this.tabs.shown().is_some() || this.context_menu.is_some();
                if pick.is_only_one() && !hidden {
                    this.start_terminal(0, window, cx);
                }
                cx.notify();
            })
            .ok();
        });
        self.picking = Some(ContainerPick::new(context, pod, revision, task));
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
        let pod = pick.pod.clone();
        let Access::Writable(revision) = &self.access else {
            self.picking = Some(ContainerPick::refused(context, pod, refusal(&self.access)));
            return;
        };
        let revision = pick.revision.clone().unwrap_or_else(|| revision.clone());
        let store = self.store.clone();
        let view =
            cx.new(|cx| TerminalView::new(context, request, backend, store, revision, window, cx));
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
        if matches!(event, TerminalEvent::Refused) {
            // The terminal read a newer access than the shell holds.
            self.read_access(window, cx);
            return;
        }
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
            TerminalEvent::Closed { by_key } => {
                self.held = by_key.then_some('w');
                self.focus_resources(window, cx);
            }
            TerminalEvent::Refused => {}
        }
        cx.notify();
    }

    /// Shows a tab, counted from Resources, which is 0, and gives it the keys.
    pub(crate) fn show_tab(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        let from_resources = self.tabs.shown().is_none();
        if !self.tabs.show(tab) {
            return;
        }
        if let Some(view) = self.tabs.shown().cloned() {
            view.update(cx, |view, cx| view.refresh_access(cx));
        }
        self.quitting = None;
        if from_resources {
            if self.picker.take().is_some() {
                self.restore_picker_focus(window, cx);
            }
            self.close_context_menu(window, cx);
            self.close_namespace_menu(window, cx);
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
            view.update(cx, |view, cx| view.close_click(cx));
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

    pub(crate) fn logs_follow(&mut self, _: &LogsFollow, _: &mut Window, cx: &mut Context<Self>) {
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
    pub(crate) fn logs_previous(
        &mut self,
        _: &LogsPrevious,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(crate) fn logs_containers(
        &mut self,
        _: &LogsContainers,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        self.read_access(window, cx);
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
        self.held = None;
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
            pane.edit(&self.access, &self.store, cx);
        }
        self.focus_yaml(window, cx);
        if self.look_task.is_none()
            && self
                .yaml
                .as_ref()
                .is_some_and(|pane| pane.stage() != Stage::View)
        {
            self.start_look(window, cx);
        }
    }

    /// Looks at the access once a second while a draft is open.
    fn start_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let looking = this.update_in(cx, |this, window, cx| {
                    if this
                        .yaml
                        .as_ref()
                        .is_none_or(|pane| pane.stage() == Stage::View)
                    {
                        this.look_task = None;
                        return false;
                    }
                    this.read_access(window, cx);
                    true
                });
                if !matches!(looking, Ok(true)) {
                    return;
                }
            }
        });
        self.look_task = Some(task);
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
        if !matches!(self.access, Access::Writable(_)) {
            if pane.ask(cx).is_some() {
                pane.reviewed(Err(DraftError::ReadOnly(self.access.clone())), cx);
            }
            self.focus_yaml(window, cx);
            cx.notify();
            return;
        }
        let Some((base, draft)) = pane.ask(cx) else {
            return;
        };
        // The editor is not drawn during a review.
        self.yaml_focus.focus(window, cx);
        let review = backend.dry_run(pane.object.clone(), base, draft);
        pane.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = review.await;
            this.update_in(cx, |this, window, cx| {
                if let Err(DraftError::ReadOnly(access)) = &result {
                    this.set_access(access.clone(), window, cx);
                }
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
        let Some((base, draft, revision)) = pane.approve() else {
            return;
        };
        self.yaml_focus.focus(window, cx);
        if !matches!(self.access, Access::Writable(_)) {
            pane.applied(
                Err(ApplyError::Draft(DraftError::ReadOnly(self.access.clone()))),
                window,
                cx,
            );
            self.focus_yaml(window, cx);
            return;
        }
        let apply = backend.apply(pane.object.clone(), base, draft, revision);
        pane.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = apply.await;
            this.update_in(cx, |this, window, cx| {
                if let Err(ApplyError::Draft(DraftError::ReadOnly(access))) = &result {
                    this.set_access(access.clone(), window, cx);
                }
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

    fn list_refresh(&mut self, _: &ListRefresh, _: &mut Window, cx: &mut Context<Self>) {
        // Held down, it would read the list again at each answer.
        if !self.key_repeats() {
            self.refresh_table(cx);
        }
    }

    fn switch_context_action(
        &mut self,
        _: &SwitchContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.held.replace('k') == Some('k') {
            return;
        }
        if self.context_menu.is_some() {
            self.close_context_menu(window, cx);
        } else {
            self.open_context_menu(window, cx);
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
            theme.popover,
            theme.border,
            selected(cx),
            theme.list_hover,
            theme.muted_foreground,
        );
        // The list must end inside the window, whatever its size.
        let size = window.viewport_size();
        let room = (size.height - px(2. * PICKER_MARGIN + PICKER_CHROME)).clamp(px(40.), px(320.));
        let width = px(PICKER_WIDTH).min(size.width - px(2. * PICKER_MARGIN));
        let left = (size.width - width) / 2.;
        // In the middle with every kind listed. Centring what is left of them
        // would move the query with each letter typed.
        let items = self.items();
        let list = room.min(px(PICKER_ROW) * items.len() as f32);
        let top = ((size.height - px(PICKER_CHROME) - list) / 2.).max(px(PICKER_MARGIN));
        let highlighted = ui.picker.highlighted_index();
        if self.picker_room.replace(room) != room
            && let Some(ix) = highlighted
        {
            self.picker_scroll.scroll_to_item(ix);
        }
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
                .flex_none()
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
            .top(top)
            .left(left)
            .w(width)
            .p_2()
            .gap_1()
            .bg(background)
            .border_1()
            .border_color(border)
            .rounded(px(10.))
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
        let muted = cx.theme().muted_foreground;
        let rows = context_menu::rows(
            "context",
            &self.contexts,
            self.highlight,
            None,
            |this, ix, _, window, cx| this.choose_context(ix, window, cx),
            cx,
        );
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
            .w_full()
            .max_w(px(560.))
            .mx_auto()
            .px_4()
            .pt(px(40.))
            .gap_2()
            .child(
                div()
                    .text_size(px(19.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Choose a context"),
            )
            .child(
                div()
                    .text_color(muted)
                    .pb_2()
                    .child("Nothing connects until you open one."),
            )
            .children(
                self.notice
                    .clone()
                    .map(|text| note("selector-notice", Level::Warning, text, cx)),
            )
            .when(self.contexts.is_empty(), |list| {
                list.child(div().text_color(muted).child("No contexts available"))
            })
            .child(
                v_flex()
                    .id("contexts")
                    .debug_selector(|| "contexts".into())
                    .flex_1()
                    .min_h_0()
                    .gap(px(2.))
                    .overflow_y_scroll()
                    .track_scroll(&self.selector_scroll)
                    .children(rows),
            )
    }

    fn render_view(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let items = self.items();
        let chosen = self.session.navigation().map(|nav| nav.selected.clone());
        let lines = sidebar::lines(&items, &self.groups, chosen.as_ref()).into_iter();
        let lines: Vec<_> = lines
            .map(|line| match line {
                Line::Heading {
                    group,
                    count,
                    open,
                    hides_chosen,
                } => sidebar::heading(group, count, open, hides_chosen, cx).into_any_element(),
                Line::Kind(ix, name) => {
                    let target = items[ix].clone();
                    let is_chosen = chosen.as_ref().is_some_and(|kind| target.same_kind(kind));
                    let selector = match Group::of(&target) {
                        Group::Api(group) => format!("kind-{} ({group})", target.plural),
                        _ => format!("kind-{}", target.plural),
                    };
                    sidebar::kind(ix, &target, name, is_chosen, selector, cx)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !this.swallowed_click() {
                                this.select(target.clone(), cx);
                                // Choosing a kind moves to its list, also when
                                // the keys were on the panel.
                                this.table_focus.focus(window, cx);
                            }
                        }))
                        .into_any_element()
                }
            })
            .collect();
        let context = self.context_in_use().map(|ix| {
            let entry = &self.contexts[ix];
            let cluster = match entry.source {
                Source::Demo => "Demo".into(),
                // Said once is enough.
                Source::Kubeconfig if entry.cluster == entry.name => "Kubeconfig".into(),
                Source::Kubeconfig => entry.cluster.clone(),
            };
            context_menu::opener(
                "context-button",
                format!("{}\n{}", entry.name, entry.cluster),
                cx,
            )
            .relative()
            .child(sidebar::context_label(
                entry.name.clone(),
                cluster,
                self.context_menu.is_some(),
                cx,
            ))
            .child(Self::anchor(&self.menu_anchor))
        });
        let policy_action =
            policy::action("sidebar-policy-action", &self.access, cx).map(|button| {
                button
                    .on_click(cx.listener(once(|this, window, cx| this.policy_action(window, cx))))
            });
        let production_block =
            if self.backend.is_some() {
                let production_action =
                    (!matches!(self.access, Access::Restricted(Restriction::Build))).then(|| {
                        policy::production_action("sidebar-production-action", self.production, cx)
                            .on_click(cx.listener(once(|this, window, cx| {
                                this.production_action(window, cx)
                            })))
                    });
                policy::production_block("sidebar-policy", self.production, production_action, cx)
            } else {
                None
            };
        let policy_block = self.backend.is_some().then(|| {
            policy::block(
                "sidebar-policy",
                &self.access,
                &self.store,
                self.policy_notice.as_deref(),
                policy_action,
                cx,
            )
        });
        let sidebar = v_flex()
            .flex_none()
            .w(sidebar_width(window))
            .h_full()
            .px(px(8.))
            .children(context.map(|context| div().flex_none().child(context)))
            .children(production_block)
            .children(policy_block)
            .child(
                v_flex()
                    .id("sidebar")
                    .debug_selector(|| "sidebar".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.sidebar_scroll)
                    .children(lines),
            );

        let rows = self.session.rows();
        // Rows of the right kind are in once a list was read; a row that is not
        // among them is gone, and the request must not wait for it to return.
        // A disconnect before the first list has read nothing yet.
        let read = match self.session.list() {
            ListState::Ready(_) | ListState::WatchDenied { .. } => true,
            ListState::Disconnected { rows, .. }
            | ListState::Partial { rows, .. }
            | ListState::Ended { rows } => !rows.is_empty(),
            _ => false,
        };
        let highlight_at = self.highlight_at();
        let visible = self.table_view().len();
        if self.scroll_row.get() && read {
            if let Some(ix) = highlight_at {
                self.table_scroll
                    .scroll_to_item(ix, ScrollStrategy::Nearest);
            }
            self.scroll_row.set(false);
        }
        // An update can move the highlighted row. Follow it only when the user
        // could see it before, so a table they scrolled away stays put.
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
                .map(|key| (key, ix, Some(visible))),
            None if self.highlight_is_hidden() => None,
            None => last.map(|(key, was, _)| (key, was, None)),
        });
        let origin = self.origin();
        let opens = self.opens_rows();
        let filtered = self.table_view().is_filtered();
        let message = list_message(&self.session).or_else(|| {
            let none = filtered && visible == 0 && !rows.is_empty();
            none.then(|| {
                format!(
                    "No matches in {} loaded. Clear the filters to see them.",
                    rows.len()
                )
            })
        });
        let failed = matches!(self.session.catalog(), CatalogState::Failed(_))
            || matches!(self.session.list(), ListState::Failed(_));
        let banner = stale_banner(&self.session, ZonedDateTime::now);
        let selected = chosen.as_ref();
        let width = self.table_width(window);
        let nav = self.session.navigation();
        let namespaces = nav.is_some_and(|nav| nav.mixes_namespaces());
        let layout = Rc::new(layout(width, selected, rows, namespaces));
        let namespace = nav.filter(|nav| nav.selected.namespaced).map(|nav| {
            let open = self.namespace_menu.is_some();
            namespace_menu::field(&nav.scope, open, width * 0.45, cx)
                .child(Self::anchor(&self.namespace_anchor))
                .on_click(cx.listener(once(|this, window, cx| {
                    if !this.swallowed_click() {
                        this.open_namespace_menu(window, cx);
                    }
                })))
        });
        let sort = self.table_view().sort().cloned();
        let table = v_flex()
            .track_focus(&self.table_focus)
            .key_context("ResourceTable")
            .on_action(cx.listener(Self::table_up))
            .on_action(cx.listener(Self::table_down))
            .on_action(cx.listener(Self::table_confirm))
            .on_action(cx.listener(Self::row_yaml))
            .on_action(cx.listener(Self::details_close))
            .on_action(cx.listener(Self::search_table))
            .on_action(cx.listener(Self::clear_filters))
            .on_action(cx.listener(Self::status_menu))
            .on_action(cx.listener(Self::sort_menu))
            .on_action(cx.listener(Self::copy_menu))
            .on_action(cx.listener(Self::list_refresh))
            .flex_1()
            .min_h_0()
            .child(table::head(&layout, rows, sort.as_ref(), cx))
            .children(banner.map(|text| {
                // Ten namespaces, each with its own reason, would leave no room for rows.
                note("stale-banner", Level::Warning, text, cx)
                    .max_h(relative(0.4))
                    .overflow_y_scroll()
            }))
            .children(
                catalog_note(&self.session)
                    .map(|text| note("catalog-note", Level::Warning, text, cx)),
            )
            .children(message.map(|text| {
                let level = if failed { Level::Bad } else { Level::Neutral };
                note("list-message", level, text, cx)
            }))
            .when(failed, |table| {
                table.child(
                    h_flex()
                        .gap_2()
                        .px(px(14.))
                        .py_2()
                        .child(
                            button(
                                "retry-button",
                                IconName::RefreshCw,
                                "Retry",
                                Some("\u{2318}R"),
                                cx,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    if !this.swallowed_click() {
                                        this.retry(window, cx);
                                    }
                                },
                            )),
                        )
                        .child(
                            button(
                                "switch-context-button",
                                IconName::ArrowLeftRight,
                                "Switch context",
                                Some("\u{2318}K"),
                                cx,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    if !this.swallowed_click() {
                                        this.open_context_menu(window, cx);
                                    }
                                },
                            )),
                        ),
                )
            })
            .child(
                uniform_list(
                    "rows",
                    visible,
                    cx.processor(move |this, range, window, cx| {
                        let has_keys = this.table_focus.is_focused(window);
                        this.render_rows(range, origin, opens, &layout, has_keys, cx)
                    }),
                )
                .debug_selector(|| "rows".into())
                .flex_1()
                .min_h_0()
                .track_scroll(&self.table_scroll),
            );

        let matches = filtered.then_some(visible);
        let table = v_flex()
            .debug_selector(|| "resource-table".into())
            .flex_1()
            .min_w(px(120.))
            .h_full()
            .children(selected.map(|kind| {
                table::title(heading(kind, &items, rows), read, matches, namespace, cx)
                    // As anywhere else in the table but the search field.
                    .on_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                        this.table_focus.focus(window, cx);
                    }))
            }))
            .child(self.render_tools(window, cx))
            .child(table);
        #[cfg(feature = "baseline")]
        let table = table.child(self.baseline.over_table());

        let has_keys = self.details_focus.is_focused(window);
        let details = view::panel(&self.session)
            .map(|panel| self.render_details(&panel, origin, has_keys, window, cx));
        h_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(sidebar)
            .child(chrome::card(cx).child(table).children(details))
    }

    /// The table rows in `range`. Each is one line, so all have one height.
    fn render_rows(
        &self,
        range: Range<usize>,
        origin: Option<Ticket>,
        opens: bool,
        layout: &Layout,
        has_keys: bool,
        cx: &mut Context<Self>,
    ) -> Vec<gpui_kit::Stateful<Div>> {
        let rows = self.session.rows();
        let view = self.table_view();
        let Some(kind) = self.session.navigation().map(|nav| &nav.selected) else {
            return Vec::new();
        };
        let hover = cx.theme().list_hover;
        let now = now();
        let end = range.end.min(view.len());
        #[cfg(feature = "baseline")]
        let first = range.start;
        (range.start.min(end)..end)
            .filter_map(|ix| Some((ix, rows.get(view.source_index(ix)?)?)))
            .map(|(_ix, row)| {
                // Two may share a name, and only the namespace tells them apart.
                let name = match &row.namespace {
                    Some(namespace) if layout.namespace.is_some() => {
                        format!("{namespace}/{}", row.name)
                    }
                    _ => row.name.clone(),
                };
                let key = row.key().into_owned();
                let said = cells(row, kind, opens, now);
                #[cfg(feature = "baseline")]
                let status = row.health.as_ref().map(|health| health.status.clone());
                h_flex()
                    // By what it is: a click that ends on another row is none.
                    .id(SharedString::from(format!("row-{key}")))
                    .debug_selector(move || format!("row-{name}"))
                    .w_full()
                    .h(ROW)
                    .gap(px(10.))
                    .pl(px(10.))
                    .pr(px(14.))
                    // Room for the accent, so a highlight does not shift the text.
                    .border_l_2()
                    .map(|row| {
                        if self.row_highlight.as_deref() == Some(key.as_str()) {
                            mark(row, has_keys, cx)
                        } else {
                            row.hover(|row| row.bg(hover))
                        }
                    })
                    .when(self.can_open(row), |element| {
                        element.cursor_pointer().on_click(cx.listener(once(
                            move |this, window, cx| {
                                if !this.swallowed_click() {
                                    this.open_row(origin, &key, window, cx);
                                }
                            },
                        )))
                    })
                    .children(table::row_cells(layout, kind, row, said, cx))
                    .map(|row| {
                        #[cfg(feature = "baseline")]
                        if _ix == first {
                            return row.children(self.baseline.over_row(status));
                        }
                        row
                    })
            })
            .collect()
    }

    /// The opened object: who it is, how we got here, and what it links to.
    fn render_details(
        &self,
        panel: &view::Panel,
        origin: Option<Ticket>,
        has_keys: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let (hover, muted, border) = (theme.list_hover, theme.muted_foreground, theme.border);
        let mono = theme.mono_font_family.clone();
        let health = panel.row.as_ref().and_then(|row| row.health.as_ref());
        let ready = health.map(|health| format!("{}/{}", health.ready, health.desired));
        let age = panel.row.as_ref().map(|row| age(row.created, now()));
        let properties: Vec<_> = [("Ready", ready), ("Age", age)]
            .into_iter()
            .filter_map(|(label, value)| Some((label.to_string(), value?)))
            // The table beside it has no room for these.
            .chain(panel.row.iter().flat_map(|row| {
                let known = row.extra.iter().filter(|(_, text)| !text.is_empty());
                known.map(|(column, text)| (column.title.clone(), text.to_string()))
            }))
            .chain(
                panel
                    .identity
                    .iter()
                    .map(|(label, value)| (label.to_string(), value.clone())),
            )
            .collect();
        let snapshot = self.session.shown_detail();
        let highlighted = self.highlighted_pair();
        // While loading there is no link yet to scroll to.
        if self.scroll_link.get() && !matches!(self.session.detail(), Some(DetailState::Loading(_)))
        {
            if let Some(ix) = highlighted.and_then(|target| link_index(&panel.body, target)) {
                self.details_scroll.scroll_to_item(ix);
            }
            self.scroll_link.set(false);
        }
        let items = panel.body.iter().enumerate().map(|(ix, item)| match item {
            Item::Heading(text) => div()
                .px(px(14.))
                .pt(px(14.))
                .pb(px(3.))
                .text_size(SMALL)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(muted)
                .child(text.clone())
                .into_any_element(),
            Item::Note(level, text) => h_flex()
                .items_start()
                .gap(px(6.))
                .px(px(14.))
                .py_1()
                .text_color(if level.needs_attention() {
                    theme.foreground
                } else {
                    muted
                })
                .child(div().flex_none().pt(px(5.)).child(symbol(*level, cx)))
                .child(div().flex_1().min_w_0().child(text.clone()))
                .into_any_element(),
            Item::Event(event) => {
                let mut lines = vec![view::Line::Facts(view::event_facts(event, now()))];
                if !event.message.is_empty() {
                    lines.push(view::Line::Message(event.message.clone()));
                }
                let (level, title) = (view::event_level(event), view::event_title(event));
                entry("event", &event.name, level, title, lines, cx)
            }
            Item::State(level, item) => {
                let (kind, name) = match &**item {
                    StateItem::Pod { .. } => ("pod", "reason"),
                    StateItem::Condition(condition) => ("condition", condition.kind.as_str()),
                    StateItem::Container(container) => ("container", container.name.as_str()),
                    StateItem::Annotation { key, .. } => ("annotation", key.as_str()),
                };
                let mut lines = view::state_lines(item, now());
                if let StateItem::Container(container) = &**item {
                    lines.extend(view::container_setup(container));
                }
                entry(kind, name, *level, view::state_title(item), lines, cx)
            }
            Item::Link {
                relation,
                target,
                label,
                evidence,
            } => {
                let prefix = match relation {
                    Relation::OwnedBy => "owner",
                    _ => "link",
                };
                let click_target = (**target).clone();
                let click_relation = *relation;
                let is_highlighted =
                    highlighted.is_some_and(|(r, t)| r == relation && t == &**target);
                div()
                    .id(("link", ix))
                    .debug_selector(move || format!("{prefix}-{label}"))
                    .pl(px(12.))
                    .pr(px(14.))
                    .py(px(5.))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .border_l_2()
                    .when(is_highlighted, |link| mark(link, has_keys, cx))
                    .when(!is_highlighted, |link| link.hover(|link| link.bg(hover)))
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(px(12.))
                            .child(label.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(muted)
                            .child(evidence.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !this.swallowed_click() {
                            this.open_link(
                                origin,
                                snapshot,
                                click_relation,
                                click_target.clone(),
                                window,
                                cx,
                            );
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
            .on_action(cx.listener(Self::details_close))
            .on_action(cx.listener(Self::details_page_up))
            .on_action(cx.listener(Self::details_page_down))
            .on_action(cx.listener(Self::open_logs))
            .on_action(cx.listener(Self::open_terminal))
            .on_action(cx.listener(Self::details_yaml))
            .debug_selector(|| "details".into())
            .w(details_width(window))
            // Gives way to a narrow window instead of running off it.
            .min_w_0()
            .h_full()
            .border_l_1()
            .border_color(border)
            .child(
                h_flex()
                    .flex_none()
                    .justify_between()
                    .px(px(8.))
                    .pt(px(8.))
                    .child(
                        icon_button("details-back", IconName::ArrowLeft, "Back", Some("esc"), cx)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !this.swallowed_click() {
                                    this.go_back(origin, window, cx);
                                }
                            })),
                    )
                    .child(
                        h_flex()
                            .child(
                                icon_button(
                                    "details-refresh",
                                    IconName::RefreshCw,
                                    "Refresh",
                                    Some("r"),
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if let (false, Some(origin)) =
                                            (this.swallowed_click(), origin)
                                        {
                                            this.refresh_detail(origin, cx);
                                        }
                                    },
                                )),
                            )
                            .child(
                                icon_button(
                                    "details-close",
                                    IconName::X,
                                    "Close details",
                                    Some("\u{2318}W"),
                                    cx,
                                )
                                .on_click(cx.listener(once(
                                    |this, window, cx| {
                                        if !this.swallowed_click() {
                                            this.close_details(window, cx);
                                        }
                                    },
                                ))),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .flex_none()
                    .px(px(14.))
                    .pt(px(6.))
                    .gap(px(2.))
                    .child(
                        div()
                            .id("details-name")
                            .debug_selector(|| "details-name".into())
                            // Three lines; the relationships need the rest.
                            .max_h(px(72.))
                            .overflow_y_scroll()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(panel.name.clone()),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .text_color(muted)
                            .child(panel.kind.clone())
                            .children(health.map(|health| {
                                let color = if health.level.needs_attention() {
                                    palette(cx).level(health.level)
                                } else {
                                    muted
                                };
                                h_flex()
                                    .debug_selector(|| "details-status".into())
                                    .gap(px(6.))
                                    .text_color(color)
                                    .child(symbol(health.level, cx))
                                    .child(health.status.clone())
                            })),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .flex_wrap()
                    .gap(px(6.))
                    .px(px(14.))
                    .py(px(10.))
                    .children(self.panel_pod().map(|_| {
                        button("details-logs", IconName::ScrollText, "Logs", Some("l"), cx)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !this.swallowed_click() {
                                    this.open_logs(&OpenLogs, window, cx);
                                }
                            }))
                    }))
                    .children(self.panel_pod().map(|_| {
                        button(
                            "details-terminal",
                            IconName::SquareTerminal,
                            "Terminal",
                            Some("t"),
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            if !this.swallowed_click() {
                                this.open_terminal(&OpenTerminal, window, cx);
                            }
                        }))
                    }))
                    .child(
                        button("details-yaml", IconName::Braces, "YAML", Some("y"), cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                if !this.swallowed_click() {
                                    this.details_yaml(&OpenYaml, window, cx);
                                }
                            }),
                        ),
                    ),
            )
            .child(
                v_flex()
                    .id("details-properties")
                    .debug_selector(|| "details-properties".into())
                    .flex_none()
                    // Eight lines, fewer in a low window; the rest is for what follows.
                    .max_h(px(184.).min(window.viewport_size().height * 0.2))
                    .overflow_y_scroll()
                    .px(px(14.))
                    .gap(px(2.))
                    .children(properties.into_iter().map(|(label, value)| {
                        let selector = format!("property-{}", label.to_lowercase());
                        h_flex()
                            .debug_selector(move || selector)
                            .items_start()
                            .gap(px(8.))
                            .child(
                                div()
                                    .w(px(76.))
                                    .flex_shrink_0()
                                    .text_color(muted)
                                    .child(label),
                            )
                            .child(div().flex_1().min_w_0().child(value))
                    })),
            )
            // Without a way behind it, the trail says no more than the title.
            .when(!self.session.history().is_empty(), |details| {
                let whole = gpui_kit::SharedString::from(panel.trail.clone());
                details.child(
                    div()
                        .id("details-trail")
                        .debug_selector(|| "details-trail".into())
                        .flex_none()
                        .mx(px(14.))
                        .pt(px(8.))
                        .text_size(px(12.))
                        .text_color(muted)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        // The end is the part that is near.
                        .text_ellipsis_start()
                        .child(whole.clone())
                        .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx)),
                )
            })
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
            .when(
                matches!(self.session.detail(), Some(DetailState::Ready { .. })),
                |panel| {
                    panel.child(
                        div()
                            .debug_selector(|| "snapshot-note".into())
                            .flex_none()
                            .px(px(14.))
                            .py(px(6.))
                            .text_size(SMALL)
                            .text_color(muted)
                            .child(SNAPSHOT_NOTE),
                    )
                },
            )
    }
}

fn set_background(opaque: bool, window: &Window) {
    window.set_background_appearance(if opaque {
        WindowBackgroundAppearance::Opaque
    } else {
        WindowBackgroundAppearance::Blurred
    });
}

/// Below this a window is short of room for columns.
const WIDE: Pixels = px(1_000.);

fn sidebar_width(window: &Window) -> Pixels {
    if window.viewport_size().width < WIDE {
        px(164.)
    } else {
        px(220.)
    }
}

fn details_width(window: &Window) -> Pixels {
    if window.viewport_size().width < WIDE {
        px(276.)
    } else {
        px(360.)
    }
}

impl Shell {
    /// Notes where its parent is, for the menu to open below it.
    pub(crate) fn anchor(at: &Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement + use<> {
        let at = at.clone();
        canvas(move |bounds, _, _| at.set(bounds), |_, _, _, _| ())
            .absolute()
            // Without this it would lie after its siblings, not over its parent.
            .inset_0()
    }

    fn table_width(&self, window: &Window) -> Pixels {
        let details = match self.session.detail() {
            Some(_) => details_width(window),
            None => px(0.),
        };
        window.viewport_size().width - sidebar_width(window) - details - px(14.)
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A panel that went away (sidebar click, new kind) must not keep the keys.
        if self.session.detail().is_none() && self.details_focus.is_focused(window) {
            self.table_focus.focus(window, cx);
        }
        self.sync_search(window, cx);
        self.sync_copy_menu(window, cx);
        let theme = cx.theme();
        let foreground = theme.foreground;
        let background = surface(self.opaque, palette(cx));
        let resources = self.tabs.shown().is_none()
            && self.logs.is_none()
            && self.picking.is_none()
            && self.yaml.is_none();
        let connected = self.session.target().is_some();
        let here = (connected && self.tabs.shown().is_none()).then(|| place(&self.session));
        let state = (connected && resources).then(|| list_state(&self.session));
        let context = here.as_ref().and_then(|place| place.context.clone());
        let context = context.filter(|_| !resources).map(|name| {
            context_menu::opener("title-context", name.clone(), cx)
                .relative()
                .flex()
                .items_center()
                .gap(px(3.))
                .child(keep_end(div()).child(name))
                .child(sidebar::chevron(
                    self.context_menu.is_some(),
                    rgb(palette(cx).glass_dim).into(),
                ))
                .child(Self::anchor(&self.menu_anchor))
        });
        let help = icon_button(
            "title-keys",
            IconName::CircleQuestionMark,
            "Keyboard shortcuts",
            Some("?"),
            cx,
        )
        .text_color(rgb(palette(cx).glass_dim))
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default(); // whatever has the keys keeps them
            cx.stop_propagation();
        })
        .on_click(cx.listener(|this, _, _, cx| this.toggle_key_hints(cx)));
        let title = chrome::title_bar(here, context, state, help, window, cx);
        let menu = self.context_menu.as_ref().map(|menu| {
            let at = self.menu_anchor.get();
            menu.render(
                &self.contexts,
                self.context_in_use(),
                self.menu_warning(),
                self.tabs.sessions(cx) > 0,
                window,
                cx,
            )
            .w(context_menu::width(at.size.width))
            .left(at.left())
            .top(at.bottom() + px(4.))
        });
        let namespace_menu = self.namespace_menu.as_ref().map(|menu| {
            let at = self.namespace_anchor.get();
            // The anchor lies within the border of the field.
            let left = (at.right() + px(1.) - namespace_menu::WIDTH).max(px(PICKER_MARGIN));
            menu.render(window, cx).left(left).top(at.bottom() + px(4.))
        });
        let tool_menu = self.render_tool_menu(window, cx);
        let hints = self.key_hints.as_ref().map(|hints| {
            let leaving = hints.leaving;
            let time = if leaving {
                HINTS_FADE_OUT
            } else {
                HINTS_FADE_IN
            };
            // Clear of the warning, which lies at the bottom.
            let bottom = px(if self.quitting.is_some() { 56. } else { 16. });
            chrome::key_hints(self.key_bar(window, cx), bottom, cx).with_animation(
                (
                    if leaving { "hints-out" } else { "hints-in" },
                    hints.showing,
                ),
                Animation::new(time),
                move |hints, at| hints.opacity(if leaving { 1. - at } else { at }),
            )
        });

        let picker = self
            .picker
            .as_ref()
            .map(|ui| self.render_picker(ui, window, cx));
        let terminal = self.tabs.shown().cloned();
        let tabs = self.tabs.render(cx);
        let quitting = self.quitting.and_then(|_| self.quit_warning(cx));
        let logs_policy = Some(
            h_flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .children(policy::production_badge(
                    "logs-production",
                    self.production,
                    cx,
                ))
                .child(policy::badge("logs-policy", &self.access, &self.store, cx))
                .into_any_element(),
        );
        let yaml_policy = {
            let mut row = h_flex().flex_none().items_center().gap(px(8.));
            row = row.children(policy::production_badge(
                "yaml-production",
                self.production,
                cx,
            ));
            row = row.child(policy::badge("yaml-policy", &self.access, &self.store, cx));
            if self
                .yaml
                .as_ref()
                .is_some_and(|pane| pane.stage() != Stage::Review)
                && let Some(button) = policy::action("yaml-policy-action", &self.access, cx)
            {
                row = row.child(button.on_click(
                    cx.listener(once(|this, window, cx| this.policy_action(window, cx))),
                ));
            }
            Some(row.into_any_element())
        };
        let main = if let Some(terminal) = terminal {
            div().size_full().child(terminal)
        } else if self.session.target().is_none() {
            self.render_selector(cx)
        } else if let Some(pane) = &self.logs {
            pane.render(window, cx, logs_policy)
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
            pick.render(self.production, cx)
                .key_context("ContainerPick")
                .track_focus(&self.pick_focus)
                .on_action(cx.listener(Self::pick_up))
                .on_action(cx.listener(Self::pick_down))
                .on_action(cx.listener(Self::pick_confirm))
                .on_action(cx.listener(Self::pick_cancel))
        } else if let Some(pane) = &self.yaml {
            pane.render(cx, yaml_policy)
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
            .on_action(cx.listener(Self::change_policy))
            .on_action(cx.listener(Self::change_production))
            .on_action(cx.listener(Self::retry_action))
            .on_action(cx.listener(Self::toggle_key_hints_action))
            .on_action(cx.listener(Self::show_tab_action))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::previous_tab))
            .relative()
            .size_full()
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, _| {
                this.swallow_click = false; // each press starts clean
            }))
            .capture_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                // Shift may be up before it, and then it is another key.
                this.ask_held = false;
                if this.down.as_ref() == Some(&event.keystroke.key) {
                    this.down = None;
                }
                match event.keystroke.key.as_str() {
                    "escape" => {
                        this.escape_held = false;
                        this.let_go(|how| how == Leave::Back);
                    }
                    "enter" => this.let_go(|how| how == Leave::SwitchContext),
                    _ => {}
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
            .text_size(TEXT)
            .child(title)
            .children(tabs)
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
                    .on_action(cx.listener(Self::choose_namespace_action))
                    .flex_1()
                    .min_h_0()
                    .pr(px(6.))
                    .pb(px(6.))
                    .map(|area| {
                        if resources && connected {
                            area.child(main)
                        } else {
                            area.pl(px(6.)).child(chrome::card(cx).child(main))
                        }
                    }),
            )
            .children(hints)
            // Over the view: pushing it would resize a terminal.
            .children(quitting.map(|warning| {
                note("quit-warning", Level::Warning, warning, cx)
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
            }))
            // A sibling of ResourceView, so `:` typed in the query stays text.
            .children(picker)
            .children(menu.is_some().then(|| ContextMenu::backdrop(cx)))
            .children(menu)
            .children(
                namespace_menu
                    .is_some()
                    .then(|| NamespaceMenu::backdrop(cx)),
            )
            .children(namespace_menu)
            .children(tool_menu.is_some().then(|| Self::tool_backdrop(cx)))
            .children(tool_menu)
    }
}
