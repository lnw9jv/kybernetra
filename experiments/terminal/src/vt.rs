//! Safe, owned wrapper over a libghostty-vt terminal and its render state.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::{Arc, Weak};

use crate::ffi::*;

// style.h flag macros are casts, which bindgen cannot evaluate.
const STYLE_BOLD: u16 = 1 << 0;
const STYLE_ITALIC: u16 = 1 << 1;
const STYLE_INVERSE: u16 = 1 << 4;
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
    pub underline: bool,
    pub inverse: bool,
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
    alive: Arc<()>,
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
            alive: Arc::new(()),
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

    /// What a line editor echoes to erase the character before the cursor.
    ///
    /// Normally that is BS SP BS per column (two for a wide character). After a
    /// full row the cursor still sits on the last cell with a pending wrap, so the
    /// character to erase is *under* the cursor: erase it in place with EL, which
    /// also clears the pending wrap.
    // shortcut: no reverse wrap, so a backspace at column 0 of a soft-wrapped row
    // stops there; a real line editor (M5 exec) redraws the line itself.
    pub fn backspace_echo(&mut self) -> Vec<u8> {
        let screen = self.snapshot();
        let Some((x, y)) = screen.cursor else {
            return b"\x08 \x08".to_vec();
        };
        let tail = |x: u16| {
            screen
                .rows
                .get(y as usize)
                .and_then(|row| row.cells.get(x as usize))
                .is_some_and(|cell| cell.wide_tail)
        };
        if self.pending_wrap() {
            return if tail(x) {
                b"\x08\x1b[K".to_vec()
            } else {
                b"\x1b[K".to_vec()
            };
        }
        if x > 0 && tail(x - 1) {
            b"\x08\x08  \x08\x08".to_vec()
        } else {
            b"\x08 \x08".to_vec()
        }
    }

    fn pending_wrap(&self) -> bool {
        let mut pending = false;
        // SAFETY: raw is a live terminal; PENDING_WRAP writes one bool.
        let result = unsafe {
            ghostty_terminal_get(
                self.raw,
                GHOSTTY_TERMINAL_DATA_CURSOR_PENDING_WRAP,
                (&raw mut pending).cast(),
            )
        };
        result == GHOSTTY_SUCCESS && pending
    }

    pub fn alive(&self) -> Weak<()> {
        Arc::downgrade(&self.alive)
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
