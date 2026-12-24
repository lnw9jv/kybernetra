//! GPUI view that draws a libghostty-vt render snapshot and feeds input back
//! through the synthetic echo tty.

use std::ops::Range;
use std::sync::Weak;

use gpui_kit::{
    App, Bounds, Context, ElementInputHandler, EntityInputHandler, FocusHandle, FontStyle,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent,
    ParentElement as _, Pixels, Render, SharedString, Size, Styled as _, StyledText, TextRun,
    UTF16Selection, UnderlineStyle, Window, actions, canvas, div, font, point, px, rgb, size,
};

use crate::fixtures::DEMO;
use crate::input::{Key, Mods, PasteError, echo, encode_text};
use crate::vt::{CellPx, Rgb, Row, Screen, Terminal};

actions!(terminal_lab, [Paste]);

const FONT_FAMILY: &str = "Menlo";
const FONT_SIZE: Pixels = px(14.);
const CELL_HEIGHT: Pixels = px(18.);
const FOREGROUND: u32 = 0xd8dee9;
const BACKGROUND: u32 = 0x1d2128;

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("cmd-v", Paste, Some("Terminal"))]);
}

pub struct TerminalView {
    term: Terminal,
    focus: FocusHandle,
    cell: Size<Pixels>,
    /// IME composition text; shown at the cursor, never sent until committed.
    preedit: Option<String>,
    status: Option<SharedString>,
    /// Cursor from the last rendered snapshot, for IME placement.
    last_cursor: Option<(u16, u16)>,
}

impl TerminalView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut term = Terminal::new(80, 24).expect("libghostty terminal");
        term.write(DEMO);
        let font_id = window.text_system().resolve_font(&font(FONT_FAMILY));
        let width = window
            .text_system()
            .advance(font_id, FONT_SIZE, 'M')
            .map(|advance| advance.width)
            .unwrap_or_default();
        // shortcut: fixed fallback when the text system reports no advance (test platform).
        let width = if width > px(0.) { width } else { px(8.4) };
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            term,
            focus,
            cell: size(width, CELL_HEIGHT),
            preedit: None,
            status: None,
            last_cursor: None,
        }
    }

    pub fn screen(&mut self) -> Screen {
        self.term.snapshot()
    }

    pub fn size(&self) -> (u16, u16) {
        self.term.size()
    }

    pub fn cell(&self) -> Size<Pixels> {
        self.cell
    }

    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn terminal_alive(&self) -> Weak<()> {
        self.term.alive()
    }

    /// Resizes the grid to fill `area`, at least one cell each way.
    pub fn fit(&mut self, area: Size<Pixels>) {
        let cols = (area.width / self.cell.width).floor().max(1.) as u16;
        let rows = (area.height / self.cell.height).floor().max(1.) as u16;
        if (cols, rows) != self.term.size() {
            let cell = CellPx {
                width: f32::from(self.cell.width).round() as u32,
                height: f32::from(self.cell.height).round() as u32,
            };
            // Both are >= 1, so resize cannot fail with ZeroSize.
            let _ = self.term.resize(cols, rows, cell);
        }
    }

    /// Sends bytes to the "pty". The synthetic tty echoes them back as output.
    fn send(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        // Reading the screen costs a full snapshot; only a DEL needs it.
        let erase = if bytes.contains(&0x7f) {
            self.term.backspace_echo()
        } else {
            Vec::new()
        };
        self.term.write(&echo(bytes, &erase));
        // No program reads replies in the lab; a real exec stream would get them.
        self.term.take_replies();
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        if stroke.modifiers.platform {
            return; // app shortcuts (cmd-q, cmd-v) never reach the terminal
        }
        if self.preedit.is_some() {
            return; // the IME owns Enter, Backspace, Escape, and arrows while composing
        }
        let mods = Mods {
            ctrl: stroke.modifiers.control,
            alt: stroke.modifiers.alt,
            shift: stroke.modifiers.shift,
        };
        let key = match stroke.key.as_str() {
            "enter" => Key::Enter,
            "backspace" => Key::Backspace,
            "tab" => Key::Tab,
            "escape" => Key::Escape,
            "up" => Key::ArrowUp,
            "down" => Key::ArrowDown,
            "left" => Key::ArrowLeft,
            "right" => Key::ArrowRight,
            letter
                if mods.ctrl && letter.len() == 1 && letter.as_bytes()[0].is_ascii_alphabetic() =>
            {
                Key::Char(letter.as_bytes()[0] as char)
            }
            // Printable text arrives through the input handler (IME-aware).
            _ => return,
        };
        let bytes = self.term.encode_key(key, mods);
        cx.stop_propagation();
        self.send(&bytes, cx);
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        match self.term.paste(&text) {
            Ok(bytes) => {
                self.status = None;
                self.send(&bytes, cx);
            }
            Err(PasteError::Unsafe) => {
                self.status =
                    Some("Paste refused: newline or bracketed-paste end in clipboard".into());
                cx.notify();
            }
        }
    }

    fn cursor_bounds(&self, origin: gpui_kit::Point<Pixels>) -> Bounds<Pixels> {
        let (x, y) = self.last_cursor.unwrap_or((0, 0));
        Bounds::new(origin + cell_origin(self.cell, x, y), self.cell)
    }
}

/// Top-left of grid cell (x, y), relative to the grid; shared by the cursor,
/// preedit overlay, and IME candidate window so they line up.
fn cell_origin(cell: Size<Pixels>, x: u16, y: u16) -> gpui_kit::Point<Pixels> {
    point(cell.width * x as f32, cell.height * y as f32)
}

fn row_element(row: &Row) -> StyledText {
    let (text, runs) = row_runs(row);
    StyledText::new(text).with_runs(runs)
}

/// The text of one grid row and the style of each stretch of it.
// shortcut: cell background colors are drawn only for inverse cells.
pub fn row_runs(row: &Row) -> (String, Vec<TextRun>) {
    let mut text = String::new();
    let mut runs: Vec<TextRun> = Vec::new();
    for cell in row.cells.iter().filter(|cell| !cell.wide_tail) {
        let glyph = cell.glyph();
        let paint = |color: Option<Rgb>, default: u32| -> Hsla {
            rgb(color.map_or(default, |c| {
                (c.0 as u32) << 16 | (c.1 as u32) << 8 | c.2 as u32
            }))
            .into()
        };
        let mut color = paint(cell.fg, FOREGROUND);
        let mut background_color = None;
        if cell.inverse {
            background_color = Some(color);
            color = paint(cell.bg, BACKGROUND);
        }
        let mut run_font = font(FONT_FAMILY);
        if cell.bold {
            run_font.weight = FontWeight::BOLD;
        }
        if cell.italic {
            run_font.style = FontStyle::Italic;
        }
        let underline = cell.underline.then(|| UnderlineStyle {
            thickness: px(1.),
            ..Default::default()
        });
        text.push_str(glyph);
        match runs.last_mut() {
            Some(last)
                if last.color == color
                    && last.background_color == background_color
                    && last.font == run_font
                    && last.underline == underline =>
            {
                last.len += glyph.len();
            }
            _ => runs.push(TextRun {
                len: glyph.len(),
                font: run_font,
                color,
                background_color,
                underline,
                strikethrough: None,
            }),
        }
    }
    (text, runs)
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = self.term.snapshot();
        self.last_cursor = screen.cursor;
        let entity = cx.entity();
        let focus = self.focus.clone();
        let cell = self.cell;

        let overlay = |x: u16, y: u16| {
            let at = cell_origin(cell, x, y);
            div().absolute().left(at.x).top(at.y).h(cell.height)
        };
        let cursor = screen
            .cursor
            .filter(|_| screen.cursor_visible)
            .map(|(x, y)| {
                overlay(x, y)
                    .w(cell.width)
                    .bg(Hsla::from(rgb(FOREGROUND)).opacity(0.5))
            });
        let preedit = self
            .preedit
            .clone()
            .zip(screen.cursor)
            .map(|(text, (x, y))| overlay(x, y).bg(rgb(BACKGROUND)).underline().child(text));

        div()
            .key_context("Terminal")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(Self::paste))
            .size_full()
            .relative()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(FOREGROUND))
            .font_family(FONT_FAMILY)
            .text_size(FONT_SIZE)
            .line_height(CELL_HEIGHT)
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, entity.clone()),
                            cx,
                        );
                        cx.defer(move |cx| {
                            entity.update(cx, |view, cx| {
                                let before = view.size();
                                view.fit(bounds.size);
                                if view.size() != before {
                                    cx.notify();
                                }
                            })
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(screen.rows.iter().map(|row| {
                div()
                    .h(cell.height)
                    .whitespace_nowrap()
                    .child(row_element(row))
            }))
            .children(cursor)
            .children(preedit)
            .children(self.status.clone().map(|status| {
                div()
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .px_2()
                    .bg(rgb(0x7a2e2e))
                    .child(status)
            }))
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
        if self.preedit.is_some() && !text.is_empty() && text.chars().all(char::is_control) {
            // A key's own control character (Enter's "\n") is not an IME commit;
            // GPUI falls back to it when no IME consumed the key.
            return;
        }
        self.preedit = None;
        self.send(&encode_text(text), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // IME candidate window goes next to the cursor.
        Some(self.cursor_bounds(element_bounds.origin))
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
