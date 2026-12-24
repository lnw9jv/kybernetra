use kybernetra_terminal_lab::fixtures::DEMO;
use kybernetra_terminal_lab::vt::{CellPx, Terminal, VtError};

fn term() -> Terminal {
    Terminal::new(20, 5).expect("terminal")
}

#[test]
fn plain_text_lands_in_cells() {
    let mut t = term();
    t.write(b"hi");
    let screen = t.snapshot();
    assert_eq!(screen.rows[0].text(), "hi");
    assert_eq!(screen.cursor, Some((2, 0)));
}

#[test]
fn sgr_bold_green_is_styled() {
    let mut t = term();
    t.write(b"\x1b[1;32mok\x1b[0m!");
    let row = &t.snapshot().rows[0];
    assert!(row.cells[0].bold);
    assert!(row.cells[0].fg.is_some());
    assert_ne!(row.cells[0].fg, row.cells[2].fg);
}

#[test]
fn thai_combining_marks_share_one_cell() {
    let mut t = term();
    t.write("ที่".as_bytes());
    let screen = t.snapshot();
    assert_eq!(screen.rows[0].text(), "ที่");
    assert_eq!(screen.cursor, Some((1, 0)));
}

#[test]
fn cjk_is_two_columns() {
    let mut t = term();
    t.write("漢x".as_bytes());
    let screen = t.snapshot();
    assert!(screen.rows[0].cells[1].wide_tail);
    assert_eq!(screen.rows[0].text(), "漢x");
    assert_eq!(screen.cursor, Some((3, 0)));
}

#[test]
fn zwj_emoji_with_mode_2027_is_two_columns() {
    let mut t = term();
    t.write("\x1b[?2027h👩‍💻".as_bytes());
    assert_eq!(t.snapshot().cursor, Some((2, 0)));
}

#[test]
fn resize_reflows_primary_screen() {
    let mut t = term();
    t.write(&[b'a'; 30]);
    assert_eq!(t.snapshot().rows[1].text().len(), 10);

    t.resize(
        40,
        5,
        CellPx {
            width: 8,
            height: 16,
        },
    )
    .unwrap();
    let screen = t.snapshot();
    assert_eq!(screen.rows[0].text().len(), 30);
    assert_eq!(screen.rows[1].text(), "");
}

#[test]
fn resize_rejects_zero() {
    let mut t = term();
    let cell = CellPx {
        width: 8,
        height: 16,
    };
    assert_eq!(t.resize(0, 5, cell), Err(VtError::ZeroSize));
    assert_eq!(t.size(), (20, 5));
}

#[test]
fn replies_are_captured_not_displayed() {
    let mut t = term();
    t.write(b"\x1b[6n");
    assert_eq!(t.take_replies(), b"\x1b[1;1R");
    assert_eq!(t.snapshot().rows[0].text(), "");
}

#[test]
fn drop_frees_terminal() {
    let t = term();
    let alive = t.alive();
    drop(t);
    assert!(alive.upgrade().is_none());
}

#[test]
fn demo_fixture_renders_without_replies() {
    let mut t = Terminal::new(80, 24).expect("terminal");
    t.write(DEMO);
    assert!(t.take_replies().is_empty());
    let screen = t.snapshot();
    assert!(screen.rows.iter().any(|row| row.text().contains("สวัสดี")));
}

#[test]
fn demo_alignment_markers_are_at_column_20() {
    let mut t = Terminal::new(80, 24).expect("terminal");
    t.write(DEMO);
    let screen = t.snapshot();
    let markers: Vec<usize> = screen
        .rows
        .iter()
        .filter_map(|row| row.cells.iter().position(|cell| cell.text == "|"))
        .collect();
    assert_eq!(markers, vec![20, 20, 20, 20]);
}

#[test]
fn hidden_cursor_keeps_position_for_ime() {
    let mut t = term();
    t.write(b"hi\x1b[?25l");
    let screen = t.snapshot();
    assert!(!screen.cursor_visible);
    assert_eq!(screen.cursor, Some((2, 0)));

    t.write(b"\x1b[?25h");
    assert!(t.snapshot().cursor_visible);
}

/// The view swaps the colors of an inverse cell itself, so they must arrive
/// as the program set them.
#[test]
fn an_inverse_cell_keeps_its_colors_unswapped() {
    let mut t = term();
    t.write(b"\x1b[31;44ma\x1b[7mb");
    let row = &t.snapshot().rows[0];
    let (plain, inverse) = (&row.cells[0], &row.cells[1]);
    assert!(inverse.inverse && !plain.inverse);
    assert!(plain.fg.is_some() && plain.bg.is_some());
    assert_eq!((inverse.fg, inverse.bg), (plain.fg, plain.bg));
}
