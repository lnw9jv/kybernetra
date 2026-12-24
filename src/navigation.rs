//! The committed view selection shared by sidebar, table, and picker.

use crate::catalog::Resource;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Navigation {
    pub context: String,
    /// Last namespace in use; kept while a cluster-scoped kind is selected.
    pub namespace: String,
    pub selected: Resource,
}

impl Navigation {
    /// Changes only the resource kind; context and namespace stay put.
    pub fn select(&mut self, resource: Resource) {
        self.selected = resource;
    }

    /// The namespace a list request should use, or `None` for cluster-scoped kinds.
    pub fn request_namespace(&self) -> Option<&str> {
        self.selected.namespaced.then_some(self.namespace.as_str())
    }
}
