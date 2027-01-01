//! How an object is doing, as a table row says it. No I/O and no clock:
//! callers derive the state and pass the time.

use std::collections::BTreeMap;

use crate::catalog::Resource;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Neutral,
    Good,
    Warning,
    Bad,
}

impl Level {
    pub fn needs_attention(self) -> bool {
        matches!(self, Level::Warning | Level::Bad)
    }
}

/// `status` is safe to show: a fixed word, numbers, or a plain reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Health {
    pub ready: u32,
    pub desired: u32,
    pub status: String,
    pub level: Level,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PodLife {
    Active,
    Terminating,
    Finished,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PodReport {
    /// The condition `Ready`; `None` when it is absent or `Unknown`.
    pub ready: Option<bool>,
    pub life: PodLife,
    /// As the Pod's row says it: safe to show.
    pub status: String,
    pub level: Level,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PodSummary {
    pub desired: u32,
    pub active: u32,
    pub ready: u32,
    pub reasons: Vec<(String, u32)>,
    pub left_out: Vec<(String, u32)>,
    /// The Deployment's own word, unless it is `Good` or nothing is desired.
    pub rollout: Option<String>,
    pub level: Level,
}

fn grouped(map: BTreeMap<String, u32>) -> Vec<(String, u32)> {
    let mut groups: Vec<_> = map.into_iter().collect();
    groups.sort_by(|(a, a_count), (b, b_count)| b_count.cmp(a_count).then_with(|| a.cmp(b)));
    groups
}

pub fn summarize(desired: u32, deployment: Option<&Health>, pods: &[PodReport]) -> PodSummary {
    let (mut active, mut ready) = (0, 0);
    let mut reasons = BTreeMap::new();
    let mut terminating = BTreeMap::new();
    let mut finished = BTreeMap::new();
    let mut neutral_reasons = true;
    let mut bad_reason = false;
    let mut all_unknown = true;

    for pod in pods {
        match pod.life {
            PodLife::Active => {
                active += 1;
                if pod.ready == Some(true) {
                    ready += 1;
                    continue;
                }
                let reason = if pod.status == "Running" {
                    if pod.ready.is_none() {
                        "Readiness unknown"
                    } else {
                        "Not ready"
                    }
                } else if pod.status.is_empty() {
                    "Unknown"
                } else {
                    &pod.status
                };
                neutral_reasons &= pod.level == Level::Neutral;
                bad_reason |= pod.level == Level::Bad;
                all_unknown &= reason == "Readiness unknown";
                *reasons.entry(reason.to_string()).or_default() += 1;
            }
            PodLife::Terminating | PodLife::Finished => {
                let word = if pod.status.is_empty() {
                    "Unknown"
                } else {
                    &pod.status
                };
                let group = if pod.life == PodLife::Terminating {
                    &mut terminating
                } else {
                    &mut finished
                };
                *group.entry(word.to_string()).or_default() += 1;
            }
        }
    }

    let updating = deployment.is_some_and(|health| health.status == "Updating");
    let level = if desired == 0 {
        Level::Neutral
    } else if ready == active && ready >= desired {
        deployment.map_or(Level::Good, |health| health.level)
    } else if updating && neutral_reasons {
        Level::Neutral
    } else if ready > 0 || (updating && !bad_reason) || (active > 0 && all_unknown) {
        Level::Warning
    } else {
        Level::Bad
    };
    let rollout = (desired > 0)
        .then(|| {
            deployment
                .filter(|health| health.level != Level::Good)
                .map(|health| health.status.clone())
        })
        .flatten();
    let mut left_out = grouped(terminating);
    left_out.extend(grouped(finished));

    PodSummary {
        desired,
        active,
        ready,
        reasons: grouped(reasons),
        left_out,
        rollout,
        level,
    }
}

pub fn is_node(resource: &Resource) -> bool {
    resource.group.is_empty() && resource.version == "v1" && resource.kind == "Node"
}

/// Whether the rows of this kind say how they are.
pub fn has_health(resource: &Resource) -> bool {
    matches!(
        (
            resource.group.as_str(),
            resource.version.as_str(),
            resource.kind.as_str()
        ),
        ("apps", "v1", "Deployment" | "ReplicaSet") | ("", "v1", "Pod" | "Node")
    )
}

/// The largest whole unit since `created`: `<1m`, `5m`, `3h`, `12d`. Both are
/// Unix seconds. The clocks may differ, so a time in the future is just new.
pub fn age(created: Option<i64>, now: i64) -> String {
    let Some(created) = created else {
        return "\u{2014}".into();
    };
    match now.saturating_sub(created) {
        ..60 => "<1m".into(),
        s @ 60..3_600 => format!("{}m", s / 60),
        s @ 3_600..86_400 => format!("{}h", s / 3_600),
        s => format!("{}d", s / 86_400),
    }
}
