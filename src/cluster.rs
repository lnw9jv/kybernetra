//! Which cluster a connection reaches, whatever the context, user or URL.
//! See `docs/decisions/cluster-identity.md`.

use std::path::PathBuf;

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

/// A context, by the kubeconfig file that defines it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Origin {
    /// Absolute. Links in it are not resolved.
    pub file: PathBuf,
    pub context: String,
}

/// Changes with every change of a cluster's setting and never comes back.
/// An approval holds only for the revision it was given under.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Revision(String);

impl Revision {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What one connection may do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// The identity is being read. Not writable; everything else keeps working.
    Checking,
    Writable(Revision),
    /// The setting of the cluster, or, without a revision, the default of one
    /// that has no setting yet.
    ReadOnly(Option<Revision>),
    /// Read-only whatever the setting. The user cannot switch it off.
    Restricted(Restriction),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Restriction {
    Unclear(&'static str),
    Settings(&'static str),
    /// The context reached this other cluster before.
    Moved(ClusterId),
    NewEndpoint,
    /// Turned on in this process, and the file does not say so.
    Unsaved,
    /// This build never writes.
    Build,
}

/// Whether this build never writes, whatever the settings say.
pub const fn read_only_build() -> bool {
    cfg!(feature = "read-only")
}
