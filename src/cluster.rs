//! Which cluster a connection reaches, whatever the context, user or URL.
//! See `docs/decisions/cluster-identity.md`.

/// Which cluster: the UID of its `kube-system` Namespace.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClusterId(String);

/// How it is reached and verified, as a digest. Tells a move, not a cluster.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EndpointId(String);

impl ClusterId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl EndpointId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a connection says about the cluster it reaches, or why that is unclear.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Identity {
    Known {
        cluster: ClusterId,
        endpoint: EndpointId,
    },
    Unclear(&'static str),
}
