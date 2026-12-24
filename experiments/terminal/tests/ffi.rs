use std::ptr;

use kybernetra_terminal_lab::{ffi, library_version};

#[test]
fn links_libghostty_vt_1_1_0() {
    let version = library_version();
    assert!(
        version.starts_with("1.1."),
        "linked libghostty-vt {version}"
    );
}

#[test]
fn raw_terminal_has_requested_size() {
    unsafe {
        let mut terminal: ffi::GhosttyTerminal = ptr::null_mut();
        assert_eq!(
            ffi::ghostty_terminal_new(ptr::null(), &mut terminal, 80, 24),
            ffi::GHOSTTY_SUCCESS
        );

        let mut cols: u16 = 0;
        let mut rows: u16 = 0;
        assert_eq!(
            ffi::ghostty_terminal_get(
                terminal,
                ffi::GHOSTTY_TERMINAL_DATA_COLS,
                (&raw mut cols).cast()
            ),
            ffi::GHOSTTY_SUCCESS
        );
        assert_eq!(
            ffi::ghostty_terminal_get(
                terminal,
                ffi::GHOSTTY_TERMINAL_DATA_ROWS,
                (&raw mut rows).cast()
            ),
            ffi::GHOSTTY_SUCCESS
        );
        assert_eq!((cols, rows), (80, 24));

        ffi::ghostty_terminal_free(terminal);
    }
}
