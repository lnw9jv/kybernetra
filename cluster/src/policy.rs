//! One connection's policy: the settings file, the context's origin and the
//! cluster identity the connection read, plus the words for what it allows.
//! Blocking file I/O: never call on the UI thread.

use std::future::Future;

use kybernetra::cluster::{Access, ClusterId, Identity, Origin, Restriction, Revision};

use crate::UNKNOWN_TEXT;
use crate::kube::{NO_TLS_TEXT, REFUSED_TEXT, UNVERIFIED_TEXT};
use crate::settings::Store;

/// What the user can do about an `Access`, if anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Remedy {
    Retry,
    ConfirmCluster { from: ClusterId },
    ConfirmEndpoint,
    TurnReadOnlyOff { seen: Option<Revision> },
    TurnReadOnlyOn,
    SaveReadOnly,
    SetProduction(bool),
}

impl Remedy {
    pub fn label(&self) -> &'static str {
        match self {
            Remedy::Retry => "Retry",
            Remedy::ConfirmCluster { .. } => "Confirm the new cluster",
            Remedy::ConfirmEndpoint => "Confirm the new endpoint",
            Remedy::TurnReadOnlyOff { .. } => "Turn off read-only",
            Remedy::TurnReadOnlyOn => "Turn read-only on",
            Remedy::SaveReadOnly => "Save read-only",
            Remedy::SetProduction(true) => "Mark as production",
            Remedy::SetProduction(false) => "Remove production mark",
        }
    }
}

/// The words for `access`, and the one action it offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Words {
    pub text: String,
    pub remedy: Option<Remedy>,
}

/// The words for `access`, and the one action it offers.
pub fn describe(access: &Access) -> Words {
    let (text, remedy) = match access {
        Access::Checking => ("Checking which cluster this is.".into(), None),
        Access::Writable(_) => ("Writable.".into(), Some(Remedy::TurnReadOnlyOn)),
        Access::ReadOnly(seen) => (
            "Read-only for all contexts of this cluster.".into(),
            Some(Remedy::TurnReadOnlyOff { seen: seen.clone() }),
        ),
        Access::Restricted(Restriction::Unclear(text)) => match *text {
            REFUSED_TEXT => (
                "Read-only. Cannot verify which cluster this is. Ask your administrator for \
                 permission to get the kube-system namespace."
                    .into(),
                Some(Remedy::Retry),
            ),
            UNKNOWN_TEXT => (
                "Read-only. This connection cannot identify the cluster.".into(),
                None,
            ),
            UNVERIFIED_TEXT => (
                "Read-only. TLS verification is turned off. Turn it on in your kubeconfig and \
                 restart Kybernetra."
                    .into(),
                None,
            ),
            NO_TLS_TEXT => (
                "Read-only. The server is reached without TLS. Use an https server in your \
                 kubeconfig and restart Kybernetra."
                    .into(),
                None,
            ),
            _ => (
                "Read-only. Cannot verify which cluster this is.".into(),
                Some(Remedy::Retry),
            ),
        },
        Access::Restricted(Restriction::Settings(text)) => (
            format!("Read-only. {}", sentence(text)),
            Some(Remedy::Retry),
        ),
        Access::Restricted(Restriction::Moved(from)) => (
            "Read-only. This context now reaches another cluster than before.".into(),
            Some(Remedy::ConfirmCluster { from: from.clone() }),
        ),
        Access::Restricted(Restriction::NewEndpoint) => (
            "Read-only. This cluster is reached through a new address or certificate.".into(),
            Some(Remedy::ConfirmEndpoint),
        ),
        Access::Restricted(Restriction::Unsaved) => (
            "Read-only in this window. Until that is saved, other windows and the next start \
             do not know."
                .into(),
            Some(Remedy::SaveReadOnly),
        ),
        Access::Restricted(Restriction::Build) => {
            ("This build of Kybernetra is read-only.".into(), None)
        }
    };
    Words { text, remedy }
}

/// A settings text as a sentence: first letter capital, final `.` added.
pub fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(text.len() + 1);
    out.extend(first.to_uppercase());
    out.push_str(chars.as_str());
    if !out.ends_with('.') {
        out.push('.');
    }
    out
}

/// A few words for a view head, where the full sentence would crowd out a name.
pub fn short(access: &Access) -> &'static str {
    match access {
        Access::Checking => "Checking",
        Access::Writable(_) => "Writable",
        Access::ReadOnly(_) => "Read-only",
        Access::Restricted(Restriction::Build) => "Read-only build",
        Access::Restricted(_) => "Read-only",
    }
}

/// Why a privileged step was refused. For `Writable`, the setting changed
/// between the check that allowed the step and the step itself.
pub fn refusal(access: &Access) -> String {
    match access {
        Access::Writable(_) => {
            "This cluster's read-only setting changed in the meantime. Nothing was sent.".into()
        }
        other => describe(other).text,
    }
}

/// Why an open terminal ended.
pub fn ended(access: &Access) -> String {
    let why = match access {
        Access::ReadOnly(Some(_)) | Access::Restricted(Restriction::Unsaved) => {
            "Read-only was turned on.".to_owned()
        }
        Access::Writable(_) => "This cluster's read-only setting changed.".to_owned(),
        other => describe(other).text,
    };
    format!("{why} This terminal ended; what ran may still be running.")
}

/// One connection's policy: the settings file, the context's origin and the
/// cluster identity the connection read. Blocking file I/O: never call on
/// the UI thread.
#[derive(Clone)]
pub struct Policy {
    store: Store,
    origin: Option<Origin>,
    identity: Identity,
}

impl Policy {
    pub fn new(store: Store, origin: Option<Origin>, identity: Identity) -> Self {
        Self {
            store,
            origin,
            identity,
        }
    }

    /// Full access; may record a first visit. Blocking: call on the blocking pool.
    pub fn access(&self) -> Access {
        self.store.access(self.origin.as_ref(), &self.identity)
    }

    /// The revision a privileged step begins under, or the access refusing it.
    /// Uses `Store::check`: never writes, never waits for the lock, and refuses
    /// a context whose history `access` has not recorded yet.
    pub fn writable(&self) -> Result<Revision, Access> {
        match self.store.check(self.origin.as_ref(), &self.identity) {
            Access::Writable(revision) => Ok(revision),
            other => Err(other),
        }
    }

    /// `Ok` while the access is still `Writable` under `revision`. Uses
    /// `Store::check`: never writes, never waits for the lock, and refuses a
    /// context whose history `access` has not recorded yet.
    pub fn still(&self, revision: &Revision) -> Result<(), Access> {
        match self.writable() {
            Ok(current) if current == *revision => Ok(()),
            Ok(current) => Err(Access::Writable(current)),
            Err(access) => Err(access),
        }
    }

    /// Holds the cluster read-only in this process: memory only, no file I/O.
    /// `false` when this connection cannot say which cluster it is.
    pub fn hold_read_only(&self) -> bool {
        match &self.identity {
            Identity::Unclear(_) => false,
            Identity::Known { cluster, .. } => {
                self.store.hold_read_only(cluster);
                true
            }
        }
    }

    /// Writes the setting to the file. Blocking: call on the blocking pool.
    pub fn save_read_only(&self) -> Result<(), &'static str> {
        match &self.identity {
            Identity::Unclear(_) => Ok(()),
            Identity::Known { cluster, .. } => self.store.save_read_only(cluster),
        }
    }

    /// Waits until `revision` no longer allows writing, and returns what holds
    /// then. Looks whenever this process turns read-only on, and when `again` is over.
    pub(crate) async fn revoked<F: Future<Output = ()>>(
        &self,
        revision: &Revision,
        again: impl Fn() -> F,
    ) -> Access {
        let mut changes = self.store.changes();
        loop {
            if let Err(access) = self.still(revision) {
                return access;
            }
            tokio::select! {
                _ = changes.changed() => {}
                _ = again() => {}
            }
        }
    }

    pub fn turn_read_only_off(&self, seen: Option<Revision>) -> Result<Access, &'static str> {
        self.store
            .turn_read_only_off(self.origin.as_ref(), seen.as_ref(), &self.identity)
    }

    pub fn confirm_cluster(&self, from: ClusterId) -> Result<Access, &'static str> {
        let Some(origin) = self.origin.as_ref() else {
            return Ok(self.access());
        };
        self.store.confirm_cluster(origin, &from, &self.identity)
    }

    pub fn confirm_endpoint(&self) -> Result<Access, &'static str> {
        self.store
            .confirm_endpoint(self.origin.as_ref(), &self.identity)
    }

    /// Whether the cluster is marked as production. Blocking: call on the blocking pool.
    pub fn production(&self) -> bool {
        self.store.production(&self.identity)
    }

    /// Changes only the mark. Blocking: call on the blocking pool.
    pub fn set_production(&self, on: bool) -> Result<(), &'static str> {
        self.store.set_production(&self.identity, on)
    }
}
