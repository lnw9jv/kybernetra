//! One Pod's log view: what it holds and how it is drawn. `shell` opens and
//! closes it and owns the keys.

use std::cell::Cell;
use std::ops::Range;

use gpui_kit::assets::IconName;
use gpui_kit::component::v_flex;
use gpui_kit::{
    AnyElement, Context, Div, InteractiveElement as _, IntoElement as _,
    ListHorizontalSizingBehavior, ParentElement as _, Pixels, ScrollEvent, ScrollHandle,
    ScrollStrategy, Stateful, StatefulInteractiveElement as _, Styled as _, Task,
    UniformListScrollHandle, Window, div, point, prelude::FluentBuilder as _, px, rems,
    uniform_list,
};
use kybernetra::health::Level;
use kybernetra::logs::{Container, LogBuffer, LogEnd, LogEvent};
use kybernetra::topology::ObjectRef;

use crate::chooser;
use crate::shell::{
    LogsClose, LogsContainers, LogsFollow, LogsPrevious, Shell, failure_message, target_text,
};
use crate::theme::selected;
use crate::ui::{button, icon_button, note, subject, view_head};

/// Every log line has this height, so dropped lines can be scrolled past exactly.
const LOG_ROW: Pixels = px(18.);
/// The space on each side of a log line.
const LOG_PAD: Pixels = px(12.);
const LOG_FONT: &str = "Menlo";
/// How far Left and Right move.
const SIDEWAYS: Pixels = px(80.);

/// What the log view says, readable without a window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogSummary {
    pub header: String,
    /// The containers to choose from, while choosing.
    pub choosing: Option<Vec<String>>,
    pub lines: Vec<String>,
    /// Whether the newest line is kept in view.
    pub following: bool,
    pub status: Option<String>,
    pub level: Level,
}

/// The stream on screen.
pub(crate) struct Reading {
    pub container: usize,
    pub previous: bool,
    pub buffer: LogBuffer,
    pub end: Option<LogEnd>,
    pub following: bool,
    /// Why `p` showed nothing new. Lines do not clear it: a busy log would
    /// hide it at once.
    pub notice: Option<String>,
    /// The widest line drawn so far, which is how far the view scrolls
    /// sideways. It never shrinks, or the view would jump as lines pass.
    pub width: Cell<Pixels>,
}

pub(crate) struct LogPane {
    /// Never changes: the view is of this Pod until it closes.
    pub pod: ObjectRef,
    context: String,
    pub containers: Vec<Container>,
    /// The chooser's highlight, while it is open.
    pub choosing: Option<usize>,
    chooser_scroll: ScrollHandle,
    pub reading: Option<Reading>,
    /// Why the containers could not be read.
    pub failed: Option<LogEnd>,
    pub scroll: UniformListScrollHandle,
    /// Dropping it closes whatever is being read.
    pub task: Option<Task<()>>,
    /// The read of the containers that `p` or `c` started.
    pub check: Option<Task<()>>,
}

impl LogPane {
    pub fn new(context: String, pod: ObjectRef) -> Self {
        LogPane {
            pod,
            context,
            containers: Vec::new(),
            choosing: None,
            chooser_scroll: ScrollHandle::new(),
            reading: None,
            failed: None,
            scroll: UniformListScrollHandle::new(),
            task: None,
            check: None,
        }
    }

    /// Opens or moves the chooser, keeping its highlight in view.
    pub fn choose(&mut self, ix: Option<usize>) {
        self.choosing = ix;
        if let Some(ix) = ix {
            self.chooser_scroll.scroll_to_item(ix);
        }
    }

    pub fn apply(&mut self, event: LogEvent) {
        let Some(reading) = &mut self.reading else {
            return;
        };
        match event {
            LogEvent::Lines(lines) => {
                let mut dropped = 0;
                for line in lines {
                    dropped += reading.buffer.push(&line);
                }
                // A held view stays on the same lines when old ones leave.
                if !reading.following && dropped > 0 {
                    self.scroll_by(px(0.), LOG_ROW * dropped as f32);
                }
            }
            LogEvent::Ended(end) => {
                reading.end = Some(end);
                reading.notice = None;
            }
        }
    }

    /// Moves the list by `x` and `y`; positive goes back towards the start.
    /// The far end is clamped to what was last drawn.
    fn scroll_by(&self, x: Pixels, y: Pixels) {
        let handle = self.scroll.0.borrow().base_handle.clone();
        let (at, max) = (handle.offset(), handle.max_offset());
        handle.set_offset(point(
            (at.x + x).max(-max.x).min(px(0.)),
            (at.y + y).max(-max.y).min(px(0.)),
        ));
    }

    /// One line, or one screenful, up or down. Going up stops following.
    pub fn scroll_lines(&mut self, down: bool, page: bool) {
        let handle = self.scroll.0.borrow().base_handle.clone();
        let step = if page {
            (handle.bounds().size.height - LOG_ROW).max(LOG_ROW)
        } else {
            LOG_ROW
        };
        if let Some(reading) = &mut self.reading {
            reading.following &= down;
        }
        self.scroll_by(px(0.), if down { -step } else { step });
    }

    pub fn scroll_sideways(&self, right: bool) {
        self.scroll_by(if right { -SIDEWAYS } else { SIDEWAYS }, px(0.));
    }

    pub fn offset(&self) -> gpui_kit::Point<Pixels> {
        self.scroll.0.borrow().base_handle.offset()
    }

    fn header(&self) -> String {
        let mut header = format!(
            "Cluster {}   Namespace {}   Pod {}",
            self.context, self.pod.namespace, self.pod.name
        );
        if let Some(reading) = &self.reading {
            if let Some(container) = self.containers.get(reading.container) {
                header += &format!("   Container {}", container.name);
            }
            if reading.previous {
                header += "   (previous run)";
            }
            // Or a held log would look like a quiet container.
            if !reading.following {
                header += "   (held: Follow shows the newest)";
            }
        }
        header
    }

    fn status(&self) -> Option<String> {
        if let Some(end) = &self.failed {
            return Some(end_text(end));
        }
        if self.choosing.is_some() {
            return None;
        }
        let Some(reading) = &self.reading else {
            return Some("Loading\u{2026}".into());
        };
        let waiting = reading.end.is_none() && reading.buffer.is_empty();
        let dropped = reading.buffer.dropped();
        let mut parts: Vec<String> = [
            reading.notice.clone(),
            reading.end.as_ref().map(end_text),
            waiting.then(|| "Waiting for output\u{2026}".into()),
            (dropped > 0).then(|| format!("{dropped} older lines dropped")),
        ]
        .into_iter()
        .flatten()
        .collect();
        // `p` and the stream can find the same thing out.
        parts.dedup();
        (!parts.is_empty()).then(|| parts.join("   "))
    }

    fn level(&self) -> Level {
        let reading = self.reading.as_ref();
        let ended = reading.and_then(|reading| reading.end.as_ref());
        match self.failed.as_ref().or(ended) {
            Some(end) => end_level(end),
            None if reading.is_some_and(|reading| reading.notice.is_some()) => Level::Warning,
            None => Level::Neutral,
        }
    }

    pub fn summary(&self) -> LogSummary {
        LogSummary {
            header: self.header(),
            choosing: self
                .choosing
                .map(|_| self.containers.iter().map(chooser::label).collect()),
            lines: self.reading.as_ref().map_or_else(Vec::new, |reading| {
                (0..reading.buffer.len())
                    .filter_map(|i| reading.buffer.line(i))
                    .map(str::to_owned)
                    .collect()
            }),
            following: self.reading.as_ref().is_some_and(|r| r.following),
            status: self.status(),
            level: self.level(),
        }
    }

    /// Widens the view to the lines about to be drawn. Only they are measured:
    /// characters have no width that can be told without the font, and
    /// measuring every line kept would be slow.
    fn measure(&self, reading: &Reading, window: &Window) {
        let len = reading.buffer.len();
        let rows = (window.viewport_size().height / LOG_ROW) as usize + 2;
        let first = if reading.following {
            len.saturating_sub(rows)
        } else {
            (-self.offset().y / LOG_ROW) as usize
        };
        let mut style = window.text_style();
        style.font_family = LOG_FONT.into();
        let size = style.font_size.to_pixels(window.rem_size());
        for line in (first..len.min(first + rows)).filter_map(|ix| reading.buffer.line(ix)) {
            let run = style.to_run(line.len());
            let line = window
                .text_system()
                .layout_line(line, size, &[run], None)
                .width;
            let width = line.ceil() + LOG_PAD * 2.;
            reading.width.set(reading.width.get().max(width));
        }
    }

    /// The lines in `range`, each one row high.
    pub fn rows(&self, range: Range<usize>) -> Vec<Div> {
        let Some(reading) = &self.reading else {
            return Vec::new();
        };
        range
            .filter_map(|ix| {
                let line = reading.buffer.line(ix)?;
                Some(
                    div()
                        .debug_selector(move || format!("log-line-{ix}"))
                        .h(LOG_ROW)
                        .min_w(reading.width.get())
                        .px(LOG_PAD)
                        // As a block the row would be measured no wider than the list.
                        .flex()
                        .whitespace_nowrap()
                        .child(line.to_owned()),
                )
            })
            .collect()
    }

    pub fn render(
        &self,
        window: &Window,
        cx: &mut Context<Shell>,
        policy: Option<AnyElement>,
    ) -> Div {
        let close = icon_button("logs-close", IconName::X, "Close", Some("esc"), cx)
            .on_click(cx.listener(|this, _, window, cx| this.logs_close(&LogsClose, window, cx)));
        let reading = self.reading.as_ref().filter(|_| self.choosing.is_none());
        let actions = reading.map(|reading| {
            let on =
                |button: Stateful<Div>, on: bool| button.when(on, |button| button.bg(selected(cx)));
            [
                on(
                    button(
                        "logs-follow",
                        IconName::ArrowDownToLine,
                        "Follow",
                        Some("f"),
                        cx,
                    ),
                    reading.following,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.logs_follow(&LogsFollow, window, cx);
                })),
                on(
                    button(
                        "logs-previous",
                        IconName::RotateCcwClock,
                        "Previous run",
                        Some("p"),
                        cx,
                    ),
                    reading.previous,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.logs_previous(&LogsPrevious, window, cx);
                })),
                button("logs-containers", IconName::Box, "Container", Some("c"), cx).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.logs_containers(&LogsContainers, window, cx)
                    }),
                ),
            ]
        });
        let body = match (self.choosing, &self.reading) {
            (Some(highlight), _) => chooser::rows(
                "log-container",
                &self.containers,
                highlight,
                &self.chooser_scroll,
                |this, ix, _, cx| this.read_log(ix, false, cx),
                cx,
            ),
            (None, Some(reading)) => {
                if reading.following && !reading.buffer.is_empty() {
                    self.scroll
                        .scroll_to_item(reading.buffer.len() - 1, ScrollStrategy::Bottom);
                }
                self.measure(reading, window);
                let list = uniform_list(
                    "log-lines",
                    reading.buffer.len(),
                    cx.processor(|this, range, _, _| this.log_rows(range)),
                )
                // Long lines scroll sideways. Every row is as wide as the widest
                // measured, so the list may take its width from any of them.
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .debug_selector(|| "log-view".into())
                .size_full()
                .font_family(LOG_FONT)
                .track_scroll(&self.scroll);
                div()
                    .flex_1()
                    .min_h_0()
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                        this.log_wheel(event.delta.pixel_delta(LOG_ROW).y > px(0.), cx)
                    }))
                    .child(list)
                    .into_any_element()
            }
            (None, None) => div().into_any_element(),
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                view_head(cx)
                    .child(subject(
                        self.pod.name.clone(),
                        target_text("log-header", rems(9.), self.header()),
                        cx,
                    ))
                    .children(policy)
                    .children(actions.into_iter().flatten())
                    .child(close),
            )
            .child(body)
            // Below the lines, where a log that ended is read last.
            .children(
                self.status()
                    .map(|status| note("log-status", self.level(), status, cx)),
            )
    }
}

fn end_level(end: &LogEnd) -> Level {
    match end {
        LogEnd::Finished | LogEnd::Stopped => Level::Neutral,
        LogEnd::Interrupted | LogEnd::Restarted | LogEnd::Replaced | LogEnd::Gone => Level::Warning,
        LogEnd::Failed(_) => Level::Bad,
    }
}

pub(crate) fn end_text(end: &LogEnd) -> String {
    match end {
        LogEnd::Finished => "Log ended.".into(),
        LogEnd::Stopped => "Log ended: the container stopped.".into(),
        LogEnd::Interrupted => "The log stream ended while the container is still running. \
                                Press r to open it again."
            .into(),
        LogEnd::Restarted => "The container restarted. Previous run shows what came \
                              before; press r to open the current one."
            .into(),
        LogEnd::Replaced => "Replaced: a different Pod now has this name.".into(),
        LogEnd::Gone => "Missing: this Pod no longer exists.".into(),
        LogEnd::Failed(failure) => failure_message(failure),
    }
}
