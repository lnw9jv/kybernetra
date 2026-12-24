//! Standalone experiment: libghostty-vt inside a GPUI window, fed synthetic bytes.

pub mod ffi;

/// Version string reported by the linked library, e.g. `1.1.0`.
pub fn library_version() -> String {
    // SAFETY: ghostty_version returns a static NUL-terminated string.
    unsafe { std::ffi::CStr::from_ptr(ffi::ghostty_version()) }
        .to_string_lossy()
        .into_owned()
}

pub mod fixtures;
pub mod input;
pub mod view;
pub mod vt;
