//! What a row says of a Deployment, ReplicaSet and Pod.

use k8s_openapi::api::apps::v1::{Deployment, ReplicaSet};
use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::serde::de::DeserializeOwned;
use kybernetra::health::{Health, Level};
use kybernetra_cluster::kube::RowSource;
use serde_json::{Value, json};

#[track_caller]
fn check<K: RowSource + DeserializeOwned>(object: Value, expected: (u32, u32, &str, Level)) {
    let object: K = serde_json::from_value(object).expect("a valid object");
    let (ready, desired, status, level) = expected;
    assert_eq!(
        object.health(),
        Some(Health {
            ready,
            desired,
            status: status.into(),
            level
        })
    );
}

const DONE: Option<(&str, &str)> = Some(("True", "NewReplicaSetAvailable"));
const LATE: Option<(&str, &str)> = Some(("False", "ProgressDeadlineExceeded"));

/// `counts` are ready, updated and all replicas.
fn deployment(desired: i32, counts: [i32; 3], progress: Option<(&str, &str)>) -> Value {
    let conditions: Vec<Value> = progress
        .iter()
        .map(|(status, reason)| json!({"type": "Progressing", "status": status, "reason": reason}))
        .collect();
    json!({
        "metadata": {"name": "a", "generation": 2},
        "spec": {"replicas": desired, "selector": {}, "template": {}},
        "status": {"observedGeneration": 2, "readyReplicas": counts[0],
            "updatedReplicas": counts[1], "replicas": counts[2], "conditions": conditions},
    })
}

#[test]
fn a_deployment_says_whether_it_serves() {
    use Level::*;
    let check = check::<Deployment>;
    check(
        deployment(0, [0, 0, 0], DONE),
        (0, 0, "Scaled to 0", Neutral),
    );
    check(deployment(2, [0, 2, 2], LATE), (0, 2, "Unavailable", Bad));
    check(deployment(2, [2, 1, 3], LATE), (2, 2, "Degraded", Warning));
    // A quota, say, stops the rollout while the old Pods still serve.
    let stuck = Some(("False", "ReplicaSetCreateError"));
    check(deployment(2, [2, 0, 2], stuck), (2, 2, "Degraded", Warning));
    let rolling = Some(("True", "ReplicaSetUpdated"));
    check(
        deployment(2, [0, 2, 2], rolling),
        (0, 2, "Updating", Neutral),
    );
    check(deployment(2, [2, 2, 2], DONE), (2, 2, "Available", Good));
    check(deployment(2, [0, 2, 2], DONE), (0, 2, "Unavailable", Bad));
    check(deployment(2, [1, 2, 2], DONE), (1, 2, "Degraded", Warning));
    check(deployment(2, [2, 1, 3], None), (2, 2, "Updating", Neutral));
    check(deployment(2, [1, 2, 2], None), (1, 2, "Degraded", Warning));
    let mut unseen = deployment(2, [2, 2, 2], DONE);
    unseen["metadata"]["generation"] = json!(3);
    check(unseen, (2, 2, "Updating", Neutral));
    check(
        json!({"metadata": {"name": "a"}}),
        (0, 1, "Updating", Neutral),
    );
}

#[test]
fn a_replicaset_counts_its_ready_pods() {
    use Level::*;
    let check = check::<ReplicaSet>;
    let set = |desired: i32, ready: i32| {
        json!({"metadata": {"name": "a"}, "spec": {"replicas": desired, "selector": {}},
            "status": {"replicas": desired, "readyReplicas": ready}})
    };
    check(set(0, 0), (0, 0, "Scaled to 0", Neutral));
    check(set(2, 2), (2, 2, "Ready", Good));
    check(set(2, 1), (1, 2, "Degraded", Warning));
    check(set(2, 0), (0, 2, "Unavailable", Bad));
    check(
        json!({"metadata": {"name": "a"}}),
        (0, 1, "Unavailable", Bad),
    );
}

fn container(name: &str, ready: bool, state: Value) -> Value {
    json!({"name": name, "ready": ready, "restartCount": 0, "image": "", "imageID": "",
        "state": state})
}

fn running() -> Value {
    json!({"running": {}})
}

fn waiting(reason: &str) -> Value {
    json!({"waiting": {"reason": reason, "message": "SYNTHETIC-MESSAGE"}})
}

fn ended(code: i32, more: Value) -> Value {
    let mut ended = json!({"exitCode": code});
    ended
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    json!({"terminated": ended})
}

fn pod(phase: &str, statuses: &[Value]) -> Value {
    let containers: Vec<Value> = (0..statuses.len().max(1))
        .map(|ix| json!({"name": format!("c{ix}")}))
        .collect();
    json!({"metadata": {"name": "a"}, "spec": {"containers": containers},
        "status": {"phase": phase, "containerStatuses": statuses}})
}

#[test]
fn a_pod_reads_as_in_kubectl() {
    use Level::*;
    let check = check::<Pod>;
    let up = || container("c0", true, running());
    let not_up = |state| container("c0", false, state);

    check(pod("Running", &[up()]), (1, 1, "Running", Good));
    check(
        pod("Running", &[up(), not_up(running())]),
        (1, 2, "Running", Warning),
    );
    for (reason, text, level) in [
        ("CrashLoopBackOff", "CrashLoopBackOff", Bad),
        ("<b>oops</b>", "Error", Bad),
        ("ContainerCreating", "ContainerCreating", Neutral),
    ] {
        check(
            pod("Pending", &[not_up(waiting(reason))]),
            (0, 1, text, level),
        );
    }
    check(
        pod("Failed", &[not_up(ended(3, json!({})))]),
        (0, 1, "ExitCode:3", Bad),
    );
    check(
        pod("Failed", &[not_up(ended(137, json!({"signal": 9})))]),
        (0, 1, "Signal:9", Bad),
    );
    check(pod("Pending", &[]), (0, 1, "Pending", Neutral));
    let completed = || not_up(ended(0, json!({"reason": "Completed"})));
    check(
        pod("Succeeded", &[completed()]),
        (0, 1, "Completed", Neutral),
    );
    check(
        pod("Running", &[completed(), up()]),
        (1, 2, "NotReady", Warning),
    );

    // A helper that is done must not hide that the app crashes.
    let crash = container("c1", false, waiting("CrashLoopBackOff"));
    check(
        pod("Running", &[completed(), crash]),
        (0, 2, "CrashLoopBackOff", Bad),
    );

    let mut leaving = pod("Running", &[up()]);
    leaving["metadata"]["deletionTimestamp"] = json!("2026-01-01T00:00:00Z");
    check(leaving.clone(), (1, 1, "Terminating", Neutral));
    leaving["status"] = json!({"phase": "Running", "reason": "NodeLost"});
    check(leaving, (0, 1, "Unknown", Warning));

    let mut gated = pod("Pending", &[]);
    gated["status"]["conditions"] =
        json!([{"type": "PodScheduled", "status": "False", "reason": "SchedulingGated"}]);
    check(gated, (0, 1, "SchedulingGated", Neutral));
    check(
        json!({"metadata": {"name": "a"}}),
        (0, 0, "Unknown", Warning),
    );
}

#[test]
fn a_pod_that_is_starting_names_its_init_container() {
    use Level::*;
    let check = check::<Pod>;
    let init = |containers: Value, statuses: Value| {
        let mut pod = pod(
            "Pending",
            &[container("c0", false, waiting("PodInitializing"))],
        );
        pod["spec"]["initContainers"] = containers;
        pod["status"]["initContainerStatuses"] = statuses;
        pod
    };
    let two = || json!([{"name": "i0"}, {"name": "i1"}]);
    let done = container("i0", true, ended(0, json!({"reason": "Completed"})));
    check(
        init(two(), json!([done, container("i1", false, running())])),
        (0, 1, "Init:1/2", Neutral),
    );
    check(
        init(
            two(),
            json!([container("i0", false, waiting("ImagePullBackOff"))]),
        ),
        (0, 1, "Init:ImagePullBackOff", Bad),
    );

    // Once initialized, what the app's own container does counts, whatever its
    // sidecar is up to.
    let mut crashing = init(two(), json!([container("i0", false, running())]));
    crashing["status"]["conditions"] = json!([{"type": "Initialized", "status": "True"}]);
    crashing["status"]["containerStatuses"] =
        json!([container("c0", false, waiting("CrashLoopBackOff"))]);
    check(crashing, (0, 1, "CrashLoopBackOff", Bad));

    let mut sidecar = pod("Running", &[container("c0", true, running())]);
    sidecar["spec"]["initContainers"] = json!([{"name": "s", "restartPolicy": "Always"}]);
    let mut status = container("s", true, running());
    status["started"] = json!(true);
    sidecar["status"]["initContainerStatuses"] = json!([status]);
    check(sidecar, (2, 2, "Running", Good));
}

#[test]
fn a_pod_tells_its_restarts_node_and_address() {
    let ended = |code| json!({"terminated": {"exitCode": code}});
    let status = |name: &str, restarts, state: Value| {
        json!({"name": name, "restartCount": restarts, "state": state,
            "ready": false, "image": "", "imageID": ""})
    };
    let pod: Pod = serde_json::from_value(json!({
        "metadata": {"name": "a"},
        "spec": {"nodeName": "n1", "containers": [{"name": "app"}], "initContainers": [
            {"name": "done"}, {"name": "side", "restartPolicy": "Always"}, {"name": "stuck"}]},
        "status": {"podIP": "10.1.2.3",
            "containerStatuses": [status("app", 4, json!({}))],
            "initContainerStatuses": [status("done", 100, ended(0)),
                status("side", 20, json!({"running": {}})), status("stuck", 3, ended(1))]},
    }))
    .unwrap();
    // What it took an init container to finish is past.
    assert_eq!(pod.extra().cells, ["27", "n1", "10.1.2.3"]);
    let bare: Pod = serde_json::from_value(json!({"metadata": {"name": "a"}})).unwrap();
    assert_eq!(bare.extra().cells, ["0", "", ""]);
}

#[test]
fn a_deployment_tells_how_far_a_rollout_is() {
    let mut object = deployment(3, [2, 1, 3], None);
    object["status"]["availableReplicas"] = json!(2);
    let object: Deployment = serde_json::from_value(object).unwrap();
    assert_eq!(object.extra().cells, ["1", "2"]);
}
