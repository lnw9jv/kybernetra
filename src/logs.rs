//! What a container's log is made of, and how much of it is kept. No I/O.

use std::collections::VecDeque;

use crate::session::Failure;
use crate::topology::{ContainerKind, ObjectRef};

/// How many lines a stream starts with.
pub const TAIL_LINES: i64 = 1_000;
pub const MAX_LINES: usize = 10_000;
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_LINE_BYTES: usize = 16 * 1024;
const CUT_MARK: &str = " \u{2026} (cut)";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    pub kind: ContainerKind,
    pub restarts: u32,
    /// Why it has not started, as a plain word such as `ImagePullBackOff`.
    pub waiting: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogRequest {
    pub pod: ObjectRef,
    pub container: String,
    pub previous: bool,
}

/// Why no more lines are coming.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogEnd {
    /// The stream ended and there is nothing more to say about why.
    Finished,
    /// The container is not running.
    Stopped,
    /// The stream ended under a container that is still running.
    Interrupted,
    Restarted,
    /// A different Pod (new UID) has the name now.
    Replaced,
    Gone,
    Failed(Failure),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogEvent {
    Lines(Vec<String>),
    Ended(LogEnd),
}

/// A line as plain text: escape sequences and control characters are what a
/// terminal would obey, and a log may hold anything.
pub fn clean(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    // Once one string sequence has no end, none after it has: stop looking.
    let mut endless = false;
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                // CSI: parameters, then one final byte.
                Some('[') => {
                    while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
                    chars.next_if(|c| ('@'..='~').contains(c));
                }
                // String sequences, ended by BEL or ESC \. Without an end, only
                // the two characters that open one are dropped.
                Some(']' | 'P' | 'X' | '^' | '_') if !endless => {
                    let mut rest = chars.clone();
                    endless = true;
                    while let Some(c) = rest.next() {
                        if c == '\x07' || (c == '\x1b' && rest.next_if_eq(&'\\').is_some()) {
                            chars = rest;
                            endless = false;
                            break;
                        }
                    }
                }
                // Intermediates, then one final byte, as in `ESC ( B`.
                Some(' '..='/') => {
                    chars.find(|c| !(' '..='/').contains(c));
                }
                _ => {}
            },
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// The newest lines of one stream, bounded by count and by size.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogBuffer {
    lines: VecDeque<String>,
    bytes: usize,
    dropped: usize,
}

impl LogBuffer {
    /// Adds a line and returns how many old ones had to go.
    pub fn push(&mut self, raw: &str) -> usize {
        let mut line = clean(raw);
        // A reader that cut the line leaves it just over the limit.
        if raw.len() > MAX_LINE_BYTES || line.len() > MAX_LINE_BYTES {
            line.truncate(line.floor_char_boundary(MAX_LINE_BYTES));
            line.push_str(CUT_MARK);
        }
        // Or removed escapes and the cut-off tail stay allocated, uncounted.
        line.shrink_to_fit();
        self.bytes += line.len();
        self.lines.push_back(line);
        let before = self.dropped;
        while self.lines.len() > MAX_LINES || self.bytes > MAX_BYTES {
            let Some(old) = self.lines.pop_front() else {
                break;
            };
            self.bytes -= old.len();
            self.dropped += 1;
        }
        self.dropped - before
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn line(&self, index: usize) -> Option<&str> {
        self.lines.get(index).map(String::as_str)
    }

    /// How many lines have been dropped so far.
    pub fn dropped(&self) -> usize {
        self.dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `MAX_BYTES` counts text, so a kept line must not hold on to more.
    #[test]
    fn a_kept_line_holds_no_spare_memory() {
        let mut buffer = LogBuffer::default();
        buffer.push(&format!("{}x", "\x1b[0m".repeat(4_000)));
        buffer.push(&"a".repeat(4 * MAX_LINE_BYTES));
        for line in &buffer.lines {
            assert!(line.capacity() <= line.len() + 8, "{}", line.capacity());
        }
    }
}
