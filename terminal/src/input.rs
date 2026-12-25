//! Keys and pasted text as the bytes a program expects.

use std::ptr;

use crate::ffi::*;
use crate::vt::Terminal;

/// DEC private mode 2004 (`ghostty_mode_new(2004, false)` in modes.h).
const MODE_BRACKETED_PASTE: GhosttyMode = 2004;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    Backspace,
    Tab,
    Escape,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// F1 to F12.
    Function(u8),
    /// A character held with Ctrl. Without it, text goes as it is.
    Char(char),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// How to send a key to a program that did not ask for newer key forms.
enum Known {
    Bytes(Vec<u8>),
    /// As libghostty does, with these modifiers.
    Key(Mods),
}

/// libghostty gives keys such as Shift-Enter or Ctrl-M a newer form even
/// unasked. Shells take that for text, so these go as terminals always sent them.
fn known_form(key: Key, mods: Mods) -> Known {
    match key {
        Key::Enter | Key::Escape => Known::Key(Mods {
            shift: false,
            ctrl: false,
            ..mods
        }),
        Key::Tab => Known::Key(Mods {
            ctrl: false,
            ..mods
        }),
        Key::Char(c) if mods.ctrl => {
            let byte = match c.to_ascii_uppercase() {
                c @ '@'..='_' => c as u8 & 0x1f,
                ' ' | '2' => 0,
                c @ '3'..='7' => c as u8 - b'3' + 0x1b,
                '8' => 0x7f,
                '/' => 0x1f,
                // There is no such control character.
                _ => return Known::Bytes(c.to_string().into_bytes()),
            };
            Known::Bytes(if mods.alt {
                vec![0x1b, byte]
            } else {
                vec![byte]
            })
        }
        _ => Known::Key(mods),
    }
}

impl Terminal {
    /// Whether the program asked for keys that older forms cannot tell apart.
    fn takes_newer_keys(&self) -> bool {
        let mut kitty: GhosttyKittyKeyFlags = 0;
        let mut xterm = false;
        unsafe {
            ghostty_terminal_get(
                self.raw,
                GHOSTTY_TERMINAL_DATA_KITTY_KEYBOARD_FLAGS,
                (&raw mut kitty).cast(),
            );
            ghostty_terminal_get(
                self.raw,
                GHOSTTY_TERMINAL_DATA_MODIFY_OTHER_KEYS_STATE_2,
                (&raw mut xterm).cast(),
            );
        }
        kitty != 0 || xterm
    }

    /// One key press with the terminal's current modes (e.g. DECCKM).
    pub fn encode_key(&mut self, key: Key, mods: Mods) -> Vec<u8> {
        let (key, mods) = if self.takes_newer_keys() {
            (key, mods)
        } else {
            match known_form(key, mods) {
                Known::Bytes(bytes) => return bytes,
                Known::Key(mods) => (key, mods),
            }
        };
        let (code, ch) = match key {
            Key::Enter => (GHOSTTY_KEY_ENTER, None),
            Key::Backspace => (GHOSTTY_KEY_BACKSPACE, None),
            Key::Tab => (GHOSTTY_KEY_TAB, None),
            Key::Escape => (GHOSTTY_KEY_ESCAPE, None),
            Key::ArrowUp => (GHOSTTY_KEY_ARROW_UP, None),
            Key::ArrowDown => (GHOSTTY_KEY_ARROW_DOWN, None),
            Key::ArrowLeft => (GHOSTTY_KEY_ARROW_LEFT, None),
            Key::ArrowRight => (GHOSTTY_KEY_ARROW_RIGHT, None),
            Key::Home => (GHOSTTY_KEY_HOME, None),
            Key::End => (GHOSTTY_KEY_END, None),
            Key::PageUp => (GHOSTTY_KEY_PAGE_UP, None),
            Key::PageDown => (GHOSTTY_KEY_PAGE_DOWN, None),
            Key::Insert => (GHOSTTY_KEY_INSERT, None),
            Key::Delete => (GHOSTTY_KEY_DELETE, None),
            Key::Function(n @ 1..=12) => (GHOSTTY_KEY_F1 + GhosttyKey::from(n - 1), None),
            Key::Function(_) => return Vec::new(),
            Key::Char(' ') => (GHOSTTY_KEY_SPACE, Some(' ')),
            Key::Char(c) => {
                let lower = c.to_ascii_lowercase();
                let code = if lower.is_ascii_lowercase() {
                    GHOSTTY_KEY_A + (lower as GhosttyKey - 'a' as GhosttyKey)
                } else {
                    GHOSTTY_KEY_UNIDENTIFIED
                };
                (code, Some(c))
            }
        };
        let mut bits = 0;
        if mods.shift {
            bits |= GHOSTTY_MODS_SHIFT;
        }
        if mods.ctrl {
            bits |= GHOSTTY_MODS_CTRL;
        }
        if mods.alt {
            bits |= GHOSTTY_MODS_ALT;
        }

        let mut utf8 = [0u8; 4];
        let text = ch.map_or(&[][..], |c| c.encode_utf8(&mut utf8).as_bytes());
        let mut out = [0u8; 64];
        let mut written = 0;
        let event = self.key_event;
        let result = unsafe {
            ghostty_key_encoder_set_from_terminal(self.keys, self.raw);
            ghostty_key_event_set_action(event, GHOSTTY_KEY_ACTION_PRESS);
            ghostty_key_event_set_key(event, code);
            ghostty_key_event_set_mods(event, bits as GhosttyMods);
            ghostty_key_event_set_consumed_mods(event, 0);
            ghostty_key_event_set_composing(event, false);
            ghostty_key_event_set_unshifted_codepoint(
                event,
                ch.map_or(0, |c| c.to_ascii_lowercase() as u32),
            );
            ghostty_key_event_set_utf8(
                event,
                GhosttyString {
                    ptr: text.as_ptr(),
                    len: text.len(),
                },
            );
            let result = ghostty_key_encoder_encode(
                self.keys,
                event,
                out.as_mut_ptr(),
                out.len(),
                &mut written,
            );
            // The event borrows `utf8`; clear it before the buffer goes away.
            ghostty_key_event_set_utf8(
                event,
                GhosttyString {
                    ptr: ptr::null(),
                    len: 0,
                },
            );
            result
        };
        if result == GHOSTTY_SUCCESS {
            out[..written].to_vec()
        } else {
            Vec::new()
        }
    }

    /// Whether the program takes several pasted lines as text, not as commands.
    pub fn takes_pasted_lines(&self) -> bool {
        let mut mode = GhosttyTerminalModeConfig {
            mode: MODE_BRACKETED_PASTE,
            value: false,
        };
        unsafe {
            ghostty_terminal_get(self.raw, GHOSTTY_TERMINAL_DATA_MODE, (&raw mut mode).cast())
        };
        mode.value
    }

    /// Pasted text for the program, framed when it asked for that. Control
    /// characters are left out, so the text cannot end its own frame or press
    /// a key; each line break is Enter.
    pub fn paste(&self, text: &str) -> Vec<u8> {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut data: Vec<u8> = text
            .chars()
            .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
            .collect::<String>()
            .into_bytes();
        if data.is_empty() {
            return data;
        }
        let bracketed = self.takes_pasted_lines();
        // The call that asks for the size may rewrite `data`; the same call
        // again gives the same result.
        let mut encode = |out: &mut [u8]| {
            let mut len = 0;
            let result = unsafe {
                ghostty_paste_encode(
                    data.as_mut_ptr().cast(),
                    data.len(),
                    bracketed,
                    out.as_mut_ptr().cast(),
                    out.len(),
                    &mut len,
                )
            };
            (result, len)
        };
        let mut out = vec![0; encode(&mut []).1];
        let (result, len) = encode(&mut out);
        if result != GHOSTTY_SUCCESS {
            return Vec::new();
        }
        out.truncate(len);
        out
    }
}
