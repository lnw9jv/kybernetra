//! Why a Pod runs or does not, as both backends give it: its conditions, and how
//! each container is and last stopped. Times are Unix seconds. A text the server
//! did not give is empty.

use std::fmt;

use crate::topology::ContainerKind;

/// Text that may quote what a container printed. Debug gives only its length.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Quoted(pub String);

impl fmt::Debug for Quoted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Quoted({} bytes)", self.0.len())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PodState {
    pub phase: String,
    /// Of the Pod itself, for example `Evicted`.
    pub reason: String,
    pub message: Quoted,
    pub conditions: Vec<Condition>,
    /// Those of the spec: init, then regular, then ephemeral.
    pub containers: Vec<ContainerState>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Condition {
    pub kind: String,
    /// `True`, `False` or `Unknown`.
    pub status: String,
    pub reason: String,
    pub message: Quoted,
    /// When `status` last changed, not when it was last checked.
    pub since: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerState {
    pub name: String,
    pub kind: ContainerKind,
    /// An init container that keeps running beside the others.
    pub sidecar: bool,
    pub ready: bool,
    pub restarts: u32,
    pub now: Now,
    /// How the run before this one ended.
    pub last: Option<Ended>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Now {
    /// The Pod has no node yet, so nothing has run.
    NotStarted,
    /// Not reported. It may have run before.
    Unknown,
    Waiting {
        reason: String,
        message: Quoted,
    },
    Running {
        since: Option<i64>,
    },
    Ended(Ended),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub reason: String,
    pub message: Quoted,
    /// `None` where the server gave none: that is no success.
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub started: Option<i64>,
    pub finished: Option<i64>,
}
