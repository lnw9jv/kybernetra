//! Endpoint fingerprints and cluster identity, from synthetic kubeconfigs and
//! mock responses. No socket is opened.

mod support;

use std::sync::{Arc, Mutex};

use kube::Config;
use kube::config::{KubeConfigOptions, Kubeconfig};
use kybernetra::cluster::{ClusterId, EndpointId, Identity};
use kybernetra_cluster::kube::{
    NO_TLS_TEXT, NO_UID_TEXT, OTHER_TEXT, REFUSED_TEXT, REQUEST_TIMEOUT, UNREAD_TEXT,
    UNVERIFIED_TEXT, endpoint, identity,
};
use serde_json::{Value, json};
use support::{client_and_handle, json_response};

/// Synthetic bytes wrapped in a PEM block: no client is built here.
const CA_A_DATA: &str =
    "LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0tClFVRkJRUT09Ci0tLS0tRU5EIENFUlRJRklDQVRFLS0tLS0K";
const CA_B_DATA: &str =
    "LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0tClFrSkNRZz09Ci0tLS0tRU5EIENFUlRJRklDQVRFLS0tLS0K";
const CA_AB_DATA: &str = "LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0tClFVRkJRUT09Ci0tLS0tRU5EIENFUlRJRklDQVRFLS0tLS0KLS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0tClFrSkNRZz09Ci0tLS0tRU5EIENFUlRJRklDQVRFLS0tLS0K";
const CA_BAA_DATA: &str = "LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0tClFrSkNRZz09Ci0tLS0tRU5EIENFUlRJRklDQVRFLS0tLS0KLS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0tClFVRkJRUT09Ci0tLS0tRU5EIENFUlRJRklDQVRFLS0tLS0KLS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0tClFVRkJRUT09Ci0tLS0tRU5EIENFUlRJRklDQVRFLS0tLS0K";
const CA_A_PEM: &str = "-----BEGIN CERTIFICATE-----\nQUFBQQ==\n-----END CERTIFICATE-----\n";

async fn config_of(cluster: &[&str]) -> Config {
    let fields: String = cluster
        .iter()
        .map(|field| format!("    {field}\n"))
        .collect();
    let yaml = format!(
        "apiVersion: v1\nkind: Config\ncurrent-context: ctx\n\
         clusters:\n- name: c\n  cluster:\n{fields}\
         users:\n- name: u\n  user: {{}}\n\
         contexts:\n- name: ctx\n  context: {{cluster: c, user: u}}\n"
    );
    let kubeconfig = Kubeconfig::from_yaml(&yaml).expect("fixture parses");
    Config::from_custom_kubeconfig(kubeconfig, &KubeConfigOptions::default())
        .await
        .expect("config resolves")
}

async fn endpoint_of(cluster: &[&str]) -> Result<EndpointId, &'static str> {
    endpoint(&config_of(cluster).await)
}

async fn known(cluster: &[&str]) -> EndpointId {
    endpoint_of(cluster).await.expect("endpoint is known")
}

const BASE: &str = "server: https://api.example";

#[tokio::test]
async fn one_server_spelled_differently_is_one_endpoint() {
    let base = known(&[BASE]).await;
    assert_eq!(known(&["server: https://API.example"]).await, base);
    assert_eq!(known(&["server: https://api.example:443"]).await, base);
    assert_eq!(known(&["server: https://api.example/"]).await, base);
}

#[tokio::test]
async fn another_port_or_tls_name_is_another_endpoint() {
    let base = known(&[BASE]).await;
    assert_ne!(known(&["server: https://api.example:8443"]).await, base);
    assert_ne!(known(&[BASE, "tls-server-name: other.example"]).await, base);
}

#[tokio::test]
async fn paths_behind_one_host_and_ca_are_apart() {
    let a = known(&[
        "server: https://api.example/k8s/clusters/a",
        &format!("certificate-authority-data: {CA_A_DATA}"),
    ])
    .await;
    let b = known(&[
        "server: https://api.example/k8s/clusters/b",
        &format!("certificate-authority-data: {CA_A_DATA}"),
    ])
    .await;
    assert_ne!(a, b);
}

#[tokio::test]
async fn a_tls_name_that_repeats_the_host_changes_nothing() {
    let base = known(&[BASE]).await;
    assert_eq!(known(&[BASE, "tls-server-name: api.example"]).await, base);
}

#[tokio::test]
async fn a_ca_file_and_the_same_ca_inline_are_one_endpoint() {
    let dir = tempfile::tempdir().expect("scratch dir");
    let ca = dir.path().join("ca.crt");
    std::fs::write(&ca, CA_A_PEM).expect("write CA");
    let from_file = known(&[BASE, &format!("certificate-authority: {}", ca.display())]).await;
    let inline = known(&[BASE, &format!("certificate-authority-data: {CA_A_DATA}")]).await;
    assert_eq!(from_file, inline);
}

#[tokio::test]
async fn system_roots_and_an_explicit_ca_are_apart() {
    let system = known(&[BASE]).await;
    let explicit = known(&[BASE, &format!("certificate-authority-data: {CA_A_DATA}")]).await;
    assert_ne!(system, explicit);
}

#[tokio::test]
async fn order_and_repetition_of_ca_certificates_do_not_matter() {
    let ab = known(&[BASE, &format!("certificate-authority-data: {CA_AB_DATA}")]).await;
    let baa = known(&[BASE, &format!("certificate-authority-data: {CA_BAA_DATA}")]).await;
    let a = known(&[BASE, &format!("certificate-authority-data: {CA_A_DATA}")]).await;
    let b = known(&[BASE, &format!("certificate-authority-data: {CA_B_DATA}")]).await;
    assert_eq!(ab, baa);
    assert_ne!(ab, a);
    assert_ne!(ab, b);
}

#[tokio::test]
async fn a_proxy_changes_nothing() {
    let base = known(&[BASE]).await;
    assert_eq!(
        known(&[BASE, "proxy-url: http://proxy.example:8080"]).await,
        base
    );
}

#[tokio::test]
async fn credentials_in_the_url_change_nothing_and_are_not_shown() {
    let base = known(&[BASE]).await;
    let with_credentials = known(&["server: https://u:SYNTHETIC@api.example"]).await;
    assert_eq!(with_credentials, base);
    let shown = format!("{with_credentials:?}");
    assert!(!shown.contains("SYNTHETIC"), "credentials leaked: {shown}");
    assert!(!shown.contains("api.example"), "host leaked: {shown}");
}

#[tokio::test]
async fn an_unverified_server_has_no_endpoint() {
    assert_eq!(
        endpoint_of(&["server: http://api.example"]).await,
        Err(NO_TLS_TEXT)
    );
    assert_eq!(
        endpoint_of(&[BASE, "insecure-skip-tls-verify: true"]).await,
        Err(UNVERIFIED_TEXT)
    );
}

#[tokio::test]
async fn the_fingerprint_is_stable() {
    assert_eq!(
        known(&[BASE]).await,
        EndpointId::new("sha256:db61158865bafe4025216b9874b12136d6f7a39305409835011f3d4a14af2927")
    );
    assert_eq!(
        known(&[
            "server: https://API.example:6443/k8s/clusters/prod/",
            "tls-server-name: tls.example",
            &format!("certificate-authority-data: {CA_AB_DATA}"),
        ])
        .await,
        EndpointId::new("sha256:1d21ee84c7823464fce46f3ecc3212213413f5971e11eb702bfa70001a234386")
    );
}

fn kube_system(name: Option<&str>, uid: Option<&str>) -> Value {
    let mut metadata = json!({});
    if let Some(name) = name {
        metadata["name"] = json!(name);
    }
    if let Some(uid) = uid {
        metadata["uid"] = json!(uid);
    }
    json!({
        "kind": "PartialObjectMetadata",
        "apiVersion": "meta.k8s.io/v1",
        "metadata": metadata,
    })
}

fn status_body(code: u16, reason: &str, message: &str) -> Value {
    json!({
        "kind": "Status",
        "apiVersion": "v1",
        "metadata": {},
        "status": "Failure",
        "message": message,
        "reason": reason,
        "code": code,
    })
}

async fn answer(code: u16, body: Value, endpoint: &EndpointId) -> Identity {
    let (client, mut handle) = client_and_handle();
    tokio::spawn(async move {
        if let Some((_request, send)) = handle.next_request().await {
            send.send_response(json_response(code, &body));
        }
    });
    identity(&client, endpoint).await
}

fn endpoint_id() -> EndpointId {
    EndpointId::new("sha256:synthetic")
}

#[tokio::test]
async fn a_cluster_is_told_by_the_uid_of_kube_system() {
    let (client, mut handle) = client_and_handle();
    let endpoint = endpoint_id();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let record = seen.clone();
    tokio::spawn(async move {
        if let Some((request, send)) = handle.next_request().await {
            let accept = request
                .headers()
                .get("accept")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            record.lock().unwrap().push(format!(
                "{} {} accept={accept}",
                request.method(),
                request.uri().path()
            ));
            send.send_response(json_response(
                200,
                &kube_system(Some("kube-system"), Some("uid-1")),
            ));
        }
    });
    let found = identity(&client, &endpoint).await;
    assert_eq!(
        found,
        Identity::Known {
            cluster: ClusterId::new("uid-1"),
            endpoint,
        }
    );
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "exactly one request: {seen:?}");
    assert!(
        seen[0].starts_with("GET /api/v1/namespaces/kube-system "),
        "{seen:?}"
    );
    assert!(
        seen[0].contains("PartialObjectMetadata"),
        "must ask for metadata only: {seen:?}"
    );
}

#[tokio::test]
async fn one_cluster_through_two_endpoints_has_one_id() {
    let e1 = EndpointId::new("sha256:one");
    let e2 = EndpointId::new("sha256:two");
    let body = kube_system(Some("kube-system"), Some("uid-1"));
    let first = answer(200, body.clone(), &e1).await;
    let second = answer(200, body, &e2).await;
    match (first, second) {
        (
            Identity::Known {
                cluster: c1,
                endpoint: p1,
            },
            Identity::Known {
                cluster: c2,
                endpoint: p2,
            },
        ) => {
            assert_eq!(c1, c2);
            assert_ne!(p1, p2);
        }
        other => panic!("expected two known identities, got {other:?}"),
    }
}

#[tokio::test]
async fn a_recreated_cluster_behind_one_endpoint_is_another() {
    let endpoint = endpoint_id();
    let first = answer(
        200,
        kube_system(Some("kube-system"), Some("uid-1")),
        &endpoint,
    )
    .await;
    let second = answer(
        200,
        kube_system(Some("kube-system"), Some("uid-2")),
        &endpoint,
    )
    .await;
    match (first, second) {
        (
            Identity::Known {
                cluster: c1,
                endpoint: p1,
            },
            Identity::Known {
                cluster: c2,
                endpoint: p2,
            },
        ) => {
            assert_ne!(c1, c2);
            assert_eq!(p1, p2);
        }
        other => panic!("expected two known identities, got {other:?}"),
    }
}

#[tokio::test]
async fn a_refusal_is_unclear() {
    let endpoint = endpoint_id();
    let refused = answer(403, status_body(403, "Forbidden", "SYNTHETIC"), &endpoint).await;
    assert_eq!(refused, Identity::Unclear(REFUSED_TEXT));
}

#[tokio::test]
async fn a_failed_read_is_unclear_and_quotes_nothing() {
    let endpoint = endpoint_id();
    for (code, reason) in [
        (401, "Unauthorized"),
        (404, "NotFound"),
        (500, "InternalError"),
    ] {
        let failed = answer(code, status_body(code, reason, "SYNTHETIC"), &endpoint).await;
        assert_eq!(failed, Identity::Unclear(UNREAD_TEXT), "HTTP {code}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_server_that_never_answers_is_unclear() {
    let (client, _handle) = client_and_handle();
    let started = tokio::time::Instant::now();
    let found = identity(&client, &endpoint_id()).await;
    assert_eq!(found, Identity::Unclear(UNREAD_TEXT));
    assert_eq!(started.elapsed(), REQUEST_TIMEOUT);
}

#[tokio::test]
async fn another_namespace_in_the_answer_is_unclear() {
    let endpoint = endpoint_id();
    for name in [Some("default"), Some(""), None] {
        let found = answer(200, kube_system(name, Some("uid-1")), &endpoint).await;
        assert_eq!(found, Identity::Unclear(OTHER_TEXT), "name {name:?}");
    }
}

#[tokio::test]
async fn an_invalid_uid_is_unclear() {
    let endpoint = endpoint_id();
    let long = "a".repeat(65);
    let cases = [
        ("missing", None),
        ("empty", Some("")),
        ("too long", Some(long.as_str())),
        ("space", Some("a b")),
        ("newline", Some("a\nb")),
        ("demo prefix", Some("demo:x")),
    ];
    for (case, value) in cases {
        let found = answer(200, kube_system(Some("kube-system"), value), &endpoint).await;
        assert_eq!(found, Identity::Unclear(NO_UID_TEXT), "{case}");
    }
}
