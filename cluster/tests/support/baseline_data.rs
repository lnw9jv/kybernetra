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
/// In the order of the alphabet, as the table has them.
const APPS: [&str; 10] = [
    "api", "batch", "cache", "checkout", "gateway", "mail", "payments", "search", "web", "worker",
];
/// Typed into the search field and taken back, a letter at a time: it matches most
/// Pods, then few, then none.
pub const QUERY: &str = "api-00004x";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaselineCase {
    One,
    All,
    Discovery,
    /// As `One` and `All`, of Pods that differ in what is searched and sorted by.
    OneVaried,
    AllVaried,
    /// As `One`, of a list that is read again and again.
    Refresh,
}

impl BaselineCase {
    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::One,
            Self::All,
            Self::Discovery,
            Self::OneVaried,
            Self::AllVaried,
            Self::Refresh,
        ]
        .into_iter()
        .find(|case| case.name() == name)
    }

    pub fn is_varied(self) -> bool {
        matches!(self, Self::OneVaried | Self::AllVaried)
    }

    /// Whether its Pods are read in all namespaces.
    pub fn is_all(self) -> bool {
        matches!(self, Self::All | Self::AllVaried)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::All => "all",
            Self::Discovery => "discovery",
            Self::OneVaried => "one-varied",
            Self::AllVaried => "all-varied",
            Self::Refresh => "refresh",
        }
    }
}

/// How often the list is read again in one sample.
pub const REFRESHES: usize = 25;

/// The status the first Pod has from the `round`th refresh on, the first being 1. In
/// letters, as the app shows no other reason. Fails in another case, or without such
/// a round.
pub fn refreshed_status(case: BaselineCase, round: usize) -> Result<String, String> {
    if case != BaselineCase::Refresh || !(1..=REFRESHES).contains(&round) {
        return Err(format!("no refresh {round} of {}", case.name()));
    }
    let letter = char::from(b'A' + (round - 1) as u8);
    Ok(format!("Refreshed{letter}"))
}

/// The Pod at `ix` in the order of the table: namespace, name, UID.
pub fn pod_identity(case: BaselineCase, ix: usize) -> (String, String, String) {
    let each = if case.is_all() {
        PODS / NAMESPACES
    } else {
        PODS
    };
    let (namespace, number) = (ix / each, ix % each);
    let name = if case.is_varied() {
        APPS[number * APPS.len() / each]
    } else {
        "web-6d4b75cb6d"
    };
    (
        format!("ns-{namespace:03}"),
        format!("{name}-{number:05}"),
        format!("00000000-0000-4000-8000-{ix:012}"),
    )
}

/// When the varied Pod at `ix` was created, in minutes: no two at once, and in
/// another order than that of the names.
pub fn created_minute(ix: usize) -> usize {
    ix * 7_919 % PODS
}

/// Why the varied Pod at `ix` waits. Most run.
pub fn waits_for(ix: usize) -> Option<&'static str> {
    match ix % 10 {
        3 => Some("CrashLoopBackOff"),
        7 => Some("ImagePullBackOff"),
        _ => None,
    }
}

/// The UIDs that `query`, one word, has to leave of the varied Pods, in their order:
/// that of the names or, `by_age`, the youngest first.
pub fn found(case: BaselineCase, query: &str, by_age: bool) -> Vec<String> {
    let mut found: Vec<_> = (0..PODS)
        .map(|ix| (ix, pod_identity(case, ix)))
        .filter(|(_, (namespace, name, _))| namespace.contains(query) || name.contains(query))
        .collect();
    if by_age {
        found.sort_by_key(|(ix, _)| std::cmp::Reverse(created_minute(*ix)));
    }
    found.into_iter().map(|(_, (.., uid))| uid).collect()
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
