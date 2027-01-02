use futures::executor::block_on;
use kybernetra::session::Failure;
use kybernetra_cluster::kube::{CONFIG_TEXT, Io, KubeConnector};
use kybernetra_cluster::mock::demo;
use kybernetra_cluster::settings::Store;
use kybernetra_cluster::{Connector as _, ContextEntry, Router, Source};

fn kubeconfig_entry(name: &str) -> ContextEntry {
    ContextEntry {
        name: name.into(),
        cluster: "c".into(),
        namespace: "default".into(),
        source: Source::Kubeconfig,
        current: false,
    }
}

#[test]
fn demo_entry_routes_to_mock() {
    let (entries, connector) = demo();
    let staging = connector.cluster(&entries[0]).expect("demo cluster");
    let router = Router::new(connector, None);

    let backend = block_on(router.connect(&entries[0], Store::temp())).expect("connects");
    assert_eq!(staging.connects(), 1);
    assert!(block_on(backend.discover()).is_ok());
}

#[test]
fn kubeconfig_entry_without_connector_is_config_failure() {
    let (_, connector) = demo();
    let router = Router::new(connector, None);

    let failure = block_on(router.connect(&kubeconfig_entry("kind-kyb-m2"), Store::temp()))
        .err()
        .expect("no kubeconfig loaded");
    assert_eq!(failure, Failure::Config("no kubeconfig loaded".into()));
}

#[test]
fn kubeconfig_entry_routes_to_kube_and_demo_never_does() {
    let (entries, connector) = demo();
    let staging = connector.cluster(&entries[0]).expect("demo cluster");
    let io = Io::new().expect("runtime");
    // An empty kubeconfig has no such context, so the kube side refuses with
    // its own fixed text. No request is sent.
    let kube = KubeConnector::new(Default::default(), io.handle());
    let router = Router::new(connector, Some(kube));

    let failure = block_on(router.connect(&kubeconfig_entry("missing"), Store::temp()))
        .err()
        .expect("kube refuses an unknown context");
    assert_eq!(failure, Failure::Config(CONFIG_TEXT.into()));
    assert_eq!(
        staging.connects(),
        0,
        "a kubeconfig entry never reaches the mock"
    );

    assert!(block_on(router.connect(&entries[0], Store::temp())).is_ok());
    assert_eq!(staging.connects(), 1, "a demo entry stays on the mock");
}
