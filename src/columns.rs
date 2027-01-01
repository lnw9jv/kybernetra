//! The columns a kind adds to its table, beside name, ready, status and age.

use std::fmt;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub title: String,
    /// Numbers stand to the right, so that they compare at a glance.
    pub number: bool,
    /// Whether its text can be put in order. "10m" would come before "9s".
    pub sortable: bool,
}

/// Columns that tell a time in words, and so another one each minute.
pub const TIMES: [&str; 3] = ["Last Seen", "Last Schedule", "Duration"];

impl Column {
    pub fn new(title: &str, number: bool) -> Self {
        Self {
            title: title.into(),
            number,
            sortable: !TIMES.contains(&title) && title != "Capacity",
        }
    }
}

/// One row's cells. The columns are those of the whole table, most important
/// first: the last give way in a narrow window.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Extra {
    pub columns: Arc<[Column]>,
    /// Empty is not known.
    pub cells: Vec<String>,
}

impl fmt::Debug for Extra {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A cell can quote a container, so only the shape of the row is shown.
        let titles: Vec<&str> = self.columns.iter().map(|c| c.title.as_str()).collect();
        f.debug_struct("Extra")
            .field("columns", &titles)
            .field("cells", &self.cells.len())
            .finish()
    }
}

/// Which of the columns with its title the one at `ix` is.
pub(crate) fn nth(columns: &[Column], ix: usize) -> usize {
    let before = columns[..ix].iter();
    before.filter(|c| c.title == columns[ix].title).count()
}

/// Where the `nth` column with this title is.
pub(crate) fn find(columns: &[Column], title: &str, nth: usize) -> Option<usize> {
    let columns = columns.iter().enumerate();
    let mut same = columns.filter(|(_, column)| column.title == title);
    same.nth(nth).map(|(ix, _)| ix)
}

impl Extra {
    /// The cell for the column at `ix` of `columns`, the table's. While a custom
    /// resource definition changes, the rows of a namespace may have theirs elsewhere.
    pub fn cell(&self, columns: &Arc<[Column]>, ix: usize) -> Option<&str> {
        let at = if Arc::ptr_eq(&self.columns, columns) {
            ix
        } else {
            find(&self.columns, &columns.get(ix)?.title, nth(columns, ix))?
        };
        self.cells.get(at).map(String::as_str)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Column, &str)> {
        self.columns
            .iter()
            .zip(self.cells.iter().map(String::as_str))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_server_printed_is_not_in_debug_output() {
        let row = crate::session::Row {
            extra: Extra {
                columns: [Column::new("Message", false)].into(),
                cells: vec!["SENTINEL".into()],
            },
            ..Default::default()
        };
        let text = format!("{row:?}");
        assert!(!text.contains("SENTINEL"), "{text}");
        assert!(
            text.contains("Message") && text.contains("cells: 1"),
            "{text}"
        );
    }
}
