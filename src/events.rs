//! What a cluster reported about one object, as both backends give it.

use std::cmp::Reverse;
use std::fmt;

use crate::topology::IssueKind;

/// How many Events of an object are kept.
pub const SHOWN: usize = 50;

/// One Event. Times are Unix microseconds: many Events share a second.
#[derive(Clone, PartialEq, Eq)]
pub struct ObjectEvent {
    pub name: String,
    /// `Warning`, `Normal`, or what else the server says.
    pub kind: String,
    pub reason: String,
    pub message: String,
    /// Who reported it, for example `kubelet`.
    pub source: String,
    /// The container it is about, where it names one.
    pub container: Option<String>,
    pub first: Option<i64>,
    pub last: Option<i64>,
    pub count: u32,
}

/// The message can quote what a container printed, so it is left out.
impl fmt::Debug for ObjectEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObjectEvent")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("reason", &self.reason)
            .field("message_bytes", &self.message.len())
            .field("source", &self.source)
            .field("container", &self.container)
            .field("first", &self.first)
            .field("last", &self.last)
            .field("count", &self.count)
            .finish()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Events {
    /// Newest first, no more than [`SHOWN`].
    pub newest: Vec<ObjectEvent>,
    /// How many older ones were read and dropped.
    pub older: usize,
    /// Why there may be more than were read.
    pub issue: Option<IssueKind>,
}

impl Events {
    /// Adds a page, in any order. One without a time is taken for the oldest; the
    /// name decides only between equal times.
    pub fn add(&mut self, page: Vec<ObjectEvent>) {
        self.newest.extend(page);
        self.newest
            .sort_by(|a, b| Reverse((a.last, &a.name)).cmp(&Reverse((b.last, &b.name))));
        self.older += self.newest.len().saturating_sub(SHOWN);
        self.newest.truncate(SHOWN);
    }
}
