//! The committed view selection shared by sidebar, table, and picker.

use std::collections::BTreeSet;

use crate::catalog::Resource;

/// How many namespaces can be read together: each holds a watch open.
pub const MAX_NAMESPACES: usize = 10;

/// The namespaces a list is read in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    /// Never empty, nor more than [`MAX_NAMESPACES`]: [`Scope::of`] makes them.
    Only(BTreeSet<String>),
}

impl Scope {
    /// `None` without a name, or with too many.
    pub fn of(names: BTreeSet<String>) -> Option<Self> {
        (1..=MAX_NAMESPACES)
            .contains(&names.len())
            .then_some(Scope::Only(names))
    }

    pub fn one(name: impl Into<String>) -> Self {
        Scope::Only([name.into()].into())
    }

    /// The chosen names; empty for all namespaces.
    pub fn names(&self) -> BTreeSet<String> {
        match self {
            Scope::All => BTreeSet::new(),
            Scope::Only(names) => names.clone(),
        }
    }

    pub fn contains(&self, namespace: &str) -> bool {
        match self {
            Scope::All => true,
            Scope::Only(names) => names.contains(namespace),
        }
    }

    /// Whether rows of more than one namespace can meet.
    pub fn is_mixed(&self) -> bool {
        match self {
            Scope::All => true,
            Scope::Only(names) => names.len() > 1,
        }
    }

    pub fn title(&self) -> String {
        match self {
            Scope::All => "All namespaces".into(),
            Scope::Only(names) if names.len() > 1 => format!("{} namespaces", names.len()),
            Scope::Only(names) => names.first().cloned().unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Navigation {
    pub context: String,
    /// Kept while a cluster-scoped kind is selected.
    pub scope: Scope,
    pub selected: Resource,
}

impl Navigation {
    /// Changes only the resource kind; context and scope stay put.
    pub fn select(&mut self, resource: Resource) {
        self.selected = resource;
    }

    /// The namespaces to list, each in a request of its own. One `None` for all of
    /// them and for a cluster-scoped kind.
    pub fn request_namespaces(&self) -> Vec<Option<&str>> {
        match &self.scope {
            Scope::Only(names) if self.selected.namespaced => {
                names.iter().map(|name| Some(name.as_str())).collect()
            }
            _ => vec![None],
        }
    }

    /// Whether the rows can be of more than one namespace.
    pub fn mixes_namespaces(&self) -> bool {
        self.selected.namespaced && self.scope.is_mixed()
    }
}

/// Whether a namespace can be called `name`: an RFC 1123 label.
pub fn is_namespace_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
