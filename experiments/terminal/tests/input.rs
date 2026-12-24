use kybernetra_terminal_lab::input::{Key, Mods, PasteError, echo, encode_text};
use kybernetra_terminal_lab::vt::Terminal;

fn term() -> Terminal {
    Terminal::new(20, 5).expect("terminal")
}

const NONE: Mods = Mods {
    ctrl: false,
    alt: false,
    shift: false,
};

#[test]
fn enter_and_ctrl_c() {
    let mut t = term();
    assert_eq!(t.encode_key(Key::Enter, NONE), b"\r");
    let ctrl = Mods { ctrl: true, ..NONE };
    assert_eq!(t.encode_key(Key::Char('c'), ctrl), b"\x03");
}

#[test]
fn arrow_up_follows_cursor_key_mode() {
    let mut t = term();
    assert_eq!(t.encode_key(Key::ArrowUp, NONE), b"\x1b[A");
    t.write(b"\x1b[?1h");
    assert_eq!(t.encode_key(Key::ArrowUp, NONE), b"\x1bOA");
}

#[test]
fn thai_text_is_utf8() {
    assert_eq!(encode_text("ก"), [0xE0, 0xB8, 0x81]);
}

#[test]
fn plain_paste_passes_through() {
    assert_eq!(term().paste("kubectl"), Ok(b"kubectl".to_vec()));
}

#[test]
fn bracketed_paste_is_framed() {
    let mut t = term();
    t.write(b"\x1b[?2004h");
    assert_eq!(
        t.paste("get pods"),
        Ok(b"\x1b[200~get pods\x1b[201~".to_vec())
    );
}

#[test]
fn multiline_paste_without_bracketing_is_refused() {
    let mut t = term();
    assert_eq!(t.paste("a\nb"), Err(PasteError::Unsafe));
    assert!(t.take_replies().is_empty());
}

#[test]
fn paste_rejects_bracket_end_injection() {
    let mut t = term();
    t.write(b"\x1b[?2004h");
    assert_eq!(t.paste("x\x1b[201~rm"), Err(PasteError::Unsafe));
}

#[test]
fn echo_line_discipline() {
    assert_eq!(echo(b"ab\r", b""), b"ab\r\n");
    assert_eq!(echo(b"a\x7fb", b"<erase>"), b"a<erase>b");
    assert_eq!(echo(b"\x03", b""), b"^C\r\n");
    assert_eq!(echo(b"\x1b[A", b""), b"");
    assert_eq!(echo(b"\x1b[200~hi\x1b[201~", b""), b"hi");
}

#[test]
fn multiline_paste_is_refused_even_when_bracketed() {
    // ghostty_paste_is_safe ignores modes; Task 5 records this policy.
    let mut t = term();
    t.write(b"\x1b[?2004h");
    assert_eq!(t.paste("a\nb"), Err(PasteError::Unsafe));
}

#[test]
fn echo_drops_osc_and_dcs_strings() {
    assert_eq!(echo(b"\x1b]0;title\x07x", b""), b"x");
    assert_eq!(echo(b"\x1b]0;title\x1b\\y", b""), b"y");
    assert_eq!(echo(b"\x1bPq#0\x1b\\z", b""), b"z");
}

#[test]
fn backspace_erases_a_whole_wide_character() {
    let mut t = term();
    t.write("ab漢".as_bytes());
    let erase = t.backspace_echo();
    assert_eq!(erase, b"\x08\x08  \x08\x08");
    t.write(&echo(b"\x7f", &erase));
    let screen = t.snapshot();
    assert_eq!(screen.cursor, Some((2, 0)));
    assert_eq!(screen.rows[0].text(), "ab");
    assert_eq!(t.backspace_echo(), b"\x08 \x08");
}

#[test]
fn backspace_at_the_right_margin_erases_the_last_character() {
    // 4 columns: a full row leaves the cursor on the last cell with a pending wrap.
    for (typed, left, x) in [
        ("abcd", "abc", 3),
        ("ab漢", "ab", 2),
        ("a漢x", "a漢", 3),
        ("a漢", "a", 1),
    ] {
        let mut t = Terminal::new(4, 3).expect("terminal");
        t.write(typed.as_bytes());
        let erase = t.backspace_echo();
        t.write(&echo(b"\x7f", &erase));
        let screen = t.snapshot();
        assert_eq!(screen.rows[0].text(), left, "{typed}: text");
        assert_eq!(screen.cursor, Some((x, 0)), "{typed}: cursor");

        t.write(b"z");
        let screen = t.snapshot();
        assert_eq!(screen.rows[0].text(), format!("{left}z"), "{typed}: retype");
        assert_eq!(screen.rows[1].text(), "", "{typed}: no wrap");
    }
}
