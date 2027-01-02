//! A tower-test service that answers by request path. No socket is opened.
#![allow(dead_code)] // each test crate uses a different subset

use http::{Request, Response};
use kube::Client;
use kube::client::Body;
use kybernetra::cluster::{Access, ClusterId, EndpointId, Identity, Revision};
use kybernetra_cluster::settings::Store;
use serde_json::{Value, json};

pub struct Route {
    pub path: &'static str,
    pub code: u16,
    pub body: Value,
}

pub fn ok(path: &'static str, body: Value) -> Route {
    Route {
        path,
        code: 200,
        body,
    }
}

/// A request to this path is never answered.
pub fn hang(path: &'static str) -> Route {
    Route {
        path,
        code: 0,
        body: Value::Null,
    }
}

pub fn status(path: &'static str, code: u16, reason: &str, message: &str) -> Route {
    Route {
        path,
        code,
        body: json!({
            "kind": "Status", "apiVersion": "v1", "metadata": {},
            "status": "Failure", "message": message, "reason": reason, "code": code,
        }),
    }
}

/// Answers each request by `uri().path()`; unknown paths get a 404 Status.
pub fn serve(routes: Vec<Route>) -> Client {
    let (service, mut handle) = tower_test::mock::pair::<Request<Body>, Response<Body>>();
    tokio::spawn(async move {
        let mut unanswered = Vec::new(); // kept alive so the request stays pending
        while let Some((request, send)) = handle.next_request().await {
            let path = request.uri().path().to_string();
            if routes.iter().any(|r| r.path == path && r.code == 0) {
                unanswered.push(send);
                continue;
            }
            let (code, body) = match routes.iter().find(|r| r.path == path) {
                Some(route) => (route.code, route.body.clone()),
                None => {
                    let missing = status("", 404, "NotFound", "no route");
                    (missing.code, missing.body)
                }
            };
            let response = Response::builder()
                .status(code)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap();
            send.send_response(response);
        }
    });
    Client::new(service, "default")
}

pub type MockHandle = tower_test::mock::Handle<Request<Body>, Response<Body>>;

/// A client plus the handle a test drives itself, for scripted sequences.
pub fn client_and_handle() -> (Client, MockHandle) {
    let (service, handle) = tower_test::mock::pair::<Request<Body>, Response<Body>>();
    (Client::new(service, "default"), handle)
}

pub fn json_response(code: u16, body: &Value) -> Response<Body> {
    Response::builder()
        .status(code)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(body).unwrap()))
        .unwrap()
}

/// A temporary store where one synthetic cluster is already writable, and the
/// identity and revision that made it so.
pub fn writable() -> (Store, ClusterId, EndpointId, Revision) {
    let store = Store::temp();
    let cluster = ClusterId::new("uid-synthetic");
    let endpoint = EndpointId::new("sha256:synthetic");
    let identity = Identity::Known {
        cluster: cluster.clone(),
        endpoint: endpoint.clone(),
    };
    let seen = match store.access(None, &identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("expected read-only before opening, got {other:?}"),
    };
    let revision = match store.turn_read_only_off(None, seen.as_ref(), &identity) {
        Ok(Access::Writable(revision)) => revision,
        other => panic!("expected writable, got {other:?}"),
    };
    (store, cluster, endpoint, revision)
}
