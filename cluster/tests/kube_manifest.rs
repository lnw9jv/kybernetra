mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use kybernetra::catalog::Resource;
use kybernetra::manifest::Manifest;
use kybernetra::session::Failure;
use kybernetra::topology::{ObjectRef, TopologyError};
use kybernetra_cluster::kube::manifest;
use serde_json::{Value, json};
use support::{client_and_handle, json_response, status};

fn object(group: &str, kind: &str, plural: &str, namespace: &str) -> ObjectRef {
    ObjectRef {
        resource: Resource {
            group: group.into(),
            version: "v1".into(),
            kind: kind.into(),
            singular: kind.to_lowercase(),
            plural: plural.into(),
            short_names: vec![],
            namespaced: !namespace.is_empty(),
        },
        namespace: namespace.into(),
        name: "one".into(),
        uid: "u1".into(),
    }
}

/// Answers every request with `code` and `body`; returns what was asked too.
async fn read(
    object: ObjectRef,
    code: u16,
    body: Value,
) -> (Result<Manifest, TopologyError>, Vec<String>) {
    let (client, mut handle) = client_and_handle();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let record = seen.clone();
    tokio::spawn(async move {
        while let Some((request, send)) = handle.next_request().await {
            let line = format!("{} {}", request.method(), request.uri());
            record.lock().unwrap().push(line);
            send.send_response(json_response(code, &body));
        }
    });
    let result = manifest(&client, &object).await;
    let seen = seen.lock().unwrap().clone();
    (result, seen)
}

fn config_map() -> Value {
    json!({
        "kind": "ConfigMap", "apiVersion": "v1",
        "metadata": {
            "name": "one", "namespace": "ns", "uid": "u1", "resourceVersion": "7",
            "generation": 2, "creationTimestamp": "2026-12-01T00:00:00Z",
            "managedFields": [{"manager": "kubectl", "operation": "Update"}],
            "labels": {"app": "checkout"},
        },
        "data": {"b": "yes", "a": "line 1\nline 2\n", "long": "word".repeat(60)},
        "status": {"seen": true},
    })
}

#[tokio::test]
async fn the_text_is_sorted_and_leaves_out_what_the_server_owns() {
    let object = object("", "ConfigMap", "configmaps", "ns");
    let (result, seen) = read(object, 200, config_map()).await;
    let shown = result.unwrap();
    let long = "word".repeat(60);
    assert_eq!(
        shown.text,
        format!(
            "apiVersion: v1\ndata:\n  a: |\n    line 1\n    line 2\n  b: \"yes\"\n  long: {long}\n\
             kind: ConfigMap\nmetadata:\n  labels:\n    app: checkout\n  name: one\n  namespace: ns\n"
        )
    );
    assert_eq!(shown.masked, None);
    assert_eq!(seen, ["GET /api/v1/namespaces/ns/configmaps/one"]);
}

/// A folded line would turn a one-word change into a paragraph of difference.
#[tokio::test]
async fn long_text_stays_on_one_line() {
    let mut body = config_map();
    body["data"] = json!({"long": "word ".repeat(60)});
    let object = object("", "ConfigMap", "configmaps", "ns");
    let text = read(object, 200, body).await.0.unwrap().text;
    let line = text.lines().find(|line| line.contains("long:")).unwrap();
    assert_eq!(line.matches("word").count(), 60, "{text}");
}

#[tokio::test]
async fn a_cluster_scoped_object_is_read_without_a_namespace() {
    let body = json!({"apiVersion": "rbac.example/v1", "kind": "Role", "rules": [],
        "metadata": {"name": "one", "uid": "u1"}});
    let (result, seen) = read(object("rbac.example", "Role", "roles", ""), 200, body).await;
    assert!(result.unwrap().text.contains("rules: []"));
    assert_eq!(seen, ["GET /apis/rbac.example/v1/roles/one"]);
}

fn secret() -> Value {
    json!({
        "apiVersion": "v1", "kind": "Secret", "type": "Opaque",
        "metadata": {"name": "one", "namespace": "ns", "uid": "u1", "annotations": {
            "kapp.k14s.io/original": "{\"data\":{\"password\":\"aHVudGVyMg==\"}}",
            "kubectl.kubernetes.io/last-applied-configuration":
                "{\"data\":{\"password\":\"aHVudGVyMg==\"}}"}},
        "data": {"password": "aHVudGVyMg==", "empty": ""},
    })
}

#[tokio::test]
async fn a_secret_has_a_masked_text_without_its_values() {
    let (result, _) = read(object("", "Secret", "secrets", "ns"), 200, secret()).await;
    let shown = result.unwrap();
    assert!(shown.text.contains("password: aHVudGVyMg=="));
    let masked = shown.masked.as_deref().expect("a Secret is masked");
    assert!(!masked.contains("aHVudGVyMg"), "{masked}");
    assert!(masked.contains("password: <hidden, 7 bytes>"), "{masked}");
    assert!(masked.contains("empty: <hidden, 0 bytes>"), "{masked}");
    // Which annotations are there is no secret; what they hold may be.
    assert!(
        masked.contains("kapp.k14s.io/original: <hidden>"),
        "{masked}"
    );
    // Debug output reaches panics and logs.
    let debug = format!("{shown:?}");
    assert!(!debug.contains("aHVudGVyMg"), "{debug}");
}

/// A custom resource may be called Secret too; only the core one is masked.
#[tokio::test]
async fn only_the_core_secret_is_masked() {
    let mut body = secret();
    body["apiVersion"] = json!("vault.example/v1");
    let object = object("vault.example", "Secret", "secrets", "ns");
    assert_eq!(read(object, 200, body).await.0.unwrap().masked, None);
}

#[tokio::test]
async fn what_went_wrong_is_told_apart_without_server_text() {
    let mut other = config_map();
    other["metadata"]["uid"] = json!("u2");
    let refused = |code, reason| status("", code, reason, "SENTINEL").body;
    let denied = Failure::Forbidden("cannot read configmaps in ns".into());
    let not_one = Failure::Unavailable("this kind cannot be read one object at a time".into());
    for (code, body, expected) in [
        (200, other, TopologyError::Replaced),
        (404, refused(404, "NotFound"), TopologyError::Missing),
        (
            403,
            refused(403, "Forbidden"),
            TopologyError::Failure(denied),
        ),
        (
            405,
            refused(405, "MethodNotAllowed"),
            TopologyError::Failure(not_one),
        ),
    ] {
        let object = object("", "ConfigMap", "configmaps", "ns");
        assert_eq!(read(object, code, body).await.0, Err(expected), "{code}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_silent_server_does_not_hold_the_view_for_good() {
    let (client, _handle) = client_and_handle();
    let object = object("", "ConfigMap", "configmaps", "ns");
    let read = tokio::time::timeout(Duration::from_secs(60), manifest(&client, &object));
    let timed_out = Failure::Disconnected("request timed out".into());
    assert_eq!(
        read.await.expect("a limit"),
        Err(TopologyError::Failure(timed_out))
    );
}

/// The API checks base64 before it stores it, but a reader must not rely on it.
#[tokio::test]
async fn values_that_are_not_base64_are_masked_too() {
    for value in ["=", "====", "a", "abc", "ก"] {
        let mut body = secret();
        body["data"] = json!({"odd": value});
        let object = object("", "Secret", "secrets", "ns");
        let masked = read(object, 200, body).await.0.unwrap().masked.unwrap();
        assert!(masked.contains("odd: <hidden, 0 bytes>"), "{masked}");
    }
}
