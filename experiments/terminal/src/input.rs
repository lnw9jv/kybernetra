//! Keyboard, text, and paste encoding, plus a synthetic echo "tty".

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
    Char(char),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteError {
    /// Contains a line break or the bracketed-paste end sequence.
    Unsafe,
}

/// Committed text (typing or IME) goes to the pty as plain UTF-8.
pub fn encode_text(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

/// Stand-in for a pty in cooked mode: turns input bytes into what a shell would echo.
/// A DEL (backspace) echoes as `erase`, which [`Terminal::backspace_echo`] builds
/// from the screen as a line editor would.
pub fn echo(input: &[u8], erase: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < input.len() {
        match input[i] {
            b'\r' => out.extend_from_slice(b"\r\n"),
            0x7f => out.extend_from_slice(erase),
            0x03 => out.extend_from_slice(b"^C\r\n"),
            0x1b => {
                // Drop escape sequences: string sequences (OSC, DCS, SOS, PM, APC,
                // up to BEL or ST), CSI (incl. paste brackets), SS3, or ESC + one byte.
                i += 1;
                match input.get(i) {
                    Some(b']' | b'P' | b'X' | b'^' | b'_') => {
                        i += 1;
                        while i < input.len()
                            && input[i] != 0x07
                            && !(input[i] == 0x1b && input.get(i + 1) == Some(&b'\\'))
                        {
                            i += 1;
                        }
                        if input.get(i) == Some(&0x1b) {
                            i += 1; // the `\` of ST
                        }
                    }
                    Some(b'[') => {
                        i += 1;
                        while i < input.len() && !(0x40..=0x7e).contains(&input[i]) {
                            i += 1;
                        }
                    }
                    Some(b'O') => i += 1,
                    _ => {}
                }
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    out
}

impl Terminal {
    /// Encodes one key press with the terminal's current modes (e.g. DECCKM).
    pub fn encode_key(&mut self, key: Key, mods: Mods) -> Vec<u8> {
        let (code, ch) = match key {
            Key::Enter => (GHOSTTY_KEY_ENTER, None),
            Key::Backspace => (GHOSTTY_KEY_BACKSPACE, None),
            Key::Tab => (GHOSTTY_KEY_TAB, None),
            Key::Escape => (GHOSTTY_KEY_ESCAPE, None),
            Key::ArrowUp => (GHOSTTY_KEY_ARROW_UP, None),
            Key::ArrowDown => (GHOSTTY_KEY_ARROW_DOWN, None),
            Key::ArrowLeft => (GHOSTTY_KEY_ARROW_LEFT, None),
            Key::ArrowRight => (GHOSTTY_KEY_ARROW_RIGHT, None),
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

    /// Encodes clipboard text for the pty, framed when bracketed paste (2004) is on.
    /// Refuses text libghostty considers able to inject commands.
    pub fn paste(&mut self, text: &str) -> Result<Vec<u8>, PasteError> {
        if !unsafe { ghostty_paste_is_safe(text.as_ptr().cast(), text.len()) } {
            return Err(PasteError::Unsafe);
        }
        let mut mode = GhosttyTerminalModeConfig {
            mode: MODE_BRACKETED_PASTE,
            value: false,
        };
        unsafe {
            ghostty_terminal_get(self.raw, GHOSTTY_TERMINAL_DATA_MODE, (&raw mut mode).cast())
        };

        // ghostty_paste_encode rewrites its input in place. paste.h promises that
        // encoding the rewritten data again gives the same result, so the sizing
        // call and the real call may share this buffer.
        let mut data = text.as_bytes().to_vec();
        let mut needed = 0;
        let mut out = Vec::new();
        unsafe {
            ghostty_paste_encode(
                data.as_mut_ptr().cast(),
                data.len(),
                mode.value,
                ptr::null_mut(),
                0,
                &mut needed,
            );
            out.resize(needed, 0);
            let mut written = 0;
            if ghostty_paste_encode(
                data.as_mut_ptr().cast(),
                data.len(),
                mode.value,
                out.as_mut_ptr(),
                out.len(),
                &mut written,
            ) != GHOSTTY_SUCCESS
            {
                return Err(PasteError::Unsafe);
            }
            out.truncate(written);
        }
        Ok(out)
    }
}
