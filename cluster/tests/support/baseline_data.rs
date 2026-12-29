//! What the M6.0 fixture serves, and how a client knows that it got all of it.
//! Shared by the fixture, both clients and their tests.
#![allow(dead_code)] // each of them uses a different subset

use std::collections::HashSet;

use kybernetra::catalog::Resource;
use kybernetra::session::{Row, Skipped};

/// Changes whenever the served data does: results compare only within one.
pub const REVISION: &str = "1";
pub const PODS: usize = 10_000;
pub const NAMESPACES: usize = 100;
pub const KINDS: usize = 500;
pub const GROUPS: usize = 50;
/// The first rows of the table change in turn, so that each change can be seen.
pub const CHURNED: usize = 20;
/// The status of the last Pod to change, once all changes are through.
pub const FINAL_STATUS: &str = "BaselineFinal";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaselineCase {
    One,
    All,
    Discovery,
}

impl BaselineCase {
    pub fn parse(name: &str) -> Option<Self> {
        [Self::One, Self::All, Self::Discovery]
            .into_iter()
            .find(|case| case.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::All => "all",
            Self::Discovery => "discovery",
        }
    }
}

/// The Pod at `ix` in the order of the table: namespace, name, UID.
pub fn pod_identity(case: BaselineCase, ix: usize) -> (String, String, String) {
    let (namespace, number) = match case {
        BaselineCase::All => (ix * NAMESPACES / PODS, ix % (PODS / NAMESPACES)),
        _ => (0, ix),
    };
    (
        format!("ns-{namespace:03}"),
        format!("web-6d4b75cb6d-{number:05}"),
        format!("00000000-0000-4000-8000-{ix:012}"),
    )
}

/// Whether `rows` are exactly the Pods of `case`. A plausible count is not enough:
/// a page may be missing and another come twice.
pub fn validate_pods(case: BaselineCase, rows: &[Row]) -> Result<(), String> {
    if rows.len() != PODS {
        return Err(format!("{} rows instead of {PODS}", rows.len()));
    }
    let uids: HashSet<_> = rows.iter().map(|row| row.uid.as_str()).collect();
    if uids.len() != PODS {
        return Err(format!("only {} distinct UIDs", uids.len()));
    }
    for (ix, row) in rows.iter().enumerate() {
        let (namespace, name, uid) = pod_identity(case, ix);
        if row.namespace.as_deref() != Some(&*namespace) || row.name != name || row.uid != uid {
            return Err(format!("row {ix} is not {namespace}/{name}"));
        }
    }
    Ok(())
}

pub fn validate_kinds(kinds: &[Resource], skipped: Skipped) -> Result<(), String> {
    if skipped != Skipped::default() {
        return Err("some API groups were skipped".into());
    }
    let unique: HashSet<_> = kinds
        .iter()
        .map(|kind| (&kind.group, &kind.plural))
        .collect();
    if kinds.len() != KINDS || unique.len() != KINDS {
        return Err(format!(
            "{} kinds, {} of them distinct, instead of {KINDS}",
            kinds.len(),
            unique.len()
        ));
    }
    Ok(())
}

pub fn churn_is_over(rows: &[Row]) -> bool {
    let health = rows.get(CHURNED - 1).and_then(|row| row.health.as_ref());
    health.is_some_and(|health| health.status == FINAL_STATUS)
}
