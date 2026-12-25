//! A terminal without a window: program output in, cells and replies out, and
//! keys and pasted text to bytes. All `unsafe` code of the workspace is here,
//! around libghostty-vt. No I/O.

pub mod ffi;
mod input;
mod vt;

pub use input::{Key, Mods};
pub use vt::{Cell, CellPx, Point, Rgb, Row, Screen, Scroll, Terminal, VtError};

/// Version string reported by the linked library, e.g. `1.1.0`.
pub fn library_version() -> String {
    // SAFETY: ghostty_version returns a static NUL-terminated string.
    unsafe { std::ffi::CStr::from_ptr(ffi::ghostty_version()) }
        .to_string_lossy()
        .into_owned()
}
