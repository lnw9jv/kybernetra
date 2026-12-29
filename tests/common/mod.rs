#![allow(dead_code)] // each test crate uses a different subset

use kybernetra::catalog::Resource;
use kybernetra::navigation::Navigation;
use kybernetra::session::{Failure, Session, Skipped, Ticket};

pub fn resource(
    group: &str,
    kind: &str,
    plural: &str,
    short: &[&str],
    namespaced: bool,
) -> Resource {
    Resource {
        group: group.into(),
        version: "v1".into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: plural.into(),
        short_names: short.iter().map(|s| s.to_string()).collect(),
        namespaced,
    }
}

pub fn configmaps() -> Resource {
    resource("", "ConfigMap", "configmaps", &["cm"], true)
}

pub fn deployments() -> Resource {
    resource("apps", "Deployment", "deployments", &["deploy"], true)
}

pub fn nodes() -> Resource {
    resource("", "Node", "nodes", &["no"], false)
}

/// Discovery snapshot in reverse of the expected sort order.
pub fn fixtures() -> Vec<Resource> {
    vec![
        resource("b.example", "Widget", "widgets", &["wd"], true),
        resource("a.example", "Widget", "widgets", &["wd"], true),
        deployments(),
        configmaps(),
    ]
}

/// staging / payments / Deployments.
pub fn staging_payments() -> Navigation {
    Navigation {
        context: "staging".into(),
        scope: kybernetra::navigation::Scope::one("payments"),
        selected: deployments(),
    }
}

/// A discovery that left no group out, as most tests need.
pub trait ApplyCatalog {
    fn apply_catalog(
        &mut self,
        ticket: Ticket,
        result: Result<std::sync::Arc<[Resource]>, Failure>,
    ) -> Option<Ticket>;
}

impl ApplyCatalog for Session {
    fn apply_catalog(
        &mut self,
        ticket: Ticket,
        result: Result<std::sync::Arc<[Resource]>, Failure>,
    ) -> Option<Ticket> {
        self.apply_discovery(ticket, result, Skipped::default())
    }
}
