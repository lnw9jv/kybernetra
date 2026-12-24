//! An object as YAML text. No I/O: `kybernetra-cluster` reads and renders it.

use std::fmt;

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
