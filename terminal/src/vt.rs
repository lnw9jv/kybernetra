//! Safe, owned wrapper over a libghostty-vt terminal and its render state.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;

use crate::ffi::*;

/// DEC private mode 2027, grapheme clustering.
const MODE_GRAPHEMES: GhosttyMode = 2027;

// style.h flag macros are casts, which bindgen cannot evaluate.
const STYLE_BOLD: u16 = 1 << 0;
const STYLE_ITALIC: u16 = 1 << 1;
const STYLE_FAINT: u16 = 1 << 2;
const STYLE_INVERSE: u16 = 1 << 4;
const STYLE_INVISIBLE: u16 = 1 << 5;
const STYLE_STRIKETHROUGH: u16 = 1 << 6;
const STYLE_UNDERLINE_MASK: u16 = 0x7 << 8;

/// Pixel size of one cell, passed to libghostty for size reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellPx {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VtError {
    ZeroSize,
    Ffi(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    /// Second column of a wide character. Do not render.
    pub wide_tail: bool,
    /// `None` means the terminal's default color.
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub inverse: bool,
    /// Written so as not to be seen.
    pub invisible: bool,
}

impl Cell {
    /// What to draw for this cell: a space when empty. Wide tails draw nothing.
    pub fn glyph(&self) -> &str {
        if self.text.is_empty() {
            " "
        } else {
            &self.text
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub cells: Vec<Cell>,
    /// First and last selected column.
    pub selected: Option<(u16, u16)>,
}

impl Row {
    /// Visible text: wide tails skipped, empty cells as spaces, trailing space trimmed.
    pub fn text(&self) -> String {
        let mut text = String::new();
        for cell in self.cells.iter().filter(|cell| !cell.wide_tail) {
            text.push_str(cell.glyph());
        }
        text.truncate(text.trim_end().len());
        text
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Screen {
    pub cols: u16,
    pub rows: Vec<Row>,
    /// `(x, y)` in the viewport, when the cursor is in it. Kept while hidden,
    /// because IME candidate windows still anchor to it.
    pub cursor: Option<(u16, u16)>,
    /// DECTCEM (`ESC[?25l` hides the cursor).
    pub cursor_visible: bool,
}

/// A cell counted from the oldest line kept, so it stays put when the view
/// scrolls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: u16,
    pub y: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    /// Lines, back when negative.
    Lines(isize),
    /// To the newest line, where output shows.
    End,
}

/// How much scrollback is kept: whichever limit is reached first.
const SCROLLBACK_LINES: usize = 10_000;
const SCROLLBACK_BYTES: usize = 16 * 1024 * 1024;

/// One libghostty terminal. Raw pointers keep it `!Send`.
pub struct Terminal {
    pub(crate) raw: GhosttyTerminal,
    pub(crate) keys: GhosttyKeyEncoder,
    pub(crate) key_event: GhosttyKeyEvent,
    render: GhosttyRenderState,
    row_iter: GhosttyRenderStateRowIterator,
    row_cells: GhosttyRenderStateRowCells,
    /// Bytes the terminal wants to send to the pty, appended by `on_write_pty`.
    /// Owned through a raw pointer so the callback's alias stays valid.
    replies: *mut Vec<u8>,
}

fn check(result: GhosttyResult) -> Result<(), VtError> {
    if result == GHOSTTY_SUCCESS {
        Ok(())
    } else {
        Err(VtError::Ffi(result))
    }
}

unsafe extern "C" fn on_write_pty(
    _terminal: GhosttyTerminal,
    userdata: *mut c_void,
    data: *const u8,
    len: usize,
) {
    if userdata.is_null() || data.is_null() || len == 0 {
        return;
    }
    // SAFETY: userdata is the Terminal's reply buffer, alive while the terminal is.
    unsafe {
        (*userdata.cast::<Vec<u8>>()).extend_from_slice(std::slice::from_raw_parts(data, len))
    };
}

impl Terminal {
    pub fn new(cols: u16, rows: u16) -> Result<Terminal, VtError> {
        if cols == 0 || rows == 0 {
            return Err(VtError::ZeroSize);
        }
        // Built empty first so Drop frees whatever was created if a later step fails.
        let mut terminal = Terminal {
            raw: ptr::null_mut(),
            keys: ptr::null_mut(),
            key_event: ptr::null_mut(),
            render: ptr::null_mut(),
            row_iter: ptr::null_mut(),
            row_cells: ptr::null_mut(),
            replies: Box::into_raw(Box::default()),
        };
        unsafe {
            check(ghostty_terminal_new(
                ptr::null(),
                &mut terminal.raw,
                cols,
                rows,
            ))?;
            check(ghostty_key_encoder_new(ptr::null(), &mut terminal.keys))?;
            check(ghostty_key_event_new(ptr::null(), &mut terminal.key_event))?;
            check(ghostty_render_state_new(ptr::null(), &mut terminal.render))?;
            check(ghostty_render_state_row_iterator_new(
                ptr::null(),
                &mut terminal.row_iter,
            ))?;
            check(ghostty_render_state_row_cells_new(
                ptr::null(),
                &mut terminal.row_cells,
            ))?;
            check(ghostty_terminal_set(
                terminal.raw,
                GHOSTTY_TERMINAL_OPT_USERDATA,
                terminal.replies.cast::<c_void>(),
            ))?;
            let write_pty: GhosttyTerminalWritePtyFn = Some(on_write_pty);
            check(ghostty_terminal_set(
                terminal.raw,
                GHOSTTY_TERMINAL_OPT_WRITE_PTY,
                write_pty.map_or(ptr::null(), |f| f as *const c_void),
            ))?;
            for (option, limit) in [
                (GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES, SCROLLBACK_LINES),
                (GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, SCROLLBACK_BYTES),
            ] {
                check(ghostty_terminal_set(
                    terminal.raw,
                    option,
                    (&raw const limit).cast(),
                ))?;
            }
            // Joined emoji are one character, as in Ghostty itself.
            let graphemes = GhosttyTerminalModeConfig {
                mode: MODE_GRAPHEMES,
                value: true,
            };
            check(ghostty_terminal_set(
                terminal.raw,
                GHOSTTY_TERMINAL_OPT_MODE_DEFAULT,
                (&raw const graphemes).cast(),
            ))?;
            // Pictures are not drawn, so none are kept. A library built
            // without them refuses the option, which is as good.
            let none: u64 = 0;
            ghostty_terminal_set(
                terminal.raw,
                GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT,
                (&raw const none).cast(),
            );
            // No clipboard, title or link callback is set: output asks in vain.
        }
        Ok(terminal)
    }

    /// Feeds program output (VT bytes) to the terminal.
    pub fn write(&mut self, bytes: &[u8]) {
        unsafe { ghostty_terminal_vt_write(self.raw, bytes.as_ptr(), bytes.len()) };
    }

    pub fn resize(&mut self, cols: u16, rows: u16, cell: CellPx) -> Result<(), VtError> {
        if cols == 0 || rows == 0 {
            return Err(VtError::ZeroSize);
        }
        check(unsafe { ghostty_terminal_resize(self.raw, cols, rows, cell.width, cell.height) })
    }

    pub fn size(&self) -> (u16, u16) {
        let mut cols: u16 = 0;
        let mut rows: u16 = 0;
        unsafe {
            ghostty_terminal_get(self.raw, GHOSTTY_TERMINAL_DATA_COLS, (&raw mut cols).cast());
            ghostty_terminal_get(self.raw, GHOSTTY_TERMINAL_DATA_ROWS, (&raw mut rows).cast());
        }
        (cols, rows)
    }

    /// Bytes the terminal produced for the pty since the last call (e.g. DSR replies).
    pub fn take_replies(&mut self) -> Vec<u8> {
        // SAFETY: replies is owned by self and only touched from this thread.
        unsafe { std::mem::take(&mut *self.replies) }
    }

    pub fn scroll(&mut self, to: Scroll) {
        let mut behavior = GhosttyTerminalScrollViewport::default();
        match to {
            Scroll::Lines(delta) => {
                behavior.tag = GHOSTTY_TERMINAL_SCROLL_VIEWPORT_DELTA;
                behavior.value.delta = delta;
            }
            Scroll::End => behavior.tag = GHOSTTY_TERMINAL_SCROLL_VIEWPORT_BOTTOM,
        }
        unsafe { ghostty_terminal_scroll_viewport(self.raw, behavior) };
    }

    fn scrollbar(&self) -> GhosttyTerminalScrollbar {
        let mut bar = GhosttyTerminalScrollbar::default();
        unsafe {
            ghostty_terminal_get(
                self.raw,
                GHOSTTY_TERMINAL_DATA_SCROLLBAR,
                (&raw mut bar).cast(),
            )
        };
        bar
    }

    /// How many lines the view is above the newest.
    pub fn scrolled_back(&self) -> u64 {
        let bar = self.scrollbar();
        bar.total.saturating_sub(bar.offset + bar.len)
    }

    /// The cell at a place in the view.
    pub fn point(&self, x: u16, y: u16) -> Point {
        let y = self.scrollbar().offset.saturating_add(y.into());
        Point {
            x,
            y: u32::try_from(y).unwrap_or(u32::MAX),
        }
    }

    fn grid_ref(&self, point: Point) -> Option<GhosttyGridRef> {
        let at = GhosttyPoint {
            tag: GHOSTTY_POINT_TAG_SCREEN,
            value: GhosttyPointValue {
                coordinate: GhosttyPointCoordinate {
                    x: point.x,
                    y: point.y,
                },
            },
        };
        let mut found = GhosttyGridRef::default();
        let result = unsafe { ghostty_terminal_grid_ref(self.raw, at, &mut found) };
        (result == GHOSTTY_SUCCESS).then_some(found)
    }

    fn set_selection(&mut self, selection: Option<&GhosttySelection>) {
        let value = selection.map_or(ptr::null(), |s| ptr::from_ref(s).cast());
        // SAFETY: the selection was made from this terminal as it is now, and
        // the library copies it.
        unsafe { ghostty_terminal_set(self.raw, GHOSTTY_TERMINAL_OPT_SELECTION, value) };
    }

    pub fn clear_selection(&mut self) {
        self.set_selection(None);
    }

    /// Selects from one cell to another, both included.
    pub fn select(&mut self, from: Point, to: Point) {
        if let (Some(start), Some(end)) = (self.grid_ref(from), self.grid_ref(to)) {
            self.set_selection(Some(&GhosttySelection {
                start,
                end,
                rectangle: false,
            }));
        }
    }

    pub fn select_word(&mut self, at: Point) {
        let Some(found) = self.grid_ref(at) else {
            return;
        };
        let options = GhosttyTerminalSelectWordOptions {
            size: size_of::<GhosttyTerminalSelectWordOptions>(),
            ref_: found,
            ..Default::default()
        };
        let mut selection = GhosttySelection::default();
        let result = unsafe { ghostty_terminal_select_word(self.raw, &options, &mut selection) };
        self.set_selection((result == GHOSTTY_SUCCESS).then_some(&selection));
    }

    pub fn select_line(&mut self, at: Point) {
        let Some(found) = self.grid_ref(at) else {
            return;
        };
        let options = GhosttyTerminalSelectLineOptions {
            size: size_of::<GhosttyTerminalSelectLineOptions>(),
            ref_: found,
            ..Default::default()
        };
        let mut selection = GhosttySelection::default();
        let result = unsafe { ghostty_terminal_select_line(self.raw, &options, &mut selection) };
        self.set_selection((result == GHOSTTY_SUCCESS).then_some(&selection));
    }

    /// The selected text, with lines the terminal wrapped joined again.
    pub fn selected_text(&self) -> Option<String> {
        let mut selection = GhosttySelection::default();
        let mut formatter: GhosttyFormatter = ptr::null_mut();
        let join = true;
        let mut bytes = Vec::new();
        unsafe {
            if ghostty_terminal_get(
                self.raw,
                GHOSTTY_TERMINAL_DATA_SELECTION,
                (&raw mut selection).cast(),
            ) != GHOSTTY_SUCCESS
                || ghostty_formatter_terminal_new(ptr::null(), &mut formatter, self.raw)
                    != GHOSTTY_SUCCESS
            {
                return None;
            }
            let mut len = 0;
            // Without its selection it would give the whole screen.
            let ready = ghostty_formatter_set(
                formatter,
                GHOSTTY_FORMATTER_OPT_SELECTION,
                (&raw const selection).cast(),
            ) == GHOSTTY_SUCCESS
                && ghostty_formatter_set(
                    formatter,
                    GHOSTTY_FORMATTER_OPT_UNWRAP,
                    (&raw const join).cast(),
                ) == GHOSTTY_SUCCESS;
            if ready {
                ghostty_formatter_format_buf(formatter, ptr::null_mut(), 0, &mut len);
                bytes.resize(len, 0);
                if ghostty_formatter_format_buf(formatter, bytes.as_mut_ptr(), len, &mut len)
                    != GHOSTTY_SUCCESS
                {
                    len = 0;
                }
                bytes.truncate(len);
            }
            ghostty_formatter_free(formatter);
        }
        let text = String::from_utf8(bytes).ok()?;
        (!text.is_empty()).then_some(text)
    }

    /// Full copy of the visible screen.
    pub fn snapshot(&mut self) -> Screen {
        let mut screen = Screen::default();
        unsafe {
            if ghostty_render_state_update(self.render, self.raw) != GHOSTTY_SUCCESS {
                return screen;
            }
            ghostty_render_state_get(
                self.render,
                GHOSTTY_RENDER_STATE_DATA_COLS,
                (&raw mut screen.cols).cast(),
            );

            let mut cursor = GhosttyRenderStateCursor {
                size: size_of::<GhosttyRenderStateCursor>(),
                ..Default::default()
            };
            if ghostty_render_state_get(
                self.render,
                GHOSTTY_RENDER_STATE_DATA_CURSOR,
                (&raw mut cursor).cast(),
            ) == GHOSTTY_SUCCESS
                && cursor.viewport_has_value
            {
                screen.cursor = Some((cursor.viewport_x, cursor.viewport_y));
                screen.cursor_visible = cursor.visible;
            }

            if ghostty_render_state_get(
                self.render,
                GHOSTTY_RENDER_STATE_DATA_ROW_ITERATOR,
                (&raw mut self.row_iter).cast(),
            ) != GHOSTTY_SUCCESS
            {
                return screen;
            }
            while ghostty_render_state_row_iterator_next(self.row_iter) {
                let mut row = Row::default();
                if ghostty_render_state_row_get(
                    self.row_iter,
                    GHOSTTY_RENDER_STATE_ROW_DATA_CELLS,
                    (&raw mut self.row_cells).cast(),
                ) == GHOSTTY_SUCCESS
                {
                    while ghostty_render_state_row_cells_next(self.row_cells) {
                        row.cells.push(read_cell(self.row_cells));
                    }
                }
                let mut selected = GhosttyRenderStateRowSelection {
                    size: size_of::<GhosttyRenderStateRowSelection>(),
                    ..Default::default()
                };
                if ghostty_render_state_row_get(
                    self.row_iter,
                    GHOSTTY_RENDER_STATE_ROW_DATA_SELECTION,
                    (&raw mut selected).cast(),
                ) == GHOSTTY_SUCCESS
                {
                    row.selected = Some((selected.start_x, selected.end_x));
                }
                screen.rows.push(row);
            }
        }
        screen
    }
}

/// Reads the current cell of a row-cells iterator.
unsafe fn read_cell(cells: GhosttyRenderStateRowCells) -> Cell {
    let get =
        |data, out: *mut c_void| unsafe { ghostty_render_state_row_cells_get(cells, data, out) };
    let mut cell = Cell::default();

    let mut small = [0u8; 64];
    let mut buffer = GhosttyBuffer {
        ptr: small.as_mut_ptr(),
        cap: small.len(),
        len: 0,
    };
    let mut result = get(
        GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_UTF8,
        (&raw mut buffer).cast(),
    );
    let mut large = Vec::new();
    if result == GHOSTTY_OUT_OF_SPACE {
        large.resize(buffer.len, 0);
        buffer = GhosttyBuffer {
            ptr: large.as_mut_ptr(),
            cap: large.len(),
            len: 0,
        };
        result = get(
            GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_UTF8,
            (&raw mut buffer).cast(),
        );
    }
    if result == GHOSTTY_SUCCESS && buffer.len > 0 {
        // SAFETY: the library wrote buffer.len bytes into buffer.ptr.
        let bytes = unsafe { std::slice::from_raw_parts(buffer.ptr, buffer.len) };
        cell.text = String::from_utf8_lossy(bytes).into_owned();
    }

    let mut raw: GhosttyCell = 0;
    if get(
        GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_RAW,
        (&raw mut raw).cast(),
    ) == GHOSTTY_SUCCESS
    {
        let mut wide: GhosttyCellWide = 0;
        unsafe { ghostty_cell_get(raw, GHOSTTY_CELL_DATA_WIDE, (&raw mut wide).cast()) };
        cell.wide_tail = wide == GHOSTTY_CELL_WIDE_SPACER_TAIL;
    }

    let mut style = GhosttyStyle::default();
    if get(
        GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_STYLE,
        (&raw mut style).cast(),
    ) == GHOSTTY_SUCCESS
    {
        cell.bold = style.flags & STYLE_BOLD != 0;
        cell.italic = style.flags & STYLE_ITALIC != 0;
        cell.faint = style.flags & STYLE_FAINT != 0;
        cell.strikethrough = style.flags & STYLE_STRIKETHROUGH != 0;
        cell.invisible = style.flags & STYLE_INVISIBLE != 0;
        cell.inverse = style.flags & STYLE_INVERSE != 0;
        cell.underline = style.flags & STYLE_UNDERLINE_MASK != 0;
    }

    let color = |data| {
        let mut rgb = GhosttyColorRgb::default();
        (get(data, (&raw mut rgb).cast()) == GHOSTTY_SUCCESS).then_some(Rgb(rgb.r, rgb.g, rgb.b))
    };
    cell.fg = color(GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_FG_COLOR);
    cell.bg = color(GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_BG_COLOR);
    cell
}

impl Drop for Terminal {
    fn drop(&mut self) {
        unsafe {
            if !self.row_cells.is_null() {
                ghostty_render_state_row_cells_free(self.row_cells);
            }
            if !self.row_iter.is_null() {
                ghostty_render_state_row_iterator_free(self.row_iter);
            }
            if !self.key_event.is_null() {
                ghostty_key_event_free(self.key_event);
            }
            if !self.keys.is_null() {
                ghostty_key_encoder_free(self.keys);
            }
            if !self.render.is_null() {
                ghostty_render_state_free(self.render);
            }
            if !self.raw.is_null() {
                ghostty_terminal_free(self.raw);
            }
            drop(Box::from_raw(self.replies));
        }
    }
}
