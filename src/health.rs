//! How an object is doing, as a table row says it. No I/O and no clock:
//! callers derive the state and pass the time.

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
