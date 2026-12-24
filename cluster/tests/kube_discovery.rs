mod support;

use std::io;

use kube::Error;
use kube::core::Status;
use kybernetra::session::Failure;
use std::time::Duration;

use kybernetra::session::Skipped;
use kybernetra_cluster::kube::{UNAUTHORIZED_TEXT, classify, discover, discover_within};
use serde_json::json;
use support::{hang, ok, serve, status};

fn api_error(code: u16, reason: &str, message: &str) -> Error {
    Error::Api(Status::failure(message, reason).with_code(code).boxed())
}

fn resource(
    name: &str,
    kind: &str,
    short: &[&str],
    namespaced: bool,
    verbs: &[&str],
) -> serde_json::Value {
    json!({
        "name": name, "singularName": kind.to_lowercase(), "namespaced": namespaced,
        "kind": kind, "verbs": verbs, "shortNames": short,
    })
}

const FULL: &[&str] = &["get", "list", "watch"];

#[tokio::test]
async fn discovers_core_apps_and_crd_with_short_names() {
    let client = serve(vec![
        ok(
            "/api",
            json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []}),
        ),
        ok(
            "/api/v1",
            json!({"groupVersion": "v1", "resources": [
                resource("pods", "Pod", &["po"], true, FULL),
                resource("pods/log", "Pod", &[], true, &["get"]),
                resource("bindings", "Binding", &[], true, &["create"]),
            ]}),
        ),
        ok(
            "/apis",
            json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [
                {"name": "apps", "versions": [{"groupVersion": "apps/v1", "version": "v1"}],
                 "preferredVersion": {"groupVersion": "apps/v1", "version": "v1"}},
                {"name": "example.com",
                 "versions": [{"groupVersion": "example.com/v1", "version": "v1"},
                              {"groupVersion": "example.com/v1alpha1", "version": "v1alpha1"}],
                 "preferredVersion": {"groupVersion": "example.com/v1alpha1", "version": "v1alpha1"}},
                {"name": "metrics.k8s.io",
                 "versions": [{"groupVersion": "metrics.k8s.io/v1beta1", "version": "v1beta1"}],
                 "preferredVersion": {"groupVersion": "metrics.k8s.io/v1beta1", "version": "v1beta1"}},
            ]}),
        ),
        ok(
            "/apis/apps/v1",
            json!({"groupVersion": "apps/v1", "resources": [
            resource("deployments", "Deployment", &["deploy"], true, FULL)]}),
        ),
        ok(
            "/apis/example.com/v1alpha1",
            json!({"groupVersion": "example.com/v1alpha1", "resources": [
            resource("widgets", "Widget", &["wd"], true, FULL)]}),
        ),
        status(
            "/apis/metrics.k8s.io/v1beta1",
            503,
            "ServiceUnavailable",
            "unavailable",
        ),
    ]);

    let found = discover(&client).await.expect("discovery").resources;

    let summary: Vec<_> = found
        .iter()
        .map(|r| {
            (
                r.group.as_str(),
                r.version.as_str(),
                r.plural.as_str(),
                r.short_names.clone(),
                r.namespaced,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("", "v1", "pods", vec!["po".to_string()], true),
            (
                "apps",
                "v1",
                "deployments",
                vec!["deploy".to_string()],
                true
            ),
            (
                "example.com",
                "v1alpha1",
                "widgets",
                vec!["wd".to_string()],
                true
            ),
        ]
    );
    assert_eq!(found[0].kind, "Pod");
    assert_eq!(found[0].singular, "pod");
}

#[tokio::test]
async fn falls_back_to_the_first_version_without_a_preferred_one() {
    let client = serve(vec![
        ok(
            "/api",
            json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []}),
        ),
        ok("/api/v1", json!({"groupVersion": "v1", "resources": []})),
        ok(
            "/apis",
            json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [
            {"name": "x.io", "versions": [{"groupVersion": "x.io/v2", "version": "v2"}]}]}),
        ),
        ok(
            "/apis/x.io/v2",
            json!({"groupVersion": "x.io/v2", "resources": [
            resource("things", "Thing", &[], false, FULL)]}),
        ),
    ]);

    let found = discover(&client).await.expect("discovery").resources;
    assert_eq!(
        (found[0].version.as_str(), found[0].namespaced),
        ("v2", false)
    );
}

#[tokio::test]
async fn an_empty_singular_name_falls_back_to_the_lowercased_kind() {
    let client = serve(vec![
        ok(
            "/api",
            json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []}),
        ),
        ok(
            "/api/v1",
            json!({"groupVersion": "v1", "resources": [
            {"name": "things", "singularName": "", "namespaced": true, "kind": "Thing", "verbs": FULL}]}),
        ),
        ok(
            "/apis",
            json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": []}),
        ),
    ]);

    let found = discover(&client).await.expect("discovery").resources;
    assert_eq!(found[0].singular, "thing");
    assert!(found[0].short_names.is_empty());
}

#[tokio::test]
async fn unauthorized_core_fails_whole_discovery() {
    let client = serve(vec![status("/api", 401, "Unauthorized", "Bearer abc")]);
    assert_eq!(
        discover(&client).await,
        Err(Failure::Unauthorized(UNAUTHORIZED_TEXT.into()))
    );
}

#[tokio::test]
async fn an_unauthorized_group_is_skipped_not_fatal() {
    let mut routes = core_routes();
    routes.extend([
        ok(
            "/apis",
            json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [
            {"name": "apps", "versions": [{"groupVersion": "apps/v1", "version": "v1"}],
             "preferredVersion": {"groupVersion": "apps/v1", "version": "v1"}}]}),
        ),
        status("/apis/apps/v1", 401, "Unauthorized", "expired"),
    ]);
    let client = serve(routes);
    let found = discover(&client).await.expect("discovery");
    assert!(found.resources.iter().any(|r| r.plural == "pods"));
    assert_eq!(
        found.skipped,
        Skipped {
            forbidden: 0,
            unavailable: 1
        }
    );
}

#[tokio::test]
async fn skipped_groups_are_counted_by_why() {
    let group = |name: &str| {
        json!({"name": name, "versions": [{"groupVersion": format!("{name}/v1"), "version": "v1"}],
         "preferredVersion": {"groupVersion": format!("{name}/v1"), "version": "v1"}})
    };
    let client = serve(vec![
        ok(
            "/api",
            json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []}),
        ),
        ok("/api/v1", json!({"groupVersion": "v1", "resources": []})),
        ok(
            "/apis",
            json!({"kind": "APIGroupList", "apiVersion": "v1",
            "groups": [group("fine.io"), group("denied.io"), group("broken.io")]}),
        ),
        ok(
            "/apis/fine.io/v1",
            json!({"groupVersion": "fine.io/v1", "resources": [
            resource("things", "Thing", &[], false, FULL)]}),
        ),
        status("/apis/denied.io/v1", 403, "Forbidden", "no"),
        status("/apis/broken.io/v1", 500, "InternalError", "boom"),
    ]);

    let found = discover(&client).await.expect("discovery");
    assert_eq!(found.resources.len(), 1, "the readable group is kept");
    assert_eq!(
        found.skipped,
        Skipped {
            forbidden: 1,
            unavailable: 1
        }
    );
}

#[tokio::test]
async fn a_kind_only_an_older_version_serves_is_still_listed() {
    let client = serve(vec![
        ok(
            "/api",
            json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []}),
        ),
        ok("/api/v1", json!({"groupVersion": "v1", "resources": []})),
        ok(
            "/apis",
            json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [
            {"name": "x.io", "versions": [
                {"groupVersion": "x.io/v1beta1", "version": "v1beta1"},
                {"groupVersion": "x.io/v1", "version": "v1"}],
             "preferredVersion": {"groupVersion": "x.io/v1", "version": "v1"}}]}),
        ),
        ok(
            "/apis/x.io/v1",
            json!({"groupVersion": "x.io/v1", "resources": [
            resource("things", "Thing", &[], false, FULL)]}),
        ),
        ok(
            "/apis/x.io/v1beta1",
            json!({"groupVersion": "x.io/v1beta1", "resources": [
            resource("things", "Thing", &[], false, FULL),
            resource("olds", "Old", &[], false, FULL)]}),
        ),
    ]);
    let found = discover(&client).await.expect("discovery");
    let listed: Vec<_> = found
        .resources
        .iter()
        .map(|r| (r.plural.as_str(), r.version.as_str()))
        .collect();
    assert_eq!(listed, [("things", "v1"), ("olds", "v1beta1")]);
    assert!(found.skipped.is_empty());
}

#[tokio::test]
async fn a_failing_older_version_is_counted_and_keeps_the_preferred_one() {
    let client = serve(vec![
        ok(
            "/api",
            json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []}),
        ),
        ok("/api/v1", json!({"groupVersion": "v1", "resources": []})),
        ok(
            "/apis",
            json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [
            {"name": "x.io", "versions": [
                {"groupVersion": "x.io/v1", "version": "v1"},
                {"groupVersion": "x.io/v1beta1", "version": "v1beta1"}],
             "preferredVersion": {"groupVersion": "x.io/v1", "version": "v1"}}]}),
        ),
        ok(
            "/apis/x.io/v1",
            json!({"groupVersion": "x.io/v1", "resources": [
            resource("things", "Thing", &[], false, FULL)]}),
        ),
        status("/apis/x.io/v1beta1", 500, "InternalError", "boom"),
    ]);
    let found = discover(&client).await.expect("discovery");
    assert_eq!(found.resources.len(), 1);
    // Only that version may serve some kinds, so the note must stay.
    assert_eq!(found.skipped.unavailable, 1);
}

#[tokio::test]
async fn a_failing_preferred_version_is_counted_even_if_an_older_one_answers() {
    let client = serve(vec![
        ok(
            "/api",
            json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []}),
        ),
        ok("/api/v1", json!({"groupVersion": "v1", "resources": []})),
        ok(
            "/apis",
            json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [
            {"name": "x.io", "versions": [
                {"groupVersion": "x.io/v1", "version": "v1"},
                {"groupVersion": "x.io/v1beta1", "version": "v1beta1"}],
             "preferredVersion": {"groupVersion": "x.io/v1", "version": "v1"}}]}),
        ),
        status("/apis/x.io/v1", 500, "InternalError", "boom"),
        ok(
            "/apis/x.io/v1beta1",
            json!({"groupVersion": "x.io/v1beta1", "resources": [
            resource("things", "Thing", &[], false, FULL)]}),
        ),
    ]);
    let found = discover(&client).await.expect("discovery");
    assert_eq!(found.resources.len(), 1);
    assert_eq!(found.skipped.unavailable, 1);
}

#[tokio::test]
async fn a_group_with_two_failing_versions_counts_once() {
    let client = serve(vec![
        ok(
            "/api",
            json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []}),
        ),
        ok("/api/v1", json!({"groupVersion": "v1", "resources": []})),
        ok(
            "/apis",
            json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [
            {"name": "x.io", "versions": [
                {"groupVersion": "x.io/v1", "version": "v1"},
                {"groupVersion": "x.io/v1beta1", "version": "v1beta1"}],
             "preferredVersion": {"groupVersion": "x.io/v1", "version": "v1"}}]}),
        ),
        status("/apis/x.io/v1", 500, "InternalError", "boom"),
        status("/apis/x.io/v1beta1", 500, "InternalError", "boom"),
    ]);
    let found = discover(&client).await.expect("discovery");
    assert_eq!(
        found.skipped,
        Skipped {
            forbidden: 0,
            unavailable: 1
        }
    );
}

#[tokio::test]
async fn group_requests_are_bounded_and_keep_every_group() {
    let (client, mut handle) = support::client_and_handle();
    let task = tokio::spawn(async move { discover(&client).await });
    let groups: Vec<_> = (0..40)
        .map(|i| {
            let gv = format!("g{i}.io/v1");
            json!({"name": format!("g{i}.io"), "versions": [{"groupVersion": gv, "version": "v1"}],
                   "preferredVersion": {"groupVersion": gv, "version": "v1"}})
        })
        .collect();
    let mut held = Vec::new(); // group requests seen, none answered yet
    loop {
        let next = tokio::time::timeout(Duration::from_millis(300), handle.next_request());
        let Ok(Some((request, send))) = next.await else {
            break; // nothing more arrives while these are held: the bound
        };
        let (code, body) = match request.uri().path() {
            "/api" => (
                200,
                json!({"kind": "APIVersions", "versions": [], "serverAddressByClientCIDRs": []}),
            ),
            "/apis" => (
                200,
                json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": groups}),
            ),
            _ => {
                held.push(send);
                continue;
            }
        };
        send.send_response(support::json_response(code, &body));
    }
    assert_eq!(held.len(), 12, "no more than 12 requests in flight");

    for send in held.drain(..) {
        send.send_response(support::json_response(
            404,
            &json!({
            "kind": "Status", "apiVersion": "v1", "metadata": {}, "status": "Failure",
            "message": "gone", "reason": "NotFound", "code": 404}),
        ));
    }
    while let Ok(Some((_, send))) =
        tokio::time::timeout(Duration::from_millis(300), handle.next_request()).await
    {
        send.send_response(support::json_response(
            404,
            &json!({
            "kind": "Status", "apiVersion": "v1", "metadata": {}, "status": "Failure",
            "message": "gone", "reason": "NotFound", "code": 404}),
        ));
    }
    let found = task.await.unwrap().expect("discovery");
    assert_eq!(found.skipped.unavailable, 40, "every group was still asked");
}

#[tokio::test]
async fn a_clean_discovery_skips_nothing() {
    let client = serve(vec![
        ok(
            "/api",
            json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []}),
        ),
        ok("/api/v1", json!({"groupVersion": "v1", "resources": []})),
        ok(
            "/apis",
            json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": []}),
        ),
    ]);
    assert!(discover(&client).await.unwrap().skipped.is_empty());
}

#[tokio::test]
async fn a_failing_apis_listing_fails_whole_discovery() {
    let client = serve(vec![
        ok(
            "/api",
            json!({"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []}),
        ),
        ok("/api/v1", json!({"groupVersion": "v1", "resources": []})),
        status("/apis", 500, "InternalError", "boom"),
    ]);
    assert_eq!(
        discover(&client).await,
        Err(Failure::Disconnected("HTTP 500 InternalError".into()))
    );
}

#[test]
fn classify_maps_status_codes() {
    let action = "list pods in default";
    assert_eq!(
        classify(&api_error(401, "", ""), action),
        Failure::Unauthorized(UNAUTHORIZED_TEXT.into())
    );
    assert_eq!(
        classify(&api_error(403, "Forbidden", ""), action),
        Failure::Forbidden("cannot list pods in default".into())
    );
    assert_eq!(
        classify(&api_error(500, "", ""), action),
        Failure::Disconnected("HTTP 500".into())
    );

    let refused = Error::Service(Box::new(io::Error::from(io::ErrorKind::ConnectionRefused)));
    assert_eq!(
        classify(&refused, action),
        Failure::Disconnected("network error (ConnectionRefused)".into())
    );
    let other = Error::LinesCodecMaxLineLengthExceeded;
    assert_eq!(
        classify(&other, action),
        Failure::Disconnected("network error".into())
    );
}

#[test]
fn a_credential_plugin_failure_is_unauthorized_without_its_output() {
    let plugin = io::Error::other("plugin said: token=hunter2");
    let error = Error::Auth(kube::client::AuthError::AuthExecStart(plugin));
    assert_eq!(
        classify(&error, "list pods in default"),
        Failure::Unauthorized(UNAUTHORIZED_TEXT.into())
    );
}

#[test]
fn classify_never_echoes_server_text() {
    let messages = [
        "Bearer eyJhbGciOi.eyJzdWIi.c2lnbmF0dXJl",
        "Authorization: Basic dXNlcjpwYXNz",
        r#"{"password":"hunter2"}"#,
        "https://user:pw@h/x?token=s3cret",
    ];
    for message in messages {
        let shown = [
            classify(&api_error(401, "", message), "list pods in default"),
            classify(&api_error(403, "", message), "list pods in default"),
            classify(&api_error(500, "", message), "list pods in default"),
        ];
        assert_eq!(
            shown,
            [
                Failure::Unauthorized(UNAUTHORIZED_TEXT.into()),
                Failure::Forbidden("cannot list pods in default".into()),
                Failure::Disconnected("HTTP 500".into()),
            ],
            "message {message:?}"
        );
    }
}

#[test]
fn classify_keeps_only_a_plain_reason() {
    assert_eq!(
        classify(&api_error(503, "ServiceUnavailable", "x"), "a"),
        Failure::Disconnected("HTTP 503 ServiceUnavailable".into())
    );
    for reason in ["x token=abc", "a/b", "Bearer eyJ.x", &"A".repeat(65)] {
        assert_eq!(
            classify(&api_error(503, reason, "x"), "a"),
            Failure::Disconnected("HTTP 503".into()),
            "reason {reason:?}"
        );
    }
}

const SHORT: Duration = Duration::from_millis(50);
const CORE: &str =
    r#"{"kind": "APIVersions", "versions": ["v1"], "serverAddressByClientCIDRs": []}"#;

fn core_routes() -> Vec<support::Route> {
    vec![
        ok("/api", serde_json::from_str(CORE).unwrap()),
        ok(
            "/api/v1",
            json!({"groupVersion": "v1", "resources": [
            resource("pods", "Pod", &["po"], true, FULL)]}),
        ),
    ]
}

/// Fails the test instead of hanging it if a timeout does not fire.
async fn bounded<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("discovery did not finish")
}

#[tokio::test]
async fn a_group_that_never_answers_is_skipped() {
    let mut routes = core_routes();
    routes.push(ok(
        "/apis",
        json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [
            {"name": "apps", "versions": [{"groupVersion": "apps/v1", "version": "v1"}],
             "preferredVersion": {"groupVersion": "apps/v1", "version": "v1"}},
            {"name": "slow.io", "versions": [{"groupVersion": "slow.io/v1", "version": "v1"}],
             "preferredVersion": {"groupVersion": "slow.io/v1", "version": "v1"}},
        ]}),
    ));
    routes.push(ok(
        "/apis/apps/v1",
        json!({"groupVersion": "apps/v1", "resources": [
        resource("deployments", "Deployment", &["deploy"], true, FULL)]}),
    ));
    routes.push(hang("/apis/slow.io/v1"));
    let client = serve(routes);

    let found = bounded(discover_within(&client, SHORT))
        .await
        .expect("discovery");

    let plurals: Vec<_> = found.iter().map(|r| r.plural.as_str()).collect();
    assert_eq!(plurals, ["pods", "deployments"]);
}

#[tokio::test(start_paused = true)]
async fn many_silent_groups_share_one_deadline() {
    let names: Vec<String> = std::iter::once("fine.io".to_string())
        .chain((0..60).map(|i| format!("slow{i}.io")))
        .collect();
    let groups: Vec<_> = names
        .iter()
        .map(|name| {
            let version = json!({"groupVersion": format!("{name}/v1"), "version": "v1"});
            json!({"name": name, "versions": [version], "preferredVersion": version})
        })
        .collect();
    let mut routes = core_routes();
    routes.push(ok(
        "/apis",
        json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": groups}),
    ));
    routes.push(ok(
        "/apis/fine.io/v1",
        json!({"groupVersion": "fine.io/v1", "resources": [
        resource("things", "Thing", &[], false, FULL)]}),
    ));
    for name in &names[1..] {
        routes.push(hang(format!("/apis/{name}/v1").leak()));
    }
    let client = serve(routes);

    let started = tokio::time::Instant::now();
    let found = discover(&client).await.expect("discovery");

    // Without the shared deadline, five batches of 10 s each.
    assert!(started.elapsed() < Duration::from_secs(31));
    assert!(found.resources.iter().any(|r| r.plural == "things"));
    assert_eq!(found.skipped.unavailable, 60);
}

#[tokio::test(start_paused = true)]
async fn a_hung_group_does_not_hold_up_the_ones_behind_it() {
    let names: Vec<String> = (0..45).map(|i| format!("g{i}.io")).collect();
    let groups: Vec<_> = names
        .iter()
        .map(|name| {
            let version = json!({"groupVersion": format!("{name}/v1"), "version": "v1"});
            json!({"name": name, "versions": [version], "preferredVersion": version})
        })
        .collect();
    let mut routes = core_routes();
    routes.push(ok(
        "/apis",
        json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": groups}),
    ));
    for (i, name) in names.iter().enumerate() {
        let path = format!("/apis/{name}/v1").leak();
        // A whole window apart: waiting in order, each would stall the rest.
        routes.push(if [0, 12, 24].contains(&i) {
            hang(path)
        } else {
            ok(
                path,
                json!({"groupVersion": format!("{name}/v1"), "resources": [
                resource(&format!("things{i}"), "Thing", &[], false, FULL)]}),
            )
        });
    }
    let client = serve(routes);

    let started = tokio::time::Instant::now();
    let found = discover(&client).await.expect("discovery");

    assert!(started.elapsed() < Duration::from_secs(11));
    assert_eq!(found.skipped.unavailable, 3);
    // Every healthy group, in the server's order, after the core kinds.
    let plurals: Vec<_> = found
        .resources
        .iter()
        .filter(|r| !r.group.is_empty())
        .map(|r| r.plural.clone())
        .collect();
    let expected: Vec<_> = (0..45)
        .filter(|i| ![0, 12, 24].contains(i))
        .map(|i| format!("things{i}"))
        .collect();
    assert_eq!(plurals, expected);
}

#[tokio::test]
async fn a_hanging_apis_listing_times_out() {
    let mut routes = core_routes();
    routes.push(hang("/apis"));
    let client = serve(routes);

    let result = bounded(discover_within(&client, SHORT)).await;
    assert_eq!(
        result,
        Err(Failure::Disconnected("request timed out".into()))
    );
}

#[tokio::test]
async fn a_hanging_core_listing_times_out() {
    let client = serve(vec![hang("/api")]);

    let result = bounded(discover_within(&client, SHORT)).await;
    assert_eq!(
        result,
        Err(Failure::Disconnected("request timed out".into()))
    );
}

#[tokio::test]
async fn transient_503_on_an_api_group_is_retried_and_kept() {
    let (client, mut handle) = support::client_and_handle();
    let server = tokio::spawn(async move {
        let mut apps_calls = 0;
        while let Some((req, send)) = handle.next_request().await {
            let resp = match req.uri().path() {
                "/api" => support::json_response(200, &serde_json::from_str(CORE).unwrap()),
                "/api/v1" => support::json_response(
                    200,
                    &json!({"groupVersion": "v1", "resources": [
                        resource("pods", "Pod", &["po"], true, FULL)
                    ]}),
                ),
                "/apis" => support::json_response(
                    200,
                    &json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [{
                        "name": "apps",
                        "versions": [{"groupVersion": "apps/v1", "version": "v1"}],
                        "preferredVersion": {"groupVersion": "apps/v1", "version": "v1"},
                    }]}),
                ),
                "/apis/apps/v1" => {
                    apps_calls += 1;
                    if apps_calls == 1 {
                        let s = status("/apis/apps/v1", 503, "ServiceUnavailable", "busy");
                        support::json_response(s.code, &s.body)
                    } else {
                        support::json_response(
                            200,
                            &json!({"groupVersion": "apps/v1", "resources": [
                                resource("deployments", "Deployment", &["deploy"], true, FULL)
                            ]}),
                        )
                    }
                }
                other => {
                    let s = status("", 404, "NotFound", other);
                    support::json_response(s.code, &s.body)
                }
            };
            send.send_response(resp);
        }
        apps_calls
    });

    let found = bounded(discover_within(&client, Duration::from_secs(2)))
        .await
        .expect("discovery");
    drop(client);
    let apps_calls = server.await.expect("mock server");

    let plurals: Vec<_> = found.iter().map(|r| r.plural.as_str()).collect();
    assert_eq!(plurals, ["pods", "deployments"]);
    assert_eq!(apps_calls, 2);
}

#[tokio::test]
async fn forbidden_on_an_api_group_is_not_retried() {
    let (client, mut handle) = support::client_and_handle();
    let server = tokio::spawn(async move {
        let mut group_calls = 0;
        while let Some((req, send)) = handle.next_request().await {
            let resp = match req.uri().path() {
                "/api" => support::json_response(200, &serde_json::from_str(CORE).unwrap()),
                "/api/v1" => support::json_response(
                    200,
                    &json!({"groupVersion": "v1", "resources": [
                        resource("pods", "Pod", &["po"], true, FULL)
                    ]}),
                ),
                "/apis" => support::json_response(
                    200,
                    &json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [{
                        "name": "secret.io",
                        "versions": [{"groupVersion": "secret.io/v1", "version": "v1"}],
                        "preferredVersion": {"groupVersion": "secret.io/v1", "version": "v1"},
                    }]}),
                ),
                "/apis/secret.io/v1" => {
                    group_calls += 1;
                    let s = status("/apis/secret.io/v1", 403, "Forbidden", "denied");
                    support::json_response(s.code, &s.body)
                }
                other => {
                    let s = status("", 404, "NotFound", other);
                    support::json_response(s.code, &s.body)
                }
            };
            send.send_response(resp);
        }
        group_calls
    });

    let found = bounded(discover_within(&client, Duration::from_secs(2)))
        .await
        .expect("discovery");
    drop(client);
    let group_calls = server.await.expect("mock server");

    let plurals: Vec<_> = found.iter().map(|r| r.plural.as_str()).collect();
    assert_eq!(plurals, ["pods"]);
    assert_eq!(group_calls, 1);
}

#[tokio::test]
async fn transient_429_and_504_on_api_groups_are_retried_and_kept() {
    let (client, mut handle) = support::client_and_handle();
    let server = tokio::spawn(async move {
        let mut a_calls = 0;
        let mut b_calls = 0;
        while let Some((req, send)) = handle.next_request().await {
            let resp = match req.uri().path() {
                "/api" => support::json_response(200, &serde_json::from_str(CORE).unwrap()),
                "/api/v1" => support::json_response(
                    200,
                    &json!({"groupVersion": "v1", "resources": [
                        resource("pods", "Pod", &["po"], true, FULL)
                    ]}),
                ),
                "/apis" => support::json_response(
                    200,
                    &json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [
                        {
                            "name": "a.io",
                            "versions": [{"groupVersion": "a.io/v1", "version": "v1"}],
                            "preferredVersion": {"groupVersion": "a.io/v1", "version": "v1"},
                        },
                        {
                            "name": "b.io",
                            "versions": [{"groupVersion": "b.io/v1", "version": "v1"}],
                            "preferredVersion": {"groupVersion": "b.io/v1", "version": "v1"},
                        }
                    ]}),
                ),
                "/apis/a.io/v1" => {
                    a_calls += 1;
                    if a_calls == 1 {
                        let s = status("/apis/a.io/v1", 429, "TooManyRequests", "slow down");
                        support::json_response(s.code, &s.body)
                    } else {
                        support::json_response(
                            200,
                            &json!({"groupVersion": "a.io/v1", "resources": [
                                resource("alphas", "Alpha", &["al"], true, FULL)
                            ]}),
                        )
                    }
                }
                "/apis/b.io/v1" => {
                    b_calls += 1;
                    if b_calls == 1 {
                        let s = status("/apis/b.io/v1", 504, "Timeout", "gateway timeout");
                        support::json_response(s.code, &s.body)
                    } else {
                        support::json_response(
                            200,
                            &json!({"groupVersion": "b.io/v1", "resources": [
                                resource("betas", "Beta", &["be"], true, FULL)
                            ]}),
                        )
                    }
                }
                other => {
                    let s = status("", 404, "NotFound", other);
                    support::json_response(s.code, &s.body)
                }
            };
            send.send_response(resp);
        }
        (a_calls, b_calls)
    });

    let found = bounded(discover_within(&client, Duration::from_secs(2)))
        .await
        .expect("discovery");
    drop(client);
    let (a_calls, b_calls) = server.await.expect("mock server");

    let plurals: Vec<_> = found.iter().map(|r| r.plural.as_str()).collect();
    assert_eq!(plurals, ["pods", "alphas", "betas"]);
    assert_eq!((a_calls, b_calls), (2, 2));
}

#[tokio::test]
async fn persistent_503_on_an_api_group_stops_after_max_retries() {
    let (client, mut handle) = support::client_and_handle();
    let server = tokio::spawn(async move {
        let mut group_calls = 0;
        while let Some((req, send)) = handle.next_request().await {
            let resp = match req.uri().path() {
                "/api" => support::json_response(200, &serde_json::from_str(CORE).unwrap()),
                "/api/v1" => support::json_response(
                    200,
                    &json!({"groupVersion": "v1", "resources": [
                        resource("pods", "Pod", &["po"], true, FULL)
                    ]}),
                ),
                "/apis" => support::json_response(
                    200,
                    &json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [{
                        "name": "flaky.io",
                        "versions": [{"groupVersion": "flaky.io/v1", "version": "v1"}],
                        "preferredVersion": {"groupVersion": "flaky.io/v1", "version": "v1"},
                    }]}),
                ),
                "/apis/flaky.io/v1" => {
                    group_calls += 1;
                    let s = status("/apis/flaky.io/v1", 503, "ServiceUnavailable", "down");
                    support::json_response(s.code, &s.body)
                }
                other => {
                    let s = status("", 404, "NotFound", other);
                    support::json_response(s.code, &s.body)
                }
            };
            send.send_response(resp);
        }
        group_calls
    });

    let found = bounded(discover_within(&client, Duration::from_secs(2)))
        .await
        .expect("discovery");
    drop(client);
    let group_calls = server.await.expect("mock server");

    let plurals: Vec<_> = found.iter().map(|r| r.plural.as_str()).collect();
    assert_eq!(plurals, ["pods"]);
    assert_eq!(group_calls, 3);
}

#[tokio::test]
async fn retry_after_beyond_deadline_does_not_extend_timeout() {
    let (client, mut handle) = support::client_and_handle();
    let server = tokio::spawn(async move {
        let mut group_calls = 0;
        while let Some((req, send)) = handle.next_request().await {
            let resp = match req.uri().path() {
                "/api" => support::json_response(200, &serde_json::from_str(CORE).unwrap()),
                "/api/v1" => support::json_response(
                    200,
                    &json!({"groupVersion": "v1", "resources": [
                        resource("pods", "Pod", &["po"], true, FULL)
                    ]}),
                ),
                "/apis" => support::json_response(
                    200,
                    &json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [{
                        "name": "slow.io",
                        "versions": [{"groupVersion": "slow.io/v1", "version": "v1"}],
                        "preferredVersion": {"groupVersion": "slow.io/v1", "version": "v1"},
                    }]}),
                ),
                "/apis/slow.io/v1" => {
                    group_calls += 1;
                    support::json_response(
                        429,
                        &json!({
                            "kind": "Status", "apiVersion": "v1", "metadata": {},
                            "status": "Failure", "message": "wait",
                            "reason": "TooManyRequests", "code": 429,
                            "details": {"retryAfterSeconds": 5},
                        }),
                    )
                }
                other => {
                    let s = status("", 404, "NotFound", other);
                    support::json_response(s.code, &s.body)
                }
            };
            send.send_response(resp);
        }
        group_calls
    });

    let started = std::time::Instant::now();
    let found = bounded(discover_within(&client, Duration::from_millis(200)))
        .await
        .expect("discovery");
    let elapsed = started.elapsed();
    drop(client);
    let group_calls = server.await.expect("mock server");

    let plurals: Vec<_> = found.iter().map(|r| r.plural.as_str()).collect();
    assert_eq!(plurals, ["pods"]);
    assert_eq!(group_calls, 1);
    assert!(
        elapsed < Duration::from_secs(1),
        "retryAfterSeconds must not extend the deadline: {elapsed:?}"
    );
}

#[tokio::test]
async fn retry_after_seconds_is_honored_before_retrying() {
    let (client, mut handle) = support::client_and_handle();
    let server = tokio::spawn(async move {
        let mut group_calls = 0;
        while let Some((req, send)) = handle.next_request().await {
            let resp = match req.uri().path() {
                "/api" => support::json_response(200, &serde_json::from_str(CORE).unwrap()),
                "/api/v1" => support::json_response(
                    200,
                    &json!({"groupVersion": "v1", "resources": [
                        resource("pods", "Pod", &["po"], true, FULL)
                    ]}),
                ),
                "/apis" => support::json_response(
                    200,
                    &json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": [{
                        "name": "paced.io",
                        "versions": [{"groupVersion": "paced.io/v1", "version": "v1"}],
                        "preferredVersion": {"groupVersion": "paced.io/v1", "version": "v1"},
                    }]}),
                ),
                "/apis/paced.io/v1" => {
                    group_calls += 1;
                    if group_calls == 1 {
                        support::json_response(
                            429,
                            &json!({
                                "kind": "Status", "apiVersion": "v1", "metadata": {},
                                "status": "Failure", "message": "wait",
                                "reason": "TooManyRequests", "code": 429,
                                "details": {"retryAfterSeconds": 1},
                            }),
                        )
                    } else {
                        support::json_response(
                            200,
                            &json!({"groupVersion": "paced.io/v1", "resources": [
                                resource("paceditems", "PacedItem", &["pi"], true, FULL)
                            ]}),
                        )
                    }
                }
                other => {
                    let s = status("", 404, "NotFound", other);
                    support::json_response(s.code, &s.body)
                }
            };
            send.send_response(resp);
        }
        group_calls
    });

    let started = std::time::Instant::now();
    let found = bounded(discover_within(&client, Duration::from_secs(3)))
        .await
        .expect("discovery");
    let elapsed = started.elapsed();
    drop(client);
    let group_calls = server.await.expect("mock server");

    let plurals: Vec<_> = found.iter().map(|r| r.plural.as_str()).collect();
    assert_eq!(plurals, ["pods", "paceditems"]);
    assert_eq!(group_calls, 2);
    assert!(
        elapsed >= Duration::from_millis(900),
        "expected retry to wait for retryAfterSeconds=1, elapsed={elapsed:?}"
    );
}

/// A proxy or an overloaded server can answer in plain text, and kube drops the
/// `Retry-After` header, so there is nothing to read the wait from.
#[tokio::test(start_paused = true)]
async fn a_plain_text_429_waits_long_enough_to_be_answered() {
    let (client, mut handle) = support::client_and_handle();
    let start = tokio::time::Instant::now();
    tokio::spawn(async move {
        while let Some((req, send)) = handle.next_request().await {
            // Throttled for the first second, as `Retry-After: 1` would say.
            let resp = if start.elapsed() < Duration::from_secs(1) {
                http::Response::builder()
                    .status(429)
                    .header("retry-after", "1")
                    .body(kube::client::Body::from(b"Too many requests".to_vec()))
                    .unwrap()
            } else {
                let body = match req.uri().path() {
                    "/api" => serde_json::from_str(CORE).unwrap(),
                    "/api/v1" => json!({"groupVersion": "v1", "resources": [
                        resource("pods", "Pod", &["po"], true, FULL)]}),
                    _ => json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": []}),
                };
                support::json_response(200, &body)
            };
            send.send_response(resp);
        }
    });

    let found = discover(&client).await.expect("discovery").resources;
    assert_eq!(found[0].plural, "pods");
}

/// kube refreshes a token that is about to expire inside the request, and the
/// plugin may hand back another one like it every time.
#[tokio::test(start_paused = true)]
async fn required_listings_wait_for_a_slow_token_refresh() {
    let (client, mut handle) = support::client_and_handle();
    tokio::spawn(async move {
        while let Some((req, send)) = handle.next_request().await {
            let body = match req.uri().path() {
                "/api" => serde_json::from_str(CORE).unwrap(),
                "/api/v1" => json!({"groupVersion": "v1", "resources": [
                    resource("pods", "Pod", &["po"], true, FULL)]}),
                _ => json!({"kind": "APIGroupList", "apiVersion": "v1", "groups": []}),
            };
            tokio::time::sleep(Duration::from_secs(12)).await;
            send.send_response(support::json_response(200, &body));
        }
    });

    let found = discover(&client).await.expect("discovery");
    assert_eq!(found.resources[0].plural, "pods");
}
