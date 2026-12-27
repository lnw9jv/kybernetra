mod common;

use std::sync::LazyLock;

use kybernetra::catalog::{
    Resource, display_label, display_labels, kind_name, kind_title, suggest, suggest_indices,
    suggestion_labels,
};

static ITEMS: LazyLock<Vec<Resource>> = LazyLock::new(common::fixtures);

fn keys(query: &str) -> Vec<(&'static str, &'static str)> {
    suggest(&ITEMS, query)
        .into_iter()
        .map(|r| (r.plural.as_str(), r.group.as_str()))
        .collect()
}

#[test]
fn short_name_matches_case_insensitively() {
    assert_eq!(keys("CM"), vec![("configmaps", "")]);
}

#[test]
fn shared_alias_keeps_every_api_group() {
    assert_eq!(
        keys("wd"),
        vec![("widgets", "a.example"), ("widgets", "b.example")]
    );
}

#[test]
fn empty_query_returns_all_in_plural_then_group_order() {
    assert_eq!(
        keys(""),
        vec![
            ("configmaps", ""),
            ("deployments", "apps"),
            ("widgets", "a.example"),
            ("widgets", "b.example"),
        ]
    );
}

#[test]
fn short_name_and_plural_resolve_to_same_resource() {
    assert_eq!(keys("deploy"), keys("deployments"));
}

#[test]
fn unknown_query_has_no_matches() {
    assert!(keys("unknown").is_empty());
}

#[test]
fn exact_match_ranks_before_prefix_match() {
    // "con" would prefix-match configmaps; an exact kind match must sort first.
    let items = vec![
        common::resource("", "ConfigMap", "configmaps", &["cm"], true),
        common::resource("x.example", "Con", "cons", &[], true),
    ];
    let plurals: Vec<_> = suggest(&items, "con")
        .iter()
        .map(|r| r.plural.as_str())
        .collect();
    assert_eq!(plurals, vec!["cons", "configmaps"]);
}

#[test]
fn record_matching_several_names_is_emitted_once() {
    // "configmap" exactly matches singular and prefixes plural and kind.
    assert_eq!(keys("configmap"), vec![("configmaps", "")]);
}

#[test]
fn display_label_shows_group_only_when_plural_is_shared() {
    let items = common::fixtures();
    let label = |i: usize| display_label(&items[i], &items);
    // fixtures(): [b.example widgets, a.example widgets, deployments, configmaps]
    assert_eq!(label(0), "widgets (b.example)");
    assert_eq!(label(1), "widgets (a.example)");
    assert_eq!(label(2), "deployments");
    assert_eq!(label(3), "configmaps");
    let mut with_core = items.clone();
    with_core.push(common::resource("", "Widget", "widgets", &[], true));
    assert_eq!(display_label(&with_core[4], &with_core), "widgets (core)");
}

fn resource(group: &str, plural: &str, short: &str) -> Resource {
    Resource {
        group: group.into(),
        version: "v1".into(),
        kind: plural.trim_end_matches('s').to_string(),
        singular: plural.trim_end_matches('s').to_string(),
        plural: plural.into(),
        short_names: vec![short.into()],
        namespaced: true,
    }
}

#[test]
fn a_shared_alias_names_the_group_even_when_plurals_differ() {
    let widgets = resource("one.example", "widgets", "wd");
    let workloads = resource("two.example", "workloads", "wd");
    let items = vec![widgets.clone(), workloads.clone()];

    assert_eq!(
        suggestion_labels(&items, &[&widgets, &workloads]),
        ["widgets (one.example)", "workloads (two.example)"]
    );
    // On their own they stay plain: nothing to tell apart.
    assert_eq!(suggestion_labels(&items, &[&widgets]), ["widgets"]);
}

#[test]
fn suggestion_labels_agree_with_display_label_for_a_shared_plural() {
    let items = vec![
        resource("a.example", "widgets", "wa"),
        resource("b.example", "widgets", "wb"),
        resource("", "pods", "po"),
    ];
    let shown: Vec<&Resource> = items.iter().collect();

    let expected: Vec<String> = items.iter().map(|r| display_label(r, &items)).collect();
    assert_eq!(suggestion_labels(&items, &shown), expected);
}

/// The old per-row scan took ~120 ms for 1,000 kinds in an optimized build.
/// Many kinds and a loose limit: a busy CI runner must not fail a linear run.
#[test]
fn labelling_many_suggestions_is_linear() {
    let items: Vec<Resource> = (0..60_000)
        .map(|i| {
            resource(
                &format!("g{}.example", i % 30),
                &format!("kind{i}s"),
                &format!("k{i}"),
            )
        })
        .collect();
    let shown: Vec<&Resource> = items.iter().collect();

    let start = std::time::Instant::now();
    let labels = suggestion_labels(&items, &shown);

    assert_eq!(labels.len(), 60_000);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "took {:?}",
        start.elapsed()
    );
}

#[test]
fn a_stray_space_in_the_query_does_not_hide_matches() {
    assert_eq!(keys(" cm"), keys("cm"));
    assert_eq!(keys("cm "), keys("cm"));
    assert_eq!(keys("  "), keys(""));
}

#[test]
fn indices_name_the_same_records_as_suggest() {
    for query in ["", "wd", "con", "zzz"] {
        let by_index: Vec<_> = suggest_indices(&ITEMS, query)
            .into_iter()
            .map(|i| &ITEMS[i])
            .collect();
        assert_eq!(by_index, suggest(&ITEMS, query), "query {query:?}");
    }
}

#[test]
fn identical_records_keep_their_own_positions() {
    // Equal records are different positions; a lookup by value would merge them.
    let one = ITEMS[0].clone();
    let items = vec![one.clone(), one];
    assert_eq!(suggest_indices(&items, ""), vec![0, 1]);
}

#[test]
fn kind_identity_uses_group_version_and_plural_only() {
    let original = resource("one.example", "widgets", "wd");
    let mut other = resource("one.example", "widgets", "other-alias");
    assert!(original.same_kind(&other));
    other.version = "v2".into();
    assert!(!original.same_kind(&other));
    assert!(!original.same_kind(&resource("two.example", "widgets", "wd")));
    assert!(!original.same_kind(&resource("one.example", "workloads", "wd")));
}

#[test]
fn display_labels_match_display_label_for_every_item() {
    let items: &[Resource] = &ITEMS;
    let one_by_one: Vec<_> = items.iter().map(|r| display_label(r, items)).collect();
    assert_eq!(display_labels(items), one_by_one);
    assert!(
        one_by_one.iter().any(|l| l.contains('(')),
        "the fixtures include a shared plural"
    );
}

#[test]
fn kind_names_take_the_casing_of_the_kind() {
    for (kind, plural, name) in [
        ("ConfigMap", "configmaps", "ConfigMaps"),
        ("NetworkPolicy", "networkpolicies", "NetworkPolicies"),
        ("Endpoints", "endpoints", "Endpoints"),
        ("Ingress", "ingresses", "Ingresses"),
    ] {
        assert_eq!(
            kind_name(&common::resource("", kind, plural, &[], true)),
            name
        );
    }
}

#[test]
fn a_title_names_the_group_only_when_needed() {
    let items = [
        common::resource("", "Pod", "pods", &[], true),
        common::resource("a.example", "Widget", "widgets", &[], true),
        common::resource("b.example", "Widget", "widgets", &[], true),
        common::resource("", "Event", "events", &[], true),
        common::resource("events.k8s.io", "Event", "events", &[], true),
    ];
    let title = |ix: usize| kind_title(&items[ix], &items);
    assert_eq!(title(0), "Pods");
    assert_eq!(title(1), "Widgets (a.example)");
    assert_eq!(title(3), "Events (core)");
}
