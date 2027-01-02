//! What goes in and out of a shell in a container. No I/O.

use std::fmt;

use crate::cluster::Access;
use crate::session::Failure;
use crate::topology::ObjectRef;

/// Which container a shell is opened in. It never changes during a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecRequest {
    pub pod: ObjectRef,
    pub container: String,
}

#[derive(Clone, PartialEq, Eq)]
pub enum ExecInput {
    Bytes(Vec<u8>),
    Resize { columns: u16, rows: u16 },
}

#[derive(Clone, PartialEq, Eq)]
pub enum ExecEvent {
    /// The shell runs, in the Pod that was asked for. Comes before any output.
    Opened,
    Output(Vec<u8>),
    /// The last event.
    Ended(ExecEnd),
}

/// Why a session is over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecEnd {
    /// The shell ended, with its exit code.
    Exited(i32),
    /// The image has no `sh`.
    NoShell,
    /// The container is not running.
    NotRunning,
    /// The Pod no longer exists.
    Gone,
    /// A different Pod (new UID) has the name now.
    Replaced,
    /// The connection broke. What ran may still be running.
    Lost,
    Failed(Failure),
    /// Read-only, or the revision the terminal began under is gone.
    ReadOnly(Access),
}

// Typed and printed text may hold passwords, so only its length is shown.

impl fmt::Debug for ExecInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecInput::Bytes(bytes) => write!(f, "Bytes({} bytes)", bytes.len()),
            ExecInput::Resize { columns, rows } => write!(f, "Resize({columns} x {rows})"),
        }
    }
}

impl fmt::Debug for ExecEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecEvent::Opened => f.write_str("Opened"),
            ExecEvent::Output(bytes) => write!(f, "Output({} bytes)", bytes.len()),
            ExecEvent::Ended(end) => write!(f, "Ended({end:?})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_shows_no_typed_or_printed_text() {
        let secret = || b"hunter2".to_vec();
        let text = format!(
            "{:?} {:?}",
            ExecInput::Bytes(secret()),
            ExecEvent::Output(secret())
        );
        assert_eq!(text, "Bytes(7 bytes) Output(7 bytes)");
    }
}
