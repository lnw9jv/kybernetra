use kybernetra_terminal::{CellPx, Scroll, Terminal, VtError};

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
fn joined_emoji_is_one_wide_character() {
    let mut t = term();
    t.write("\x1bc👩‍💻".as_bytes());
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

/// Whatever comes before it, a program's column is that column.
#[test]
fn a_marker_after_any_script_is_at_its_column() {
    for text in [
        "ascii",
        "漢字かな",
        "👩‍💻🇹🇭👍🏽",
        "สวัสดี ที่นี่",
        "한국어",
        "e\u{301}",
    ] {
        let mut t = Terminal::new(40, 2).expect("terminal");
        t.write(format!("{text}\x1b[21G|").as_bytes());
        let row = &t.snapshot().rows[0];
        assert_eq!(row.cells[20].text, "|", "{text}");
        assert!(row.text().starts_with(text), "{text}: {}", row.text());
    }
}

fn numbered(lines: usize) -> Terminal {
    let mut t = term();
    for i in 0..lines {
        t.write(format!("\r\nline {i}").as_bytes());
    }
    t
}

#[test]
fn a_scrolled_view_stays_while_output_goes_on() {
    let mut t = numbered(50);
    assert_eq!(
        (t.scrolled_back(), t.snapshot().rows[4].text()),
        (0, "line 49".into())
    );
    t.scroll(Scroll::Lines(-10));
    assert_eq!(
        (t.scrolled_back(), t.snapshot().rows[4].text()),
        (10, "line 39".into())
    );
    t.write(b"\r\nmore");
    assert_eq!(
        (t.scrolled_back(), t.snapshot().rows[4].text()),
        (11, "line 39".into())
    );
    t.scroll(Scroll::Lines(-1000));
    assert_eq!(t.snapshot().rows[1].text(), "line 0");
    t.scroll(Scroll::End);
    assert_eq!(
        (t.scrolled_back(), t.snapshot().rows[4].text()),
        (0, "more".into())
    );
}

#[test]
fn scrollback_is_bounded() {
    let mut t = numbered(40_000);
    t.scroll(Scroll::Lines(-100_000));
    let kept = t.scrolled_back();
    assert!((7_000..12_000).contains(&kept), "{kept}");
}

#[test]
fn a_selection_is_copied_with_wrapped_lines_joined() {
    let mut t = term();
    t.write("abcdefghijklmnopqrstuvwxyz\r\nสวัสดี 漢字".as_bytes());
    assert_eq!(t.selected_text(), None);
    t.select(t.point(18, 0), t.point(1, 1));
    assert_eq!(t.selected_text().as_deref(), Some("stuv"));
    // Backwards, over a line break.
    t.select(t.point(3, 2), t.point(4, 1));
    assert_eq!(t.selected_text().as_deref(), Some("yz\nสวัสดี"));
    let rows = t.snapshot().rows;
    assert_eq!(rows[0].selected, None);
    assert!(rows[1].selected.is_some() && rows[2].selected.is_some());
    t.clear_selection();
    assert_eq!(t.selected_text(), None);
}

#[test]
fn a_word_or_line_is_selected() {
    let mut t = term();
    t.write(b"get pods now");
    t.select_word(t.point(5, 0));
    assert_eq!(t.selected_text().as_deref(), Some("pods"));
    t.select_line(t.point(5, 0));
    assert_eq!(t.selected_text().as_deref(), Some("get pods now"));
}

/// A point keeps its cell when the view scrolls under it.
#[test]
fn a_selection_may_run_over_a_scroll() {
    let mut t = numbered(20);
    let from = t.point(0, 4);
    t.scroll(Scroll::Lines(-5));
    t.select(from, t.point(0, 4));
    let text = t.selected_text().unwrap();
    assert!(
        text.starts_with("line 14\n") && text.ends_with("line 18\nl"),
        "{text}"
    );
}

/// A program may not reach the clipboard, and gets no answer about it.
#[test]
fn clipboard_and_title_sequences_do_nothing() {
    let mut t = term();
    t.write(b"\x1b]52;c;aGk=\x07\x1b]52;c;?\x07\x1b]0;title\x07\x1b[21tx");
    assert_eq!(t.snapshot().rows[0].text(), "x");
    let replies = String::from_utf8(t.take_replies()).unwrap();
    assert!(
        !replies.contains("52;") && !replies.contains("title"),
        "{replies:?}"
    );
}
