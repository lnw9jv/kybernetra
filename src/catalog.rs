//! Matching over a discovery snapshot. No I/O: callers supply the records.

use std::collections::{HashMap, HashSet};

/// One API resource as advertised by cluster discovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resource {
    pub group: String,
    pub version: String,
    pub kind: String,
    pub singular: String,
    pub plural: String,
    pub short_names: Vec<String>,
    pub namespaced: bool,
}

impl Resource {
    pub fn is_namespace(&self) -> bool {
        self.group.is_empty()
            && self.version == "v1"
            && self.plural == "namespaces"
            && !self.namespaced
    }

    /// Discovery identity is independent of display names and aliases.
    pub fn same_kind(&self, other: &Self) -> bool {
        self.group == other.group && self.version == other.version && self.plural == other.plural
    }

    /// Every name this kind answers to, lower-cased.
    fn lowered_names(&self) -> impl Iterator<Item = String> + '_ {
        [&self.kind, &self.singular, &self.plural]
            .into_iter()
            .chain(&self.short_names)
            .map(|name| name.to_lowercase())
    }

    /// 0 for an exact name or alias match, 1 for a prefix match.
    fn rank(&self, query: &str) -> Option<u8> {
        self.lowered_names()
            .filter_map(|name| {
                if name == query {
                    Some(0)
                } else if name.starts_with(query) {
                    Some(1)
                } else {
                    None
                }
            })
            .min()
    }
}

/// The plural name, plus the API group when another item shares that plural
/// (the core group shows as `core`).
pub fn display_label(resource: &Resource, items: &[Resource]) -> String {
    let ambiguous = items
        .iter()
        .any(|other| other.plural == resource.plural && other.group != resource.group);
    if !ambiguous {
        return resource.plural.clone();
    }
    with_group(resource)
}

/// [`display_label`] of every item, in order, in one pass over `items`.
pub fn display_labels(items: &[Resource]) -> Vec<String> {
    let shared = cross_group(items.iter().map(|r| (r.plural.clone(), r.group.as_str())));
    items
        .iter()
        .map(|r| {
            if shared.contains(&r.plural) {
                with_group(r)
            } else {
                r.plural.clone()
            }
        })
        .collect()
}

/// `ConfigMaps`: the casing of the kind with the ending of the plural.
pub fn kind_name(resource: &Resource) -> String {
    let same = resource
        .kind
        .chars()
        .zip(resource.plural.chars())
        .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
        .count();
    let head = resource.kind.chars().take(same);
    head.chain(resource.plural.chars().skip(same)).collect()
}

/// [`kind_name`], plus the API group when [`display_label`] would add it.
pub fn kind_title(resource: &Resource, items: &[Resource]) -> String {
    let label = display_label(resource, items);
    let group = label.strip_prefix(&resource.plural).unwrap_or_default();
    format!("{}{group}", kind_name(resource))
}

fn with_group(resource: &Resource) -> String {
    let group = if resource.group.is_empty() {
        "core"
    } else {
        &resource.group
    };
    format!("{} ({group})", resource.plural)
}

/// The labels of the suggestion rows `shown`, in order. Like [`display_label`],
/// and a row also names its group when another suggestion answers to one of
/// the same names (kind, singular, plural or short name) from a different
/// group, so the user can tell apart `wd` for `widgets` and `wd` for
/// `workloads`. One pass over `items` and `shown`, however many there are.
pub fn suggestion_labels(items: &[Resource], shown: &[&Resource]) -> Vec<String> {
    let shared_plurals = cross_group(items.iter().map(|r| (r.plural.clone(), r.group.as_str())));
    let shared_names = cross_group(
        shown
            .iter()
            .flat_map(|r| r.lowered_names().map(move |name| (name, r.group.as_str()))),
    );
    shown
        .iter()
        .map(|r| {
            let clash = shared_plurals.contains(&r.plural)
                || r.lowered_names().any(|name| shared_names.contains(&name));
            if clash {
                with_group(r)
            } else {
                r.plural.clone()
            }
        })
        .collect()
}

/// The names that more than one API group uses.
fn cross_group<'a>(pairs: impl Iterator<Item = (String, &'a str)>) -> HashSet<String> {
    let mut first: HashMap<String, &str> = HashMap::new();
    let mut shared = HashSet::new();
    for (name, group) in pairs {
        match first.get(&name) {
            Some(&seen) if seen != group => {
                shared.insert(name);
            }
            Some(_) => {}
            None => {
                first.insert(name, group);
            }
        }
    }
    shared
}

/// Returns matching records, exact matches before prefixes, ties ordered by
/// plural, group, then version. An empty query returns every record.
/// `query` excludes the opening colon.
pub fn suggest<'a>(items: &'a [Resource], query: &str) -> Vec<&'a Resource> {
    suggest_indices(items, query)
        .into_iter()
        .map(|i| &items[i])
        .collect()
}

/// [`suggest`] as positions in `items`, so callers need not search for them.
pub fn suggest_indices(items: &[Resource], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let mut matches: Vec<(u8, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| item.rank(&query).map(|rank| (rank, i)))
        .collect();
    matches.sort_by(|&(ra, a), &(rb, b)| {
        let (a, b) = (&items[a], &items[b]);
        (ra, &a.plural, &a.group, &a.version).cmp(&(rb, &b.plural, &b.group, &b.version))
    });
    matches.into_iter().map(|(_, i)| i).collect()
}
