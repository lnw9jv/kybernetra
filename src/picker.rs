//! Command-mode picker state. Highlighting previews; only Enter or a click
//! commits a selection to [`Navigation`].

use std::sync::Arc;

use crate::catalog::{Resource, suggest_indices};
use crate::navigation::Navigation;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The full query text after the colon.
    Query(String),
    Up,
    Down,
    Enter,
    /// A click on the suggestion row at this index.
    Click(usize),
    Escape,
}

/// Owns its discovery snapshot so a UI view can hold it; a later discovery
/// update never changes the rows under the current highlight.
pub struct Picker {
    items: Arc<[Resource]>,
    /// Indices into `items`, in `suggest` order.
    matches: Vec<usize>,
    highlight: Option<usize>,
    open: bool,
}

impl Picker {
    pub fn open(items: Arc<[Resource]>) -> Self {
        let mut picker = Picker {
            items,
            matches: Vec::new(),
            highlight: None,
            open: true,
        };
        picker.set_query("");
        picker
    }

    pub fn handle(&mut self, event: Event, nav: &mut Navigation) {
        if !self.open {
            return;
        }
        match event {
            Event::Query(query) => self.set_query(&query),
            Event::Up => self.highlight = self.highlight.map(|i| i.saturating_sub(1)),
            Event::Down => {
                self.highlight = self.highlight.map(|i| (i + 1).min(self.matches.len() - 1));
            }
            Event::Enter => self.commit(self.highlight, nav),
            Event::Click(index) => self.commit(Some(index), nav),
            Event::Escape => self.open = false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn highlighted(&self) -> Option<&Resource> {
        self.highlight.map(|i| &self.items[self.matches[i]])
    }

    /// Current suggestion rows; `Event::Click` indexes into this list.
    pub fn matches(&self) -> Vec<&Resource> {
        self.matches.iter().map(|&i| &self.items[i]).collect()
    }

    pub fn highlighted_index(&self) -> Option<usize> {
        self.highlight
    }

    fn set_query(&mut self, query: &str) {
        self.matches = suggest_indices(&self.items, query);
        self.highlight = (!self.matches.is_empty()).then_some(0);
    }

    fn commit(&mut self, index: Option<usize>, nav: &mut Navigation) {
        if let Some(&item) = index.and_then(|i| self.matches.get(i)) {
            nav.select(self.items[item].clone());
            self.open = false;
        }
    }
}
