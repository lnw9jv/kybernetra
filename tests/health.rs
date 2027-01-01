use kybernetra::catalog::Resource;
use kybernetra::health::{Health, Level, PodLife, PodReport, age, has_health, summarize};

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

fn pod(ready: Option<bool>, life: PodLife, status: &str, level: Level) -> PodReport {
    PodReport {
        ready,
        life,
        status: status.into(),
        level,
    }
}

fn active(ready: Option<bool>, status: &str, level: Level) -> PodReport {
    pod(ready, PodLife::Active, status, level)
}

fn ready_pod() -> PodReport {
    active(Some(true), "Running", Level::Good)
}

fn crashing_pod() -> PodReport {
    active(Some(false), "CrashLoopBackOff", Level::Bad)
}

fn deployment(status: &str, level: Level) -> Health {
    Health {
        ready: 0,
        desired: 0,
        status: status.into(),
        level,
    }
}

#[test]
fn a_workload_with_nothing_desired_is_neutral_even_with_crashing_pods() {
    let scaled = deployment("Scaled to 0", Level::Neutral);
    let empty = summarize(0, Some(&scaled), &[]);
    assert_eq!(empty.level, Level::Neutral);
    assert_eq!(empty.desired, 0);
    assert_eq!(empty.active, 0);
    assert_eq!(empty.ready, 0);
    assert!(empty.reasons.is_empty());
    assert!(empty.left_out.is_empty());
    assert_eq!(empty.rollout, None);

    let crashing = summarize(0, Some(&scaled), &[crashing_pod()]);
    assert_eq!(crashing.level, Level::Neutral);
    assert_eq!(crashing.active, 1);
    assert_eq!(crashing.ready, 0);
    assert_eq!(crashing.reasons, [("CrashLoopBackOff".into(), 1)]);
    assert_eq!(crashing.rollout, None);
}

#[test]
fn all_pods_ready_is_good_unless_the_deployment_itself_is_not() {
    let available = deployment("Available", Level::Good);
    let pods = [ready_pod(), ready_pod(), ready_pod()];
    let good = summarize(3, Some(&available), &pods);
    assert_eq!(good.level, Level::Good);
    assert_eq!((good.active, good.ready, good.desired), (3, 3, 3));
    assert_eq!(good.rollout, None);

    let updating = deployment("Updating", Level::Neutral);
    let surge = summarize(
        3,
        Some(&updating),
        &[
            pods[0].clone(),
            pods[1].clone(),
            pods[2].clone(),
            ready_pod(),
        ],
    );
    assert_eq!(surge.level, Level::Neutral);
    assert_eq!((surge.active, surge.ready, surge.desired), (4, 4, 3));
    assert_eq!(surge.rollout.as_deref(), Some("Updating"));

    let degraded = deployment("Degraded", Level::Warning);
    let degraded = summarize(3, Some(&degraded), &pods);
    assert_eq!(degraded.level, Level::Warning);
    assert_eq!(degraded.rollout.as_deref(), Some("Degraded"));

    let missing_status = deployment("Updating", Level::Neutral);
    let missing_status = summarize(3, Some(&missing_status), &pods);
    assert_eq!(missing_status.level, Level::Neutral);
    assert_eq!(missing_status.rollout.as_deref(), Some("Updating"));

    let replica_set = summarize(3, None, &pods);
    assert_eq!(replica_set.level, Level::Good);
    assert_eq!(replica_set.rollout, None);
}

#[test]
fn an_extra_unready_pod_keeps_a_rollout_from_being_good() {
    let updating = deployment("Updating", Level::Neutral);
    let pods = [ready_pod(), ready_pod(), ready_pod(), crashing_pod()];
    let summary = summarize(3, Some(&updating), &pods);
    assert_eq!(summary.level, Level::Warning);
    assert_eq!((summary.active, summary.ready, summary.desired), (4, 3, 3));
    assert_eq!(summary.reasons, [("CrashLoopBackOff".into(), 1)]);
    assert_eq!(summary.rollout.as_deref(), Some("Updating"));
}

#[test]
fn updating_with_no_bad_reason_is_neutral_or_warning_by_readiness() {
    let updating = deployment("Updating", Level::Neutral);
    let none = summarize(3, Some(&updating), &[]);
    assert_eq!(none.level, Level::Neutral);
    assert_eq!(none.rollout.as_deref(), Some("Updating"));

    let pending = [active(None, "Pending", Level::Neutral)];
    let waiting = summarize(3, Some(&updating), &pending);
    assert_eq!(waiting.level, Level::Neutral);
    assert_eq!(waiting.reasons, [("Pending".into(), 1)]);

    let crashing = [crashing_pod(), crashing_pod(), crashing_pod()];
    let bad = summarize(3, Some(&updating), &crashing);
    assert_eq!(bad.level, Level::Bad);
    assert_eq!(bad.reasons, [("CrashLoopBackOff".into(), 3)]);

    let unavailable = deployment("Unavailable", Level::Bad);
    let none = summarize(3, Some(&unavailable), &[]);
    assert_eq!(none.level, Level::Bad);
    assert_eq!(none.rollout.as_deref(), Some("Unavailable"));

    let none = summarize(3, None, &[]);
    assert_eq!(none.level, Level::Bad);
    assert_eq!(none.rollout, None);
}

#[test]
fn a_running_pod_whose_ready_condition_is_false_is_not_ready() {
    let updating = deployment("Updating", Level::Neutral);
    let pods = [
        ready_pod(),
        ready_pod(),
        active(Some(false), "Running", Level::Good),
    ];
    let mixed = summarize(3, Some(&updating), &pods);
    assert_eq!(mixed.level, Level::Warning);
    assert_eq!((mixed.active, mixed.ready), (3, 2));
    assert_eq!(mixed.reasons, [("Not ready".into(), 1)]);

    let all = [
        active(Some(false), "Running", Level::Good),
        active(Some(false), "Running", Level::Good),
        active(Some(false), "Running", Level::Good),
    ];
    let waiting = summarize(3, Some(&updating), &all);
    assert_eq!(waiting.level, Level::Warning);
    assert_eq!(waiting.reasons, [("Not ready".into(), 3)]);
}

#[test]
fn unknown_readiness_is_warning_never_good() {
    let updating = deployment("Updating", Level::Neutral);
    let unknown = [
        active(None, "Running", Level::Good),
        active(None, "Running", Level::Good),
        active(None, "Running", Level::Good),
    ];
    for deployment in [None, Some(&updating)] {
        let summary = summarize(3, deployment, &unknown);
        assert_eq!(summary.level, Level::Warning);
        assert_eq!(summary.ready, 0);
        assert_eq!(summary.reasons, [("Readiness unknown".into(), 3)]);
    }
}

#[test]
fn a_pending_replica_set_is_bad() {
    let pods = [
        active(None, "Pending", Level::Neutral),
        active(None, "Pending", Level::Neutral),
        active(None, "Pending", Level::Neutral),
    ];
    let summary = summarize(3, None, &pods);
    assert_eq!(summary.level, Level::Bad);
    assert_eq!(summary.reasons, [("Pending".into(), 3)]);
}

#[test]
fn terminating_and_finished_pods_are_named_apart() {
    let available = deployment("Available", Level::Good);
    let pods = [
        ready_pod(),
        ready_pod(),
        ready_pod(),
        pod(
            Some(false),
            PodLife::Terminating,
            "Terminating",
            Level::Neutral,
        ),
        pod(Some(false), PodLife::Finished, "Evicted", Level::Bad),
        pod(Some(false), PodLife::Finished, "Evicted", Level::Bad),
    ];
    let summary = summarize(3, Some(&available), &pods);
    assert_eq!(summary.level, Level::Good);
    assert_eq!((summary.active, summary.ready), (3, 3));
    assert!(summary.reasons.is_empty());
    assert_eq!(
        summary.left_out,
        [("Terminating".into(), 1), ("Evicted".into(), 2)]
    );
}

#[test]
fn equal_reasons_are_grouped_most_frequent_first_then_by_name() {
    let pods = [
        active(Some(false), "ImagePullBackOff", Level::Bad),
        active(Some(false), "CrashLoopBackOff", Level::Bad),
        active(Some(false), "ImagePullBackOff", Level::Bad),
        active(Some(false), "CrashLoopBackOff", Level::Bad),
        active(None, "Pending", Level::Neutral),
    ];
    let summary = summarize(5, None, &pods);
    assert_eq!(
        summary.reasons,
        [
            ("CrashLoopBackOff".into(), 2),
            ("ImagePullBackOff".into(), 2),
            ("Pending".into(), 1),
        ]
    );
}
