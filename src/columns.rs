//! The columns a kind adds to its table, beside name, ready, status and age.

use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub title: String,
    /// Numbers stand to the right, so that they compare at a glance.
    pub number: bool,
}

impl Column {
    pub fn new(title: &str, number: bool) -> Self {
        Self {
            title: title.into(),
            number,
        }
    }
}

/// One row's cells. The columns are those of the whole table, most important
/// first: the last give way in a narrow window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extra {
    pub columns: Arc<[Column]>,
    /// Empty is not known.
    pub cells: Vec<String>,
}

impl Extra {
    pub fn iter(&self) -> impl Iterator<Item = (&Column, &str)> {
        self.columns
            .iter()
            .zip(self.cells.iter().map(String::as_str))
    }
}
