//! A terminal in one container: its session, its keys and how it is drawn.
//! `shell` opens it and lets go of it.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::channel::mpsc;
use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::assets::IconName;
use gpui_kit::component::v_flex;
use gpui_kit::{
    App, AppContext as _, Bounds, ClipboardItem, Context, Div, ElementInputHandler,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, FontStyle, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement as _, Pixels, Render, ScrollEvent, ScrollHandle, Size,
    StatefulInteractiveElement as _, StrikethroughStyle, Styled as _, Task, TextAlign, TextRun,
    UTF16Selection, UnderlineStyle, Window, actions, canvas, div, fill, font, point, px, rems, rgb,
    size,
};
use kybernetra::cluster::{Access, Revision};
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput, ExecRequest};
use kybernetra::health::Level;
use kybernetra::logs::{Container, LogEnd};
use kybernetra::topology::ObjectRef;
use kybernetra_cluster::Backend;
use kybernetra_cluster::policy::{ended, refusal};
use kybernetra_cluster::settings::Store;
use kybernetra_terminal::{Cell, CellPx, Key, Mods, Point, Rgb, Row, Screen, Scroll, Terminal};

use crate::chooser;
use crate::logs::end_text as pod_text;
use crate::policy;
use crate::shell::{PickCancel, Shell, failure_message, target_text};
use crate::ui::{icon_button, note, subject, view_head};

actions!(
    terminal,
    [
        TerminalClose,
        TerminalCopy,
        TerminalPaste,
        TerminalPageUp,
        TerminalPageDown
    ]
);

const FONT: &str = "Menlo";
const FONT_SIZE: Pixels = px(14.);
const CELL_HEIGHT: Pixels = px(18.);
/// Programs choose colors for a dark screen, whatever the app's own theme is.
const FOREGROUND: u32 = 0xd8dee9;
const BACKGROUND: u32 = 0x1d2128;
const SELECTION: u32 = 0x3b5070;
/// How much output is shown at a time, so that the window stays usable.
const BATCH: usize = 512 * 1024;
const CTRL_D: u8 = 0x04;
/// How long after a Ctrl-D the shell's end is still its doing. The shell takes
/// milliseconds, the rest is for the network.
const CTRL_D_COUNTS: Duration = Duration::from_secs(5);
/// The codes of a shell stopped from outside, by SIGKILL and SIGTERM, as when
/// its container runs out of memory or is stopped. But `exit` gives them too
/// after a command that ended so, and nothing tells the two apart.
const KILLED: [i32; 2] = [137, 143];
/// How much input may wait for a container that is not reading.
const INPUT_QUEUE: usize = 256;

/// Every other key goes to the container.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-w", TerminalClose, Some("Terminal")),
        KeyBinding::new("cmd-c", TerminalCopy, Some("Terminal")),
        KeyBinding::new("cmd-v", TerminalPaste, Some("Terminal")),
        KeyBinding::new("cmd-up", TerminalPageUp, Some("Terminal")),
        KeyBinding::new("cmd-down", TerminalPageDown, Some("Terminal")),
        // The app's own, further out.
        KeyBinding::new(":", gpui_kit::NoAction, Some("Terminal")),
        KeyBinding::new("?", gpui_kit::NoAction, Some("Terminal")),
        KeyBinding::new("tab", gpui_kit::NoAction, Some("Terminal")),
        KeyBinding::new("shift-tab", gpui_kit::NoAction, Some("Terminal")),
    ]);
}

/// The question which container to open a terminal in. Nothing is opened yet.
pub(crate) struct ContainerPick {
    pub context: String,
    pub pod: ObjectRef,
    /// The revision the policy was in when `t` was pressed.
    pub revision: Option<Revision>,
    pub containers: Vec<Container>,
    highlight: usize,
    scroll: ScrollHandle,
    /// It was not asked, for want of room for another terminal.
    pub is_refusal: bool,
    /// Why there is nothing to choose.
    failed: Option<String>,
    /// Dropping it cancels the read.
    _task: Task<()>,
}

impl ContainerPick {
    pub fn new(context: String, pod: ObjectRef, revision: Revision, task: Task<()>) -> Self {
        ContainerPick {
            context,
            pod,
            revision: Some(revision),
            containers: Vec::new(),
            highlight: 0,
            scroll: ScrollHandle::new(),
            is_refusal: false,
            failed: None,
            _task: task,
        }
    }

    /// Says `reason` instead of asking.
    pub fn refused(context: String, pod: ObjectRef, reason: String) -> Self {
        ContainerPick {
            context,
            pod,
            revision: None,
            containers: Vec::new(),
            highlight: 0,
            scroll: ScrollHandle::new(),
            is_refusal: true,
            failed: Some(reason),
            _task: Task::ready(()),
        }
    }

    pub fn listed(&mut self, found: Result<Vec<Container>, LogEnd>) {
        match found {
            Ok(found) => self.containers = found,
            Err(end) => self.failed = Some(pod_text(&end)),
        }
    }

    pub fn is_only_one(&self) -> bool {
        self.containers.len() == 1
    }

    pub fn highlighted(&self) -> Option<usize> {
        (!self.containers.is_empty()).then_some(self.highlight)
    }

    pub fn highlight(&mut self, ix: Option<usize>) {
        if let Some(ix) = ix {
            self.highlight = ix;
            self.scroll.scroll_to_item(ix);
        }
    }

    pub fn request(&self, container: usize) -> Option<ExecRequest> {
        Some(ExecRequest {
            pod: self.pod.clone(),
            container: self.containers.get(container)?.name.clone(),
        })
    }

    fn status(&self) -> Option<String> {
        match &self.failed {
            Some(reason) => Some(reason.clone()),
            None if self.containers.is_empty() => Some("Loading\u{2026}".into()),
            None => Some("Which container?".into()),
        }
    }

    pub fn summary(&self) -> (Vec<String>, Option<String>) {
        let labels = self.containers.iter().map(chooser::label).collect();
        (labels, self.status())
    }

    pub fn render(&self, production: bool, cx: &mut Context<Shell>) -> Div {
        let close = icon_button("pick-close", IconName::X, "Cancel", Some("esc"), cx)
            .on_click(cx.listener(|this, _, window, cx| this.pick_cancel(&PickCancel, window, cx)));
        let header = format!(
            "Terminal   Cluster {}   Namespace {}   Pod {}",
            self.context, self.pod.namespace, self.pod.name
        );
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                view_head(cx)
                    .child(subject(
                        self.pod.name.clone(),
                        target_text("pick-target", rems(9.), header),
                        cx,
                    ))
                    .children(policy::production_badge("pick-production", production, cx))
                    .child(close),
            )
            .children(self.status().map(|status| {
                let level = if self.failed.is_some() {
                    Level::Bad
                } else {
                    Level::Neutral
                };
                note("pick-status", level, status, cx)
            }))
            .child(chooser::rows(
                "terminal-container",
                &self.containers,
                self.highlight,
                &self.scroll,
                |this, ix, window, cx| this.start_terminal(ix, window, cx),
                cx,
            ))
    }
}

pub enum TerminalEvent {
    /// The user closed the view, with a key that may still be down or by mouse.
    Closed { by_key: bool },
    /// The user left the shell, as with `exit`. A key may still be down.
    Left,
    /// The terminal was refused for its policy: the shell should read it anew.
    Refused,
}

/// What a terminal says, readable without a window.
#[derive(Clone, PartialEq, Eq)]
pub struct TerminalSummary {
    pub header: String,
    pub status: String,
    pub level: Level,
    pub screen: Screen,
    pub access: Access,
    pub production: bool,
}

enum State {
    Connecting,
    Open,
    Ended(ExecEnd),
}

pub struct TerminalView {
    /// Never changes: the view is of this container until it closes.
    request: ExecRequest,
    context: String,
    /// The connection it was opened on, whatever the app goes to next.
    backend: Arc<dyn Backend>,
    /// The settings file, for the words shown when it cannot be used.
    store: Store,
    /// What this terminal may do, as last read.
    access: Access,
    /// Whether the cluster is marked as production, as last read.
    production: bool,
    /// Whether the session opened in this run.
    opened: bool,
    /// The revision this connection began under; `None` before a new start.
    revision: Option<Revision>,
    state: State,
    term: Terminal,
    input: Option<mpsc::Sender<ExecInput>>,
    /// Dropping it ends the session.
    task: Option<Task<()>>,
    /// The last read of what this terminal may do, for its badge.
    access_task: Option<Task<()>>,
    /// The last byte of the user's that was sent in this session, and when.
    last_sent: Option<(u8, Instant)>,
    /// The size the container was last told.
    told: Option<(u16, u16)>,
    /// Why something the user did had no effect, or not yet.
    notice: Option<String>,
    /// Several lines waiting for a second Cmd-V, and whether Cmd was let go.
    asked: Option<(String, bool)>,
    /// Closing was just warned about, and whether its key was let go.
    leaving: Option<bool>,
    focus: FocusHandle,
    cell: Size<Pixels>,
    /// Where the cells were last drawn.
    area: Bounds<Pixels>,
    /// The cell a drag began at.
    drag: Option<Point>,
    /// What is left of a scroll shorter than a line.
    wheel: Pixels,
    /// Text being composed. It is shown at the cursor and not sent yet.
    preedit: Option<String>,
    cursor: Option<(u16, u16)>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalView {
    pub(crate) fn new(
        context: String,
        request: ExecRequest,
        backend: Arc<dyn Backend>,
        store: Store,
        revision: Revision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = window.text_system();
        let width = text
            .advance(text.resolve_font(&font(FONT)), FONT_SIZE, 'M')
            .map_or(px(0.), |advance| advance.width);
        // Without a real font, as in tests, there is no width.
        let width = if width > px(0.) { width } else { px(8.4) };
        let mut view = TerminalView {
            request,
            context,
            backend,
            store,
            access: Access::Checking,
            production: false,
            opened: false,
            revision: Some(revision),
            state: State::Connecting,
            term: new_terminal(80, 24),
            input: None,
            task: None,
            access_task: None,
            last_sent: None,
            told: None,
            notice: None,
            asked: None,
            leaving: None,
            focus: cx.focus_handle(),
            cell: size(width, CELL_HEIGHT),
            area: Bounds::default(),
            drag: None,
            wheel: px(0.),
            preedit: None,
            cursor: None,
        };
        view.connect(cx);
        view
    }

    /// Opens a session in the same container of the same Pod.
    fn connect(&mut self, cx: &mut Context<Self>) {
        self.state = State::Connecting;
        self.access_task = None;
        self.opened = false;
        self.last_sent = None;
        (self.told, self.notice) = (None, None);
        (self.asked, self.leaving) = (None, None);
        let (input, receiver) = mpsc::channel(INPUT_QUEUE);
        self.input = Some(input);
        let backend = self.backend.clone();
        let request = self.request.clone();
        let kept = self.revision.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let (access, production) = cx
                .background_spawn({
                    let backend = backend.clone();
                    async move { (backend.access().await, backend.production().await) }
                })
                .await;
            let allowed = match (&access, &kept) {
                (Access::Writable(revision), Some(kept)) if revision != kept => None,
                (Access::Writable(revision), _) => Some(revision.clone()),
                _ => None,
            };
            let Some(revision) = allowed else {
                let _ = this.update(cx, |this, cx| {
                    this.access = access.clone();
                    this.production = production;
                    this.apply(vec![ExecEvent::Ended(ExecEnd::ReadOnly(access))], cx);
                });
                return;
            };
            let mut events = backend.exec(request, revision.clone(), receiver);
            let _ = this.update(cx, |this, cx| {
                this.revision = Some(revision.clone());
                this.access = Access::Writable(revision);
                this.production = production;
                cx.notify();
            });
            let mut over = false;
            while !over {
                let mut batch = Vec::new();
                let mut bytes = 0;
                let mut next = events.next().await;
                loop {
                    match next {
                        Some(event) => {
                            if let ExecEvent::Output(output) = &event {
                                bytes += output.len();
                            }
                            over = matches!(event, ExecEvent::Ended(_));
                            batch.push(event);
                        }
                        None => {
                            over = true;
                            batch.push(ExecEvent::Ended(ExecEnd::Lost));
                        }
                    }
                    if over || bytes >= BATCH {
                        break;
                    }
                    let Some(ready) = events.next().now_or_never() else {
                        break;
                    };
                    next = ready;
                }
                if this.update(cx, |this, cx| this.apply(batch, cx)).is_err() {
                    return;
                }
                if bytes >= BATCH {
                    yield_now().await;
                }
            }
        }));
        cx.notify();
    }

    fn apply(&mut self, events: Vec<ExecEvent>, cx: &mut Context<Self>) {
        for event in events {
            match event {
                ExecEvent::Opened => {
                    // Only now: a session that does not open leaves the last screen.
                    let (columns, rows) = self.term.size();
                    self.term = new_terminal(columns, rows);
                    self.drag = None;
                    self.opened = true;
                    self.state = State::Open;
                    self.tell_size();
                }
                ExecEvent::Output(bytes) if matches!(self.state, State::Open) => {
                    self.term.write(&bytes);
                    self.reply();
                }
                ExecEvent::Output(_) => {}
                ExecEvent::Ended(end) => {
                    if let ExecEnd::ReadOnly(access) = &end {
                        self.access = access.clone();
                        cx.emit(TerminalEvent::Refused);
                    }
                    // As after Ctrl-D or `exit`. Any other end is explained.
                    let left = match (&end, self.last_sent) {
                        (ExecEnd::Exited(code), Some((byte, at))) => {
                            let now = cx.background_executor().now();
                            !KILLED.contains(code)
                                || byte == CTRL_D && now.duration_since(at) < CTRL_D_COUNTS
                        }
                        _ => false,
                    };
                    if left {
                        cx.emit(TerminalEvent::Left);
                    }
                    self.state = State::Ended(end);
                    self.input = None;
                    self.preedit = None;
                    (self.notice, self.asked, self.leaving) = (None, None, None);
                }
            }
        }
        cx.notify();
    }

    /// Reads what this terminal may do again, for its badge after the setting
    /// changed in this or another window.
    pub(crate) fn refresh_access(&mut self, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        let task = cx.spawn(async move |this, cx| {
            let (access, production) = cx
                .background_spawn(
                    async move { (backend.access().await, backend.production().await) },
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.access != access || this.production != production {
                    this.access = access;
                    this.production = production;
                    cx.notify();
                }
            });
        });
        self.access_task = Some(task);
    }

    // The shell may already be running while we check the Pod UID again.
    pub(crate) fn has_ended(&self) -> bool {
        matches!(self.state, State::Ended(_))
    }

    pub(crate) fn is_open(&self) -> bool {
        matches!(self.state, State::Open)
    }

    /// Queues `input`, unless the session is not open or takes no more.
    fn send(&mut self, input: ExecInput) -> bool {
        self.is_open()
            && self
                .input
                .as_mut()
                .is_some_and(|queue| queue.try_send(input).is_ok())
    }

    /// What the terminal itself answers, such as where the cursor is. A
    /// container that does not read goes without.
    fn reply(&mut self) {
        let replies = self.term.take_replies();
        if !replies.is_empty() {
            self.send(ExecInput::Bytes(replies));
        }
    }

    /// Repeated with each drawing until it is taken.
    fn tell_size(&mut self) {
        let (columns, rows) = self.term.size();
        if self.told != Some((columns, rows)) && self.send(ExecInput::Resize { columns, rows }) {
            self.told = Some((columns, rows));
        }
    }

    /// Sends what the user typed or pasted.
    fn type_bytes(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if bytes.is_empty() || !self.is_open() {
            return;
        }
        (self.notice, self.asked, self.leaving) = (None, None, None);
        self.term.clear_selection();
        self.term.scroll(Scroll::End);
        let last = bytes.last().copied();
        if self.send(ExecInput::Bytes(bytes)) {
            self.last_sent = last.map(|byte| (byte, cx.background_executor().now()));
        } else {
            self.notice = Some("The container is not reading. The last keys were not sent.".into());
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        // Cmd keys are the app's, and a composition has its own.
        if stroke.modifiers.platform || self.preedit.is_some() {
            return;
        }
        if self.has_ended() {
            // Not the Enter that ended it, still held.
            if stroke.key == "enter" && !event.is_held {
                cx.stop_propagation();
                self.revision = None; // Enter after an end starts anew
                self.connect(cx);
            }
            return;
        }
        let mods = Mods {
            ctrl: stroke.modifiers.control,
            alt: stroke.modifiers.alt,
            shift: stroke.modifiers.shift,
        };
        // Anything else is text, and comes through the input handler.
        if let Some(key) = key(&stroke.key, mods.ctrl) {
            cx.stop_propagation();
            let bytes = self.term.encode_key(key, mods);
            self.type_bytes(bytes, cx);
        }
    }

    fn paste(&mut self, _: &TerminalPaste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        if !self.is_open() {
            return;
        }
        let breaks = text.replace("\r\n", "\n").matches(['\n', '\r']).count();
        let confirmed = matches!(&self.asked, Some((asked, true)) if *asked == text);
        if breaks > 0 && !self.term.takes_pasted_lines() && !confirmed {
            // Asked again by a held key, it stays asked.
            if self.asked.as_ref().is_none_or(|(asked, _)| *asked != text) {
                self.asked = Some((text, false));
            }
            self.leaving = None; // one question at a time: its warning would hide this
            let enters = if breaks == 1 {
                "Enter once".into()
            } else {
                format!("Enter {breaks} times")
            };
            self.notice = Some(format!(
                "Not pasted yet: this text would press {enters}, running what it says. Let go of \
                 Cmd, then press Cmd-V again to paste it."
            ));
            cx.notify();
            return;
        }
        let bytes = self.term.paste(&text);
        self.type_bytes(bytes, cx);
    }

    fn copy(&mut self, _: &TerminalCopy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.term.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn scroll_page(&mut self, lines: isize, cx: &mut Context<Self>) {
        let page = isize::try_from(self.term.size().1).unwrap_or(1);
        self.term.scroll(Scroll::Lines(lines * (page - 1).max(1)));
        cx.notify();
    }

    fn page_up(&mut self, _: &TerminalPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.scroll_page(-1, cx);
    }

    fn page_down(&mut self, _: &TerminalPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.scroll_page(1, cx);
    }

    fn scrolled(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.wheel += event.delta.pixel_delta(self.cell.height).y;
        let lines = (self.wheel / self.cell.height).trunc();
        if lines != 0. {
            self.wheel -= self.cell.height * lines;
            self.term.scroll(Scroll::Lines(-lines as isize));
            cx.notify();
        }
    }

    /// The cell under a place in the window, or the nearest.
    fn cell_at(&self, at: gpui_kit::Point<Pixels>) -> Point {
        let (columns, rows) = self.term.size();
        let from = at - self.area.origin;
        let cell = |offset: Pixels, step: Pixels, count: u16| {
            ((offset / step).floor().max(0.) as u16).min(count.saturating_sub(1))
        };
        self.term.point(
            cell(from.x, self.cell.width, columns),
            cell(from.y, self.cell.height, rows),
        )
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let at = self.cell_at(event.position);
        self.drag = None;
        match event.click_count {
            2 => self.term.select_word(at),
            3.. => self.term.select_line(at),
            _ => {
                self.term.clear_selection();
                self.drag = Some(at);
            }
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None; // let go outside the window
        }
        let at = self.cell_at(event.position);
        // Within its first cell a drag is still a click.
        if let Some(from) = self.drag
            && (from != at || self.term.selected_text().is_some())
        {
            self.term.select(from, at);
            cx.notify();
        }
    }

    /// Cmd is up, so its next press is a new one.
    pub(crate) fn cmd_up(&mut self) {
        if let Some(let_go) = &mut self.leaving {
            *let_go = true;
        }
        if let Some((_, let_go)) = &mut self.asked {
            *let_go = true;
        }
    }

    /// Warn once even if the connection is still opening.
    fn close(&mut self, _: &TerminalClose, _: &mut Window, cx: &mut Context<Self>) {
        self.ask_to_close(true, cx);
    }

    fn ask_to_close(&mut self, by_key: bool, cx: &mut Context<Self>) {
        if self.has_ended() || self.leaving == Some(true) {
            cx.emit(TerminalEvent::Closed { by_key });
        } else if self.leaving.is_none() {
            self.leaving = Some(false);
            (self.notice, self.asked) = (None, None);
        }
        cx.notify();
    }

    /// The same by mouse, which holds nothing down.
    pub(crate) fn close_click(&mut self, cx: &mut Context<Self>) {
        self.ask_to_close(false, cx);
        if let Some(let_go) = &mut self.leaving {
            *let_go = true;
        }
    }

    /// Resizes the grid to fill `area`, at least one cell each way.
    fn fit(&mut self, area: Bounds<Pixels>, cx: &mut Context<Self>) {
        self.area = area;
        let count = |room: Pixels, step: Pixels| (room / step).floor().max(1.) as u16;
        let columns = count(area.size.width, self.cell.width);
        let rows = count(area.size.height, self.cell.height);
        if (columns, rows) != self.term.size() {
            let cell = CellPx {
                width: f32::from(self.cell.width).round() as u32,
                height: f32::from(self.cell.height).round() as u32,
            };
            if self.term.resize(columns, rows, cell).is_ok() {
                self.reply();
                cx.notify();
            }
        }
        self.tell_size();
    }

    /// The name of its tab, and the line below. The Pod comes first: many
    /// containers are called `app`, and a narrow tab cuts off the rest.
    pub(crate) fn tab(&self) -> (String, String) {
        let ended = match self.state {
            State::Ended(_) => "ended, ",
            _ => "",
        };
        let place = format!("{ended}{}, {}", self.request.container, self.context);
        (self.request.pod.name.clone(), place)
    }

    pub(crate) fn header(&self) -> String {
        let pod = &self.request.pod;
        format!(
            "Cluster {}   Namespace {}   Pod {}   Container {}",
            self.context, pod.namespace, pod.name, self.request.container
        )
    }

    fn status(&self) -> String {
        if self.leaving.is_some() {
            if matches!(self.state, State::Connecting) {
                return "Connecting… Cmd-W again closes this tab. A shell may keep running in the container.".into();
            }
            return "This session is open. Cmd-W again leaves its shell running in the container; \
                    Ctrl-D ends it."
                .into();
        }
        if let Some(notice) = &self.notice {
            return notice.clone();
        }
        let back = self.term.scrolled_back();
        match &self.state {
            State::Connecting => "Connecting\u{2026}".into(),
            State::Ended(ExecEnd::ReadOnly(access)) => {
                let why = if self.opened {
                    ended(access)
                } else {
                    refusal(access)
                };
                format!("{why} Enter tries again.")
            }
            State::Ended(end) => end_text(end),
            State::Open if back > 0 => {
                let lines = if back == 1 { "line" } else { "lines" };
                format!("{back} {lines} back. Cmd-Down or typing returns to the newest.")
            }
            State::Open => "Connected. Keys go to the container.".into(),
        }
    }

    fn level(&self) -> Level {
        if self.leaving.is_some() || self.notice.is_some() {
            return Level::Warning;
        }
        match &self.state {
            State::Connecting | State::Open | State::Ended(ExecEnd::Exited(0)) => Level::Neutral,
            State::Ended(ExecEnd::NoShell | ExecEnd::Failed(_)) => Level::Bad,
            State::Ended(_) => Level::Warning,
        }
    }

    /// What this terminal may do, as last read.
    pub fn access(&self) -> &Access {
        &self.access
    }

    pub fn summary(&mut self) -> TerminalSummary {
        TerminalSummary {
            header: self.header(),
            status: self.status(),
            level: self.level(),
            screen: self.term.snapshot(),
            access: self.access.clone(),
            production: self.production,
        }
    }

    /// The window place of a cell in the view.
    pub fn place(&self, x: u16, y: u16) -> gpui_kit::Point<Pixels> {
        self.area.origin + cell_origin(self.cell, x, y) + point(px(1.), px(1.))
    }
}

fn new_terminal(columns: u16, rows: u16) -> Terminal {
    // It fails only without memory or for a size of zero.
    Terminal::new(columns, rows).expect("libghostty terminal")
}

/// Lets other work on this thread go first.
async fn yield_now() {
    let mut yielded = false;
    futures::future::poll_fn(|cx| {
        if std::mem::replace(&mut yielded, true) {
            return std::task::Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    })
    .await;
}

/// The key named `name`, unless it types text.
fn key(name: &str, ctrl: bool) -> Option<Key> {
    Some(match name {
        "enter" => Key::Enter,
        "backspace" => Key::Backspace,
        "tab" => Key::Tab,
        "escape" => Key::Escape,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "insert" => Key::Insert,
        "delete" => Key::Delete,
        "space" if ctrl => Key::Char(' '),
        _ => {
            let mut chars = name.chars();
            match (chars.next()?, chars.as_str()) {
                ('f', number) if !number.is_empty() => Key::Function(number.parse().ok()?),
                (c, "") if ctrl && c.is_ascii() => Key::Char(c),
                _ => return None,
            }
        }
    })
}

fn end_text(end: &ExecEnd) -> String {
    let text = match end {
        ExecEnd::Exited(0) => "The shell ended.".into(),
        ExecEnd::Exited(code) => format!("The shell ended with code {code}."),
        ExecEnd::NoShell => return "This container has no shell (sh) to open.".into(),
        ExecEnd::NotRunning => "The container is not running.".into(),
        ExecEnd::Gone => return pod_text(&LogEnd::Gone),
        ExecEnd::Replaced => return pod_text(&LogEnd::Replaced),
        ExecEnd::Lost => "The connection broke. What ran may still be running.".into(),
        ExecEnd::Failed(failure) => format!("{}.", failure_message(failure)),
        ExecEnd::ReadOnly(_) => return "Read-only.".into(),
    };
    format!("{text} Enter opens a new session.")
}

/// Top-left of a cell, relative to the first.
fn cell_origin(cell: Size<Pixels>, x: u16, y: u16) -> gpui_kit::Point<Pixels> {
    point(cell.width * f32::from(x), cell.height * f32::from(y))
}

/// Text drawn at a column of its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub column: u16,
    pub text: String,
    pub run: TextRun,
}

/// A stretch of cells with a background of its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Patch {
    pub column: u16,
    pub columns: u16,
    pub color: Hsla,
}

/// What to draw for a row. A glyph from another font may be wider or narrower
/// than its cells, so each such one is placed by itself: nothing before a
/// character can move it. Only plain ASCII, which the font has, is joined.
pub fn row_parts(row: &Row) -> (Vec<Patch>, Vec<Piece>) {
    let mut patches: Vec<Patch> = Vec::new();
    let mut pieces: Vec<Piece> = Vec::new();
    // Where the last piece ends, if it can be added to.
    let mut open = None;
    for (column, cell) in (0u16..).zip(&row.cells) {
        let selected = row
            .selected
            .is_some_and(|(from, to)| (from..=to).contains(&column));
        let (color, background) = colors(cell, selected);
        if let Some(color) = background {
            match patches.last_mut() {
                Some(last) if last.color == color && last.column + last.columns == column => {
                    last.columns += 1;
                }
                _ => patches.push(Patch {
                    column,
                    columns: 1,
                    color,
                }),
            }
        }
        if cell.wide_tail || cell.invisible {
            continue;
        }
        let plain = cell.text.len() <= 1 && cell.text.is_ascii();
        let lined = cell.underline || cell.strikethrough;
        if matches!(cell.text.as_str(), "" | " ") && !lined {
            continue;
        }
        let run = text_run(cell, color);
        let same = |last: &Piece| {
            TextRun {
                len: run.len,
                ..last.run.clone()
            } == run
        };
        match pieces.last_mut() {
            Some(last) if plain && open == Some(column) && same(last) => {
                last.text.push_str(cell.glyph());
                last.run.len = last.text.len();
            }
            _ => pieces.push(Piece {
                column,
                text: cell.glyph().to_owned(),
                run,
            }),
        }
        open = plain.then_some(column + 1);
    }
    (patches, pieces)
}

fn colors(cell: &Cell, selected: bool) -> (Hsla, Option<Hsla>) {
    let color = |color: Rgb| rgb(u32::from_be_bytes([0, color.0, color.1, color.2])).into();
    let mut front: Hsla = cell.fg.map_or(rgb(FOREGROUND).into(), color);
    let mut back = cell.bg.map(color);
    if cell.inverse {
        let behind = back.unwrap_or(rgb(BACKGROUND).into());
        back = Some(std::mem::replace(&mut front, behind));
    }
    if cell.faint {
        front = front.opacity(0.6);
    }
    if selected {
        back = Some(rgb(SELECTION).into());
        if cell.inverse {
            front = rgb(FOREGROUND).into(); // or it may be dark on dark
        }
    }
    (front, back)
}

fn text_run(cell: &Cell, color: Hsla) -> TextRun {
    let mut font = font(FONT);
    if cell.bold {
        font.weight = FontWeight::BOLD;
    }
    if cell.italic {
        font.style = FontStyle::Italic;
    }
    TextRun {
        len: cell.glyph().len(),
        font,
        color,
        background_color: None,
        underline: cell.underline.then(|| UnderlineStyle {
            thickness: px(1.),
            ..Default::default()
        }),
        strikethrough: cell.strikethrough.then(|| StrikethroughStyle {
            thickness: px(1.),
            ..Default::default()
        }),
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = self.term.snapshot();
        self.cursor = screen.cursor;
        let close = icon_button(
            "terminal-close",
            IconName::X,
            "Close",
            Some("\u{2318}W"),
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.close_click(cx);
        }));

        let rows: Vec<_> = screen.rows.iter().map(row_parts).collect();
        let strength = if self.focus.is_focused(window) {
            0.5
        } else {
            0.2
        };
        let shown = screen.cursor_visible && self.is_open();
        let cursor = screen.cursor.filter(|_| shown);
        let preedit = self.preedit.clone().zip(screen.cursor);
        let (view, focus, cell) = (cx.entity(), self.focus.clone(), self.cell);
        let paint = move |bounds: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
            window.handle_input(&focus, ElementInputHandler::new(bounds, view.clone()), cx);
            let at = |x, y| bounds.origin + cell_origin(cell, x, y);
            let wide = |columns: u16| size(cell.width * f32::from(columns), cell.height);
            let text = |piece: &Piece, y, window: &mut Window, cx: &mut App| {
                let runs = [piece.run.clone()];
                let line = window.text_system().shape_line(
                    piece.text.clone().into(),
                    FONT_SIZE,
                    &runs,
                    None,
                );
                let origin = at(piece.column, y);
                // A glyph that cannot be drawn leaves its cell empty.
                let _ = line.paint(origin, cell.height, TextAlign::Left, None, window, cx);
                line.width
            };
            for (y, (patches, _)) in (0u16..).zip(&rows) {
                for patch in patches {
                    let area = Bounds::new(at(patch.column, y), wide(patch.columns));
                    window.paint_quad(fill(area, patch.color));
                }
            }
            if let Some((x, y)) = cursor {
                let color = Hsla::from(rgb(FOREGROUND)).opacity(strength);
                window.paint_quad(fill(Bounds::new(at(x, y), wide(1)), color));
            }
            for (y, (_, pieces)) in (0u16..).zip(&rows) {
                for piece in pieces {
                    text(piece, y, window, cx);
                }
            }
            if let Some((composed, (x, y))) = preedit {
                let marked = Cell {
                    text: composed,
                    underline: true,
                    ..Cell::default()
                };
                let piece = Piece {
                    column: x,
                    run: text_run(&marked, rgb(FOREGROUND).into()),
                    text: marked.text,
                };
                let line = window.text_system().shape_line(
                    piece.text.clone().into(),
                    FONT_SIZE,
                    std::slice::from_ref(&piece.run),
                    None,
                );
                let area = Bounds::new(at(x, y), size(line.width, cell.height));
                window.paint_quad(fill(area, rgb(BACKGROUND)));
                text(&piece, y, window, cx);
            }
            // The size is known only now, and the view is in use until later.
            cx.defer(move |cx| view.update(cx, |view, cx| view.fit(bounds, cx)));
        };

        v_flex()
            .size_full()
            .child(
                view_head(cx)
                    // One line, and no name above it: the room is the shell's.
                    .py(px(5.))
                    .child(
                        target_text("terminal-target", rems(9.), self.header())
                            .flex_1()
                            .min_w_0(),
                    )
                    .children(policy::production_badge(
                        "terminal-production",
                        self.production,
                        cx,
                    ))
                    .child(policy::badge(
                        "terminal-policy",
                        &self.access,
                        &self.store,
                        cx,
                    ))
                    .child(close),
            )
            // Always there, or the grid would change size with each message.
            // The longest takes two lines in a small window.
            .child(
                note("terminal-status", self.level(), self.status(), cx).h(px(
                    if window.viewport_size().width < px(1_000.) {
                        52.
                    } else {
                        32.
                    },
                )),
            )
            .child(
                div()
                    .id("terminal")
                    .debug_selector(|| "terminal".into())
                    .key_context("Terminal")
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::key_down))
                    .on_action(cx.listener(Self::close))
                    .on_action(cx.listener(Self::copy))
                    .on_action(cx.listener(Self::paste))
                    .on_action(cx.listener(Self::page_up))
                    .on_action(cx.listener(Self::page_down))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_scroll(cx.listener(Self::scrolled))
                    .flex_1()
                    .min_h_0()
                    .p_1()
                    .overflow_hidden()
                    .bg(rgb(BACKGROUND))
                    .child(canvas(|_, _, _| (), paint).size_full()),
            )
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.preedit
            .as_ref()
            .map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.preedit = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A key's own control character is no text. It arrives here when
        // nothing else took the key, such as an Enter during a composition.
        if !text.is_empty() && text.chars().all(char::is_control) {
            return;
        }
        self.preedit = None;
        self.type_bytes(text.as_bytes().to_vec(), cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit = (!text.is_empty() && self.is_open()).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // The list of candidates goes next to the cursor.
        let (x, y) = self.cursor.unwrap_or((0, 0));
        let origin = bounds.origin + cell_origin(self.cell, x, y);
        Some(Bounds::new(origin, self.cell))
    }

    fn character_index_for_point(
        &mut self,
        _: gpui_kit::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
