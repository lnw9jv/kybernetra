//! kube-rs behind the cluster traits: kubeconfig contexts, discovery, and
//! error mapping. Nothing here reads `~/.kube/config` or connects on its own.

mod backend;
#[cfg(feature = "baseline")]
pub mod baseline;
mod contexts;
mod discovery;
mod exec;
mod identity;
mod logs;
mod manifest;
mod nodes;
mod status;
mod table;
mod topology;
mod watch;

use std::collections::BTreeMap;
use std::path::PathBuf;

use ::kube::Error;
use ::kube::client::AuthError;
use ::kube::config::Kubeconfig;
use ::kube::core::Status;
use kybernetra::session::Failure;

use crate::ContextEntry;

pub use backend::{AbortOnDrop, Io, KubeBackend, KubeConnector};
pub use contexts::contexts;
pub use discovery::{REQUEST_TIMEOUT, discover, discover_within, resources_from_list};
pub(crate) use identity::hex;
pub use identity::{
    NO_TLS_TEXT, NO_UID_TEXT, OTHER_TEXT, REFUSED_TEXT, UNREAD_TEXT, UNVERIFIED_TEXT, endpoint,
    identity,
};
pub use logs::{containers, follow};
pub use manifest::{apply, dry_run, manifest};
pub use nodes::{COUNT_EVERY, with_pod_counts};
pub use status::RowSource;
pub use topology::{READ_DEADLINE, read_within};
pub use watch::{
    RESTART_DELAY, Rows, SHOW_EVERY, classify_watch, forward_latest, restarting, stamped,
    update_for,
};

pub const UNAUTHORIZED_TEXT: &str =
    "the cluster rejected the credentials, or the credential plugin failed";
pub const CONFIG_TEXT: &str = "the kubeconfig entry for this context could not be loaded";
pub const KUBECONFIG_TEXT: &str = "the kubeconfig could not be read";

/// The contexts of the kubeconfig that `$KUBECONFIG` names, and a connector
/// for them. `~/.kube/config` is never read: without `$KUBECONFIG` the result
/// is `Ok(None)`. Nothing here touches the network or runs a credential plugin.
pub fn from_env(io: &Io) -> Result<Option<(Vec<ContextEntry>, KubeConnector)>, Failure> {
    let paths = std::env::var_os("KUBECONFIG")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default();
    from_paths(paths, io)
}

/// [`from_env`] with the paths already split out of `$KUBECONFIG`, so it can
/// be tested without setting process-wide environment variables.
///
/// Like kubectl: empty entries are ignored, a file that does not exist is
/// skipped, and the others are merged. Unlike kubectl, a list in which no
/// file exists is a failure, so a typo is not mistaken for "no contexts". A
/// file that cannot be read or parsed fails the whole load. The reason is
/// reduced to a fixed text, because kube's message can quote the file.
pub fn from_paths(
    paths: Vec<PathBuf>,
    io: &Io,
) -> Result<Option<(Vec<ContextEntry>, KubeConnector)>, Failure> {
    let Some((kubeconfig, origins)) = load(&paths)? else {
        return Ok(None);
    };
    Ok(Some((
        contexts(&kubeconfig),
        KubeConnector::new(kubeconfig, io.handle()).reloading(paths, origins, io),
    )))
}

type Loaded = (Kubeconfig, BTreeMap<String, PathBuf>);

/// Reads and merges the files of [`from_paths`]; `None` when none is named.
/// Returns each context's defining file alongside the merged kubeconfig.
fn load(paths: &[PathBuf]) -> Result<Option<Loaded>, Failure> {
    let failed = || Failure::Config(KUBECONFIG_TEXT.into());
    let named: Vec<_> = paths.iter().filter(|p| !p.as_os_str().is_empty()).collect();
    if named.is_empty() {
        return Ok(None);
    }
    let mut merged: Option<Kubeconfig> = None;
    let mut origins = BTreeMap::new();
    for path in named {
        if !path.try_exists().map_err(|_| failed())? {
            continue;
        }
        let mut config = Kubeconfig::read_from(path).map_err(|_| failed())?;
        // Like kubectl, an empty value does not hide a later file's.
        config.current_context = config.current_context.filter(|name| !name.is_empty());
        let absolute = std::path::absolute(path).map_err(|_| failed())?;
        for named in &config.contexts {
            origins
                .entry(named.name.clone())
                .or_insert_with(|| absolute.clone());
        }
        merged = Some(match merged {
            Some(earlier) => earlier.merge(config).map_err(|_| failed())?,
            None => config,
        });
    }
    merged
        .map(|config| Some((config, origins)))
        .ok_or_else(failed)
}

/// Maps a kube error to text that is safe to show. `action` is words
/// Kybernetra built from its own request ("list pods in payments").
///
/// The text comes only from fixed strings, `action`, the HTTP code, a plain
/// `Status.reason`, and an `io::ErrorKind` name. `Status.message` and the
/// error's `Display` are never read: servers and credential plugins can put
/// tokens or URLs with credentials in them.
pub fn classify(err: &Error, action: &str) -> Failure {
    match err {
        e if is_auth_failure(e) => Failure::Unauthorized(UNAUTHORIZED_TEXT.into()),
        Error::Api(status) => classify_status(status, action),
        other => Failure::Disconnected(match io_kind(other) {
            Some(kind) => format!("network error ({kind:?})"),
            None => "network error".into(),
        }),
    }
}

/// Whether a credential plugin or token refresh failed. While the client is
/// built kube reports `Error::Auth`; on a later request its auth layer's error
/// arrives boxed inside `Error::Service`.
pub(crate) fn is_auth_failure(err: &Error) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = current {
        if e.is::<AuthError>() {
            return true;
        }
        current = e.source();
    }
    matches!(err, Error::Auth(_))
}

/// The code and reason part of [`classify`], shared with watch errors.
pub(crate) fn classify_status(status: &Status, action: &str) -> Failure {
    match status.code {
        401 => Failure::Unauthorized(UNAUTHORIZED_TEXT.into()),
        403 => Failure::Forbidden(format!("cannot {action}")),
        code => Failure::Disconnected(match plain_reason(&status.reason) {
            Some(reason) => format!("HTTP {code} {reason}"),
            None => format!("HTTP {code}"),
        }),
    }
}

/// A reason is shown only when it is 1 to 64 ASCII letters (`NotFound`).
pub(crate) fn plain_reason(reason: &str) -> Option<&str> {
    let plain = (1..=64).contains(&reason.len()) && reason.bytes().all(|b| b.is_ascii_alphabetic());
    plain.then_some(reason)
}

fn io_kind(err: &Error) -> Option<std::io::ErrorKind> {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = current {
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            return Some(io.kind());
        }
        current = e.source();
    }
    None
}
