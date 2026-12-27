use kybernetra::catalog::Resource;
use kybernetra::health::{age, has_health};

fn resource(group: &str, version: &str, kind: &str) -> Resource {
    Resource {
        group: group.into(),
        version: version.into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: format!("{}s", kind.to_lowercase()),
        short_names: vec![],
        namespaced: true,
    }
}

#[test]
fn age_is_the_largest_whole_unit() {
    let at = |seconds| age(Some(0), seconds);
    assert_eq!(at(59), "<1m");
    assert_eq!(at(60), "1m");
    assert_eq!(at(3_599), "59m");
    assert_eq!(at(3_600), "1h");
    assert_eq!(at(86_399), "23h");
    assert_eq!(at(86_400 * 400), "400d");
    assert_eq!(age(Some(100), 0), "<1m"); // created in the future
    assert_eq!(age(None, 0), "\u{2014}");
}

#[test]
fn only_some_kinds_have_health() {
    assert!(has_health(&resource("apps", "v1", "Deployment")));
    assert!(has_health(&resource("apps", "v1", "ReplicaSet")));
    assert!(has_health(&resource("", "v1", "Pod")));
    assert!(has_health(&resource("", "v1", "Node")));
    assert!(!has_health(&resource("a.example", "v1", "Node")));
    assert!(!has_health(&resource("", "v1", "Secret")));
    assert!(!has_health(&resource("apps", "v1beta1", "Deployment")));
    assert!(!has_health(&resource("a.example", "v1", "Pod")));
}
