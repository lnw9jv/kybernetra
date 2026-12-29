//! The committed view selection shared by sidebar, table, and picker.

use crate::catalog::Resource;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Navigation {
    pub context: String,
    /// The namespace lists are read in, `None` for all of them; kept while a
    /// cluster-scoped kind is selected.
    pub namespace: Option<String>,
    pub selected: Resource,
}

impl Navigation {
    /// Changes only the resource kind; context and namespace stay put.
    pub fn select(&mut self, resource: Resource) {
        self.selected = resource;
    }

    /// The namespace a list request should use, or `None` for all namespaces and
    /// for cluster-scoped kinds.
    pub fn request_namespace(&self) -> Option<&str> {
        self.namespace
            .as_deref()
            .filter(|_| self.selected.namespaced)
    }

    /// Whether the rows can be of more than one namespace.
    pub fn shows_all_namespaces(&self) -> bool {
        self.selected.namespaced && self.namespace.is_none()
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
