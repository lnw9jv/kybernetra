use kube::config::Kubeconfig;
use kybernetra_cluster::Source;
use kybernetra_cluster::kube::contexts;

// Names only: no users, tokens, or server addresses.
const FIXTURE: &str = "
apiVersion: v1
kind: Config
current-context: prod
clusters:
- name: c-prod
  cluster: {server: 'https://prod.invalid'}
- name: c-dev
  cluster: {server: 'https://dev.invalid'}
contexts:
- name: prod
  context: {cluster: c-prod, user: u, namespace: ops}
- name: dev
  context: {cluster: c-dev, user: u}
";

fn kubeconfig(yaml: &str) -> Kubeconfig {
    Kubeconfig::from_yaml(yaml).expect("fixture parses")
}

#[test]
fn contexts_are_sorted_with_default_namespace() {
    let entries = contexts(&kubeconfig(FIXTURE));

    let summary: Vec<_> = entries
        .iter()
        .map(|e| (e.name.as_str(), e.namespace.as_str(), e.cluster.as_str()))
        .collect();
    assert_eq!(
        summary,
        [("dev", "default", "c-dev"), ("prod", "ops", "c-prod")]
    );
    assert!(entries.iter().all(|e| e.source == Source::Kubeconfig));
}

#[test]
fn current_context_is_marked_not_chosen() {
    let entries = contexts(&kubeconfig(FIXTURE));
    let current: Vec<_> = entries
        .iter()
        .map(|e| (e.name.as_str(), e.current))
        .collect();
    assert_eq!(current, [("dev", false), ("prod", true)]);
}

#[test]
fn no_current_context_marks_nothing() {
    let yaml = FIXTURE.replace("current-context: prod\n", "");
    assert!(contexts(&kubeconfig(&yaml)).iter().all(|e| !e.current));
}

#[test]
fn an_empty_namespace_falls_back_to_default() {
    let yaml = "
apiVersion: v1
kind: Config
contexts:
- name: x
  context: {cluster: c, user: u, namespace: ''}
";
    assert_eq!(contexts(&kubeconfig(yaml))[0].namespace, "default");
}

#[test]
fn duplicate_names_keep_the_first() {
    let yaml = "
apiVersion: v1
kind: Config
contexts:
- name: x
  context: {cluster: first, user: u}
- name: x
  context: {cluster: second, user: u}
";
    let entries = contexts(&kubeconfig(yaml));
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].cluster, "first");
}

#[test]
fn no_contexts_gives_an_empty_list() {
    assert!(contexts(&kubeconfig("apiVersion: v1\nkind: Config\n")).is_empty());
}
