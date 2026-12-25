use kybernetra_terminal::{Key, Mods, Terminal};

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
fn other_keys() {
    let mut t = term();
    let (shift, alt) = (
        Mods {
            shift: true,
            ..NONE
        },
        Mods { alt: true, ..NONE },
    );
    let ctrl = Mods { ctrl: true, ..NONE };
    for (key, mods, bytes) in [
        (Key::Backspace, NONE, &b"\x7f"[..]),
        (Key::Backspace, alt, b"\x1b\x7f"),
        (Key::Tab, NONE, b"\t"),
        (Key::Tab, shift, b"\x1b[Z"),
        (Key::Escape, NONE, b"\x1b"),
        (Key::ArrowLeft, ctrl, b"\x1b[1;5D"),
        (Key::Home, NONE, b"\x1b[H"),
        (Key::End, NONE, b"\x1b[F"),
        (Key::PageUp, NONE, b"\x1b[5~"),
        (Key::PageDown, NONE, b"\x1b[6~"),
        (Key::Insert, NONE, b"\x1b[2~"),
        (Key::Delete, NONE, b"\x1b[3~"),
        (Key::Function(1), NONE, b"\x1bOP"),
        (Key::Function(12), NONE, b"\x1b[24~"),
        (Key::Function(13), NONE, b""),
        (Key::Char('d'), ctrl, b"\x04"),
        (Key::Char(' '), ctrl, b"\x00"),
        (Key::Char('['), ctrl, b"\x1b"),
        (Key::Char('\\'), ctrl, b"\x1c"),
        (Key::Char(']'), ctrl, b"\x1d"),
    ] {
        assert_eq!(t.encode_key(key, mods), bytes, "{key:?} {mods:?}");
    }
}

#[test]
fn pasted_lines_are_framed_only_when_asked_for() {
    let mut t = term();
    assert!(!t.takes_pasted_lines());
    assert_eq!(t.paste("get ก"), "get ก".as_bytes());
    assert_eq!(t.paste("a\r\nb\nc\r"), b"a\rb\rc\r");
    t.write(b"\x1b[?2004h");
    assert!(t.takes_pasted_lines());
    assert_eq!(t.paste("a\nb"), b"\x1b[200~a\nb\x1b[201~");
    assert!(t.take_replies().is_empty());
}

/// Or it could end its frame, and what follows would be typed.
#[test]
fn pasted_text_cannot_press_keys() {
    let mut t = term();
    assert_eq!(t.paste("a\x1b[201~\x03\x04\u{9b}b\tc"), b"a[201~b\tc");
    t.write(b"\x1b[?2004h");
    assert_eq!(t.paste("x\x1b[201~rm\n"), b"\x1b[200~x[201~rm\n\x1b[201~");
    assert_eq!(t.paste("\x1b"), b"");
}

/// Shells take the newer form of these for text, and end up with `;2;13~` in
/// the command.
#[test]
fn a_program_gets_newer_key_forms_only_when_it_asks() {
    let shift = Mods {
        shift: true,
        ..NONE
    };
    let ctrl = Mods { ctrl: true, ..NONE };
    let both = Mods {
        ctrl: true,
        ..shift
    };
    let ctrl_alt = Mods { alt: true, ..ctrl };
    let mut t = term();
    for (key, mods, bytes) in [
        (Key::Enter, shift, &b"\r"[..]),
        (Key::Enter, ctrl, b"\r"),
        (Key::Enter, both, b"\r"),
        (Key::Enter, Mods { alt: true, ..shift }, b"\x1b\r"),
        (Key::Tab, ctrl, b"\t"),
        (Key::Tab, both, b"\x1b[Z"),
        (Key::Escape, shift, b"\x1b"),
        (Key::Escape, ctrl, b"\x1b"),
        (Key::Char('i'), ctrl, b"\t"),
        (Key::Char('m'), ctrl, b"\r"),
        (Key::Char('m'), both, b"\r"),
        (Key::Char('m'), ctrl_alt, b"\x1b\r"),
        (Key::Char(';'), ctrl, b";"),
        (Key::Char('-'), ctrl, b"-"),
        (Key::Char('_'), ctrl, b"\x1f"),
    ] {
        assert_eq!(t.encode_key(key, mods), bytes, "{key:?} {mods:?}");
    }
    // No key a user can press with Ctrl or Shift looks like that.
    for c in ' '..='~' {
        for mods in [ctrl, both, ctrl_alt] {
            let sent = t.encode_key(Key::Char(c), mods);
            assert!(sent.len() <= 2, "{c:?} {mods:?}: {sent:?}");
        }
    }

    for (ask, enter, bracket) in [
        ("\x1b[>4;2m", &b"\x1b[27;2;13~"[..], None),
        ("\x1b[>1u", b"\x1b[13;2u", Some(&b"\x1b[91;5u"[..])),
    ] {
        let mut t = term();
        t.write(ask.as_bytes());
        assert_eq!(t.encode_key(Key::Enter, shift), enter, "{ask:?}");
        if let Some(bracket) = bracket {
            assert_eq!(t.encode_key(Key::Char('['), ctrl), bracket, "{ask:?}");
        }
        t.write(b"\x1b[>4m\x1b[<u");
        assert_eq!(
            t.encode_key(Key::Enter, shift),
            b"\r",
            "taken back: {ask:?}"
        );
    }
}
