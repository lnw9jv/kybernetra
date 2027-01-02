//! A synthetic shell: it echoes, knows a few commands and touches nothing.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures::channel::{mpsc, oneshot};
use futures::{FutureExt as _, Stream, StreamExt as _};
use kybernetra::cluster::{Access, Revision};
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput};

use super::Pending;
use crate::policy::Policy;

const PROMPT: &str = "\x1b[32mdemo\x1b[0m:/$ ";
/// How much `flood` prints, and how much of it at a time.
const FLOOD: usize = 50_000_000;
const CHUNK: usize = 64 * 1024;
/// A `|` follows each script at column 20, if it is drawn where it belongs.
const CHARS: &str = "ascii\x1b[21G|\r\n漢字かなカナ\x1b[21G|\r\n🙂👩‍💻🇹🇭👍🏽\x1b[21G|\r\n\
    สวัสดีครับ ที่นี่\x1b[21G|\r\n한국어 ｆｕｌｌ\x1b[21G|\r\ne\u{301}a\u{308}\x1b[21G|\r\n\
    ┌──────┐\r\n│ box  │\r\n└──────┘\r\n\
    \x1b[31mred\x1b[0m \x1b[1mbold\x1b[0m \x1b[3mitalic\x1b[0m \x1b[4munderline\x1b[0m \
    \x1b[7minverse\x1b[0m \x1b[42;30mgreen\x1b[0m\r\n";
const HELP: &str = "A synthetic shell. It touches nothing.\r\n\
    chars   scripts, emoji, lines and colors\r\n\
    echo    prints its text\r\n\
    env     two made-up variables\r\n\
    flood   50 MB of output; Ctrl-C stops it\r\n\
    size    columns and rows\r\n\
    exit    ends the session, with a code if given\r\n";

pub(super) struct Shell {
    /// Lets the session open.
    pub hold: Option<oneshot::Receiver<()>>,
    /// Queued before the shell looks at its input.
    pub out: VecDeque<ExecEvent>,
    /// What a test makes the session say.
    pub script: mpsc::UnboundedReceiver<ExecEvent>,
    pub input: mpsc::Receiver<ExecInput>,
    /// Everything received, if a test asked for it.
    pub received: Option<Arc<Mutex<Vec<ExecInput>>>>,
    pub line: Vec<u8>,
    pub size: (u16, u16),
    /// Bytes `flood` still has to print.
    pub flood: usize,
    pub ended: bool,
    pub policy: Option<Policy>,
    pub revision: Revision,
    /// Resolves when this cluster is no longer writable under `revision`.
    /// The mock has no one-second look: it ends on the in-process signal or
    /// before the next input.
    pub revoked: Option<Pin<Box<dyn Future<Output = Access> + Send>>>,
    pub _pending: Pending,
}

impl Shell {
    /// How a session begins.
    pub fn greeting() -> VecDeque<ExecEvent> {
        let text = format!("Synthetic shell. Try: help\r\n{PROMPT}");
        [ExecEvent::Opened, ExecEvent::Output(text.into())].into()
    }

    fn print(&mut self, text: impl Into<Vec<u8>>) {
        self.out.push_back(ExecEvent::Output(text.into()));
    }

    fn receive(&mut self, input: ExecInput) {
        if let Some(received) = &self.received {
            received.lock().expect("received").push(input.clone());
        }
        match input {
            ExecInput::Resize { columns, rows } => self.size = (columns, rows),
            ExecInput::Bytes(bytes) => self.typed(&bytes),
        }
    }

    fn typed(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while let Some((&byte, after)) = rest.split_first() {
            rest = after;
            match byte {
                b'\r' => {
                    self.print("\r\n");
                    let line = std::mem::take(&mut self.line);
                    self.run(&String::from_utf8_lossy(&line));
                }
                0x03 => {
                    self.line.clear();
                    self.flood = 0;
                    self.print(format!("^C\r\n{PROMPT}"));
                }
                0x04 if self.line.is_empty() => self.exit(0),
                0x7f => {
                    let line = String::from_utf8_lossy(&self.line).into_owned();
                    self.line = line[..line.char_indices().last().map_or(0, |(at, _)| at)].into();
                    // shortcut: right for a line that fits on one row.
                    let line = String::from_utf8_lossy(&self.line).into_owned();
                    self.print(format!("\r\x1b[K{PROMPT}{line}"));
                }
                // An arrow or another key it does not know, or a paste's frame.
                0x1b => {
                    let known = after.first().is_some_and(|b| b"[O".contains(b));
                    let end = after
                        .iter()
                        .skip(1)
                        .position(|b| b.is_ascii_alphabetic() || *b == b'~');
                    rest = match end.filter(|_| known) {
                        Some(end) => &after[end + 2..],
                        None => after.get(1..).unwrap_or_default(),
                    };
                }
                b'\n' | b'\t' | 0x20.. => {
                    self.line.push(byte);
                    self.print([byte]);
                }
                _ => {}
            }
        }
    }

    fn run(&mut self, line: &str) {
        let (command, text) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        match command {
            "" => {}
            "help" => self.print(HELP),
            "chars" => self.print(CHARS),
            "echo" => self.print(format!("{text}\r\n")),
            "env" => self.print("DATABASE_URL=\r\nLOG_LEVEL=info\r\n"),
            "size" => self.print(format!("{} x {}\r\n", self.size.0, self.size.1)),
            "flood" => {
                self.flood = FLOOD;
                return;
            }
            "exit" => return self.exit(text.trim().parse().unwrap_or(0)),
            _ => self.print(format!("sh: {command}: not found\r\n")),
        }
        self.print(PROMPT);
    }

    fn exit(&mut self, code: i32) {
        self.out.push_back(ExecEvent::Ended(ExecEnd::Exited(code)));
    }
}

impl Stream for Shell {
    type Item = ExecEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<ExecEvent>> {
        let shell = &mut *self;
        if let Some(revoked) = &mut shell.revoked
            && let Poll::Ready(access) = revoked.as_mut().poll(cx)
        {
            shell.revoked = None;
            shell.ended = true;
            return Poll::Ready(Some(ExecEvent::Ended(ExecEnd::ReadOnly(access))));
        }
        if let Some(hold) = &mut shell.hold {
            // Released, or the gate was dropped.
            if hold.poll_unpin(cx).is_pending() {
                // A test may speak out of turn, or hang up.
                return shell.script.poll_next_unpin(cx);
            }
            shell.hold = None;
            if let Some(policy) = &shell.policy
                && let Err(access) = policy.still(&shell.revision)
            {
                shell.ended = true;
                return Poll::Ready(Some(ExecEvent::Ended(ExecEnd::ReadOnly(access))));
            }
        }
        loop {
            if shell.ended {
                return Poll::Ready(None);
            }
            if let Some(event) = shell.out.pop_front() {
                shell.ended = matches!(event, ExecEvent::Ended(_));
                return Poll::Ready(Some(event));
            }
            match shell.script.poll_next_unpin(cx) {
                Poll::Ready(Some(event)) => {
                    shell.out.push_back(event);
                    continue;
                }
                Poll::Ready(None) => return Poll::Ready(None), // hung up
                Poll::Pending => {}
            }
            match shell.input.poll_next_unpin(cx) {
                Poll::Ready(Some(input)) => {
                    if let Some(policy) = &shell.policy
                        && let Err(access) = policy.still(&shell.revision)
                    {
                        shell.ended = true;
                        return Poll::Ready(Some(ExecEvent::Ended(ExecEnd::ReadOnly(access))));
                    }
                    shell.receive(input);
                }
                // Nobody types any more.
                Poll::Ready(None) => shell.ended = true,
                Poll::Pending if shell.flood > 0 => {
                    let line = "\x1b[32mINFO\x1b[0m synthetic output สวัสดี 漢字\r\n";
                    let chunk = line.repeat(CHUNK / line.len());
                    shell.flood = shell.flood.saturating_sub(chunk.len());
                    shell.print(chunk);
                    if shell.flood == 0 {
                        shell.print(PROMPT);
                    }
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}
