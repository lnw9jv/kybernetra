//! An object as YAML text. No I/O: `kybernetra-cluster` reads and renders it.

use std::fmt;

use crate::cluster::{Access, Revision};
use crate::session::Failure;
use crate::topology::TopologyError;

#[derive(Clone, PartialEq, Eq)]
pub struct Manifest {
    pub text: String,
    /// The text to show first when `text` holds a Secret's values.
    pub masked: Option<String>,
}

/// Never the text: it may hold a Secret's values, and Debug output reaches
/// panics and logs.
impl fmt::Debug for Manifest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Manifest")
            .field("bytes", &self.text.len())
            .field("masked", &self.masked.is_some())
            .finish()
    }
}

/// What the server says it would store, and what the user should know first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub after: Manifest,
    pub notes: Vec<String>,
}

/// What a dry run answered, under the revision it began with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reviewed {
    pub review: Review,
    pub revision: Revision,
}

/// Why a draft was not reviewed. None of these holds a Secret's value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftError {
    /// Refused here; nothing was sent.
    Invalid {
        line: Option<u64>,
        reason: String,
    },
    /// Someone changed the object since the draft began. Its text now.
    Changed(Manifest),
    /// Refused by the server or an admission webhook.
    Rejected(String),
    Read(TopologyError),
    /// Read-only, or the revision the approval was given under is gone.
    ReadOnly(Access),
}

/// Why an apply did not end with the object as stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyError {
    /// Nothing was written.
    Draft(DraftError),
    /// It was sent, and no answer said whether it was stored. `now` is the
    /// object read afterwards.
    Lost {
        why: DraftError,
        now: Option<Manifest>,
    },
}

impl<E: Into<DraftError>> From<E> for ApplyError {
    fn from(error: E) -> Self {
        ApplyError::Draft(error.into())
    }
}

impl From<TopologyError> for DraftError {
    fn from(error: TopologyError) -> Self {
        DraftError::Read(error)
    }
}

impl From<Failure> for DraftError {
    fn from(failure: Failure) -> Self {
        DraftError::Read(failure.into())
    }
}
