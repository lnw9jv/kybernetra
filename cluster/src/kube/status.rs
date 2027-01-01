//! How ready a workload is, in the words of its table row.

use std::net::IpAddr;
use std::sync::{Arc, LazyLock};

use ::kube::api::DynamicObject;
use k8s_openapi::api::apps::v1::{Deployment, DeploymentStatus, ReplicaSet};
use k8s_openapi::api::core::v1::{ContainerState, ContainerStateTerminated, Pod, PodStatus};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kybernetra::columns::{Column, Extra};
use kybernetra::health::{Health, Level, PodLife, PodReport};

use super::plain_reason;

/// What a watched object adds to its row.
pub trait RowSource {
    fn metadata(&self) -> &ObjectMeta;

    fn health(&self) -> Option<Health> {
        None
    }

    fn extra(&self) -> Extra {
        Extra::default()
    }
}

impl RowSource for DynamicObject {
    fn metadata(&self) -> &ObjectMeta {
        &self.metadata
    }
}

/// The columns of a kind; `true` for numbers.
pub(super) fn titles<const N: usize>(columns: [(&str, bool); N]) -> Arc<[Column]> {
    let columns = columns.map(|(title, number)| Column::new(title, number));
    Arc::from(columns)
}

/// An address the cluster reports, if it is one.
pub(super) fn address(text: &str) -> Option<String> {
    Some(text.parse::<IpAddr>().ok()?.to_string())
}

fn count(value: Option<i32>) -> u32 {
    value.unwrap_or(0).max(0).unsigned_abs()
}

/// `spec.replicas`, which the API defaults to 1.
pub(super) fn desired(replicas: Option<i32>) -> u32 {
    count(Some(replicas.unwrap_or(1)))
}

impl RowSource for Deployment {
    fn metadata(&self) -> &ObjectMeta {
        &self.metadata
    }

    fn health(&self) -> Option<Health> {
        let desired = desired(self.spec.replicas);
        let none = DeploymentStatus::default();
        let status = self.status.as_ref().unwrap_or(&none);
        let ready = count(status.ready_replicas);
        let progress = status
            .conditions
            .iter()
            .flatten()
            .find(|condition| condition.type_.as_deref() == Some("Progressing"));
        let reason = progress.and_then(|p| p.reason.as_deref());
        let updating = match progress {
            Some(p) => {
                p.status.as_deref() == Some("True") && reason != Some("NewReplicaSetAvailable")
            }
            None => {
                let updated = count(status.updated_replicas);
                updated < desired || count(status.replicas) > updated
            }
        } || self
            .metadata
            .generation
            .is_some_and(|newest| status.observed_generation.unwrap_or(0) < newest);
        let (text, level) = if desired == 0 {
            ("Scaled to 0", Level::Neutral)
        } else if progress.is_some_and(|p| p.status.as_deref() == Some("False")) {
            if ready == 0 {
                ("Unavailable", Level::Bad)
            } else {
                ("Degraded", Level::Warning)
            }
        } else if updating {
            ("Updating", Level::Neutral)
        } else {
            replicas(ready, desired, "Available")
        };
        Some(health(ready, desired, text, level))
    }

    fn extra(&self) -> Extra {
        static COLUMNS: LazyLock<Arc<[Column]>> =
            LazyLock::new(|| titles([("Up-to-date", true), ("Available", true)]));
        let status = self.status.as_ref();
        let updated = status.and_then(|status| status.updated_replicas);
        let available = status.and_then(|status| status.available_replicas);
        Extra {
            columns: COLUMNS.clone(),
            cells: [updated, available].map(|n| count(n).to_string()).into(),
        }
    }
}

impl RowSource for ReplicaSet {
    fn metadata(&self) -> &ObjectMeta {
        &self.metadata
    }

    fn health(&self) -> Option<Health> {
        let desired = desired(self.spec.replicas);
        let ready = count(
            self.status
                .as_ref()
                .and_then(|status| status.ready_replicas),
        );
        let (text, level) = if desired == 0 {
            ("Scaled to 0", Level::Neutral)
        } else {
            replicas(ready, desired, "Ready")
        };
        Some(health(ready, desired, text, level))
    }
}

fn replicas(ready: u32, desired: u32, all: &'static str) -> (&'static str, Level) {
    match ready {
        ready if ready >= desired => (all, Level::Good),
        0 => ("Unavailable", Level::Bad),
        _ => ("Degraded", Level::Warning),
    }
}

fn health(ready: u32, desired: u32, status: impl Into<String>, level: Level) -> Health {
    Health {
        ready,
        desired,
        status: status.into(),
        level,
    }
}

impl RowSource for Pod {
    fn metadata(&self) -> &ObjectMeta {
        &self.metadata
    }

    /// The rules of `printPod` in kubectl.
    fn health(&self) -> Option<Health> {
        let none = PodStatus::default();
        let status = self.status.as_ref().unwrap_or(&none);
        let init = self
            .spec
            .iter()
            .flat_map(|spec| spec.init_containers.iter().flatten());
        let sidecars: Vec<&str> = init
            .clone()
            .filter(|c| c.restart_policy.as_deref() == Some("Always"))
            .map(|c| c.name.as_str())
            .collect();
        let containers = self.spec.as_ref().map_or(0, |spec| spec.containers.len());
        let total = u32::try_from(containers + sidecars.len()).unwrap_or(u32::MAX);
        let condition = |kind: &str| {
            status
                .conditions
                .iter()
                .flatten()
                .find(|condition| condition.type_ == kind)
        };
        let holds = |kind| condition(kind).is_some_and(|c| c.status == "True");

        let phase = status.phase.as_deref().unwrap_or("Unknown");
        let mut text = plain(status.reason.as_deref().unwrap_or(phase));
        if condition("PodScheduled").and_then(|c| c.reason.as_deref()) == Some("SchedulingGated") {
            text = "SchedulingGated".into();
        }

        let mut ready = 0;
        let mut initializing = None;
        for (ix, c) in status.init_container_statuses.iter().flatten().enumerate() {
            let state = c.state.as_ref();
            let ended = state.and_then(|s| s.terminated.as_ref());
            if ended.is_some_and(|t| t.exit_code == 0) {
                continue;
            }
            if sidecars.contains(&c.name.as_str()) && c.started == Some(true) {
                ready += u32::from(c.ready);
                continue;
            }
            initializing = Some(match (ended, waiting(state)) {
                (Some(ended), _) => format!("Init:{}", why_ended(ended)),
                (None, Some(reason)) if reason != "PodInitializing" => {
                    format!("Init:{}", plain(reason))
                }
                _ => format!("Init:{ix}/{}", init.clone().count()),
            });
            break;
        }
        let started = initializing.is_none() || holds("Initialized");
        if let Some(initializing) = initializing {
            text = initializing;
        }
        if started {
            let (mut running, mut blamed) = (false, false);
            for c in status.container_statuses.iter().flatten().rev() {
                let state = c.state.as_ref();
                let ended = state.and_then(|s| s.terminated.as_ref());
                if let Some(why) = waiting(state).map(plain).or(ended.map(why_ended)) {
                    // Unlike kubectl: one that is done must not hide another
                    // that crashes.
                    if why != "Completed" || !blamed {
                        blamed = why != "Completed";
                        text = why;
                    }
                } else if c.ready && state.is_some_and(|s| s.running.is_some()) {
                    running = true;
                    ready += 1;
                }
            }
            if text == "Completed" && running {
                text = if holds("Ready") {
                    "Running"
                } else {
                    "NotReady"
                }
                .into();
            }
        }
        if self.metadata.deletion_timestamp.is_some() {
            if status.reason.as_deref() == Some("NodeLost") {
                text = "Unknown".into();
            } else if !matches!(phase, "Succeeded" | "Failed") {
                text = "Terminating".into();
            }
        }

        let level = match text.as_str() {
            "Running" if ready >= total => Level::Good,
            "Running" | "NotReady" | "Unknown" => Level::Warning,
            "Completed" | "Succeeded" | "Pending" | "ContainerCreating" | "PodInitializing"
            | "Terminating" | "SchedulingGated" => Level::Neutral,
            // `Init:1/2` only counts; a plain reason has no slash.
            text if text.contains('/') => Level::Neutral,
            _ => Level::Bad,
        };
        Some(health(ready, total, text, level))
    }

    fn extra(&self) -> Extra {
        static COLUMNS: LazyLock<Arc<[Column]>> =
            LazyLock::new(|| titles([("Restarts", true), ("Node", false), ("IP", false)]));
        let (spec, status) = (self.spec.as_ref(), self.status.as_ref());
        let sidecar = |name: &str| {
            spec.iter()
                .flat_map(|spec| spec.init_containers.iter().flatten())
                .any(|c| c.name == name && c.restart_policy.as_deref() == Some("Always"))
        };
        // Like kubectl: what an init container took to finish is past.
        let init = status
            .iter()
            .flat_map(|status| status.init_container_statuses.iter().flatten())
            .filter(|c| {
                let ended = c.state.as_ref().and_then(|state| state.terminated.as_ref());
                sidecar(&c.name) || ended.is_none_or(|ended| ended.exit_code != 0)
            });
        let restarts: u32 = status
            .iter()
            .flat_map(|status| status.container_statuses.iter().flatten())
            .chain(init)
            .map(|c| count(Some(c.restart_count)))
            .fold(0, u32::saturating_add);
        let ip = status.and_then(|status| address(status.pod_ip.as_deref()?));
        let node = spec.and_then(|spec| spec.node_name.clone());
        Extra {
            columns: COLUMNS.clone(),
            cells: vec![
                restarts.to_string(),
                node.unwrap_or_default(),
                ip.unwrap_or_default(),
            ],
        }
    }
}

/// What workload health needs of one Pod, with no message or annotation.
pub(super) fn pod_report(pod: &Pod) -> PodReport {
    let status = pod.status.as_ref();
    let ready = status
        .and_then(|status| {
            status
                .conditions
                .iter()
                .flatten()
                .find(|condition| condition.type_ == "Ready")
        })
        .and_then(|condition| match condition.status.as_str() {
            "True" => Some(true),
            "False" => Some(false),
            _ => None,
        });
    let phase = status
        .and_then(|status| status.phase.as_deref())
        .unwrap_or("");
    let life = if matches!(phase, "Succeeded" | "Failed") {
        PodLife::Finished
    } else if pod.metadata.deletion_timestamp.is_some() {
        PodLife::Terminating
    } else {
        PodLife::Active
    };
    let health = RowSource::health(pod).expect("a Pod has health");
    PodReport {
        ready,
        life,
        status: health.status,
        level: health.level,
    }
}

fn waiting(state: Option<&ContainerState>) -> Option<&str> {
    let reason = state?.waiting.as_ref()?.reason.as_deref()?;
    (!reason.is_empty()).then_some(reason)
}

fn why_ended(ended: &ContainerStateTerminated) -> String {
    match ended.reason.as_deref() {
        Some(reason) if !reason.is_empty() => plain(reason),
        _ => match ended.signal {
            Some(signal) if signal != 0 => format!("Signal:{signal}"),
            _ => format!("ExitCode:{}", ended.exit_code),
        },
    }
}

/// A reason comes from the server, so only a plain word of it is shown.
fn plain(reason: &str) -> String {
    plain_reason(reason).unwrap_or("Error").into()
}
