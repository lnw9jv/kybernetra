//! Cluster settings: read-only per cluster, shared by every frontend.
//! See `docs/decisions/cluster-settings.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, OpenOptions, TryLockError};
use std::io::{self, Write as _};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use kybernetra::cluster::{Access, ClusterId, EndpointId, Identity, Origin, Restriction, Revision};
use ring::rand::{SecureRandom, SystemRandom};
use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

pub const UNREAD_SETTINGS_TEXT: &str = "the saved cluster settings could not be read";
pub const DAMAGED_TEXT: &str = "the saved cluster settings are damaged";
pub const NEWER_TEXT: &str = "the saved cluster settings are from a newer version of Kybernetra";
pub const UNRECORDED_TEXT: &str = "kybernetra has not recorded which cluster this context reached";
/// Nothing was changed.
pub const UNSAVED_TEXT: &str = "the cluster settings could not be saved";
/// Saved as writable, but read-only could not be turned on.
pub const UNLOCKABLE_TEXT: &str = "the saved cluster settings cannot be locked";
/// The change is in effect, in every process.
pub const UNSURE_TEXT: &str =
    "the cluster settings were changed, but the change may not outlast a power failure";

const FILE_NAME: &str = "clusters.json";
const LOCK_NAME: &str = "clusters.lock";
const LOCK_WAIT: Duration = Duration::from_secs(2);
const LOCK_RETRY: Duration = Duration::from_millis(10);
const VERSION: u32 = 2;

/// The folder for what Kybernetra keeps on this computer.
pub fn state_dir() -> io::Result<PathBuf> {
    let home = std::env::home_dir().ok_or_else(|| io::Error::other("missing home"))?;
    #[cfg(target_os = "macos")]
    let base = home.join("Library/Application Support");
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/state"));
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join("AppData/Local"));
    Ok(base.join("kybernetra"))
}

/// Reads and changes the cluster settings file. Blocking file I/O: never call
/// this on the UI thread. After any error of a change, ask [`Store::access`]
/// what holds now, show that with the error, and never repeat the change by
/// itself.
#[derive(Clone, Debug)]
pub struct Store {
    dir: Option<PathBuf>,
    /// Owns the temporary folder of [`Store::temp`] while any clone lives.
    #[allow(dead_code)]
    keep: Option<Arc<tempfile::TempDir>>,
    read_only_build: bool,
    /// Clusters this process holds read-only, saved or not.
    held: Arc<watch::Sender<BTreeSet<String>>>,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: Some(dir.into()),
            keep: None,
            read_only_build: kybernetra::cluster::read_only_build(),
            held: Arc::default(),
        }
    }

    /// A fresh temporary folder, removed when the last clone is dropped. For tests.
    pub fn temp() -> Self {
        let dir = tempfile::tempdir().expect("scratch settings dir");
        Self {
            dir: Some(dir.path().to_path_buf()),
            keep: Some(Arc::new(dir)),
            read_only_build: kybernetra::cluster::read_only_build(),
            held: Arc::default(),
        }
    }

    /// A store whose folder cannot be reached: every read is
    /// `Restricted(Settings(UNREAD_SETTINGS_TEXT))`, every change fails.
    pub fn unavailable() -> Self {
        Self {
            dir: None,
            keep: None,
            read_only_build: kybernetra::cluster::read_only_build(),
            held: Arc::default(),
        }
    }

    /// The settings file's path, for the hint the app shows. `None` when unavailable.
    pub fn path(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|dir| dir.join(FILE_NAME))
    }

    /// Reads the file anew on each call.
    pub fn access(&self, origin: Option<&Origin>, identity: &Identity) -> Access {
        if self.read_only_build {
            return Access::Restricted(Restriction::Build);
        }
        if let (Some(origin), Identity::Known { cluster, .. }) = (origin, identity)
            && self
                .read()
                .is_ok_and(|stored| stored_history(&stored, origin).is_none())
            && let Err(text) = self.first_visit(origin, cluster)
        {
            return Access::Restricted(Restriction::Settings(text));
        }
        self.check(origin, identity)
    }

    /// What `access` answers, without recording a context seen for the first
    /// time and without waiting for `clusters.lock`. A context with no history
    /// yet is refused (`UNRECORDED_TEXT`): only `access` records it. For checks
    /// made while a privileged step is in flight.
    pub fn check(&self, origin: Option<&Origin>, identity: &Identity) -> Access {
        self.check_with(origin, identity, |_| {})
    }

    fn check_with(
        &self,
        origin: Option<&Origin>,
        identity: &Identity,
        after_read: impl FnOnce(&Self),
    ) -> Access {
        if self.read_only_build {
            return Access::Restricted(Restriction::Build);
        }
        let (cluster, endpoint) = match identity {
            Identity::Known { cluster, endpoint } => (cluster, endpoint),
            Identity::Unclear(text) => return Access::Restricted(Restriction::Unclear(text)),
        };
        let held = self.is_held(cluster);
        let stored = match self.read() {
            Ok(stored) => stored,
            Err(text) => return Access::Restricted(Restriction::Settings(text)),
        };
        if origin.is_some_and(|origin| stored_history(&stored, origin).is_none()) {
            return Access::Restricted(Restriction::Settings(UNRECORDED_TEXT));
        }
        let access = while_held(
            held || self.is_held(cluster),
            decide(&stored, origin, cluster, endpoint),
        );
        if matches!(access, Access::Writable(_)) {
            if !self.can_share_lock() {
                return Access::Restricted(Restriction::Settings(UNLOCKABLE_TEXT));
            }
            after_read(self);
            return while_held(self.is_held(cluster), access);
        }
        access
    }

    /// A receiver that wakes whenever this process holds or releases a cluster.
    pub(crate) fn changes(&self) -> watch::Receiver<BTreeSet<String>> {
        self.held.subscribe()
    }

    fn is_held(&self, cluster: &ClusterId) -> bool {
        self.held.borrow().contains(cluster.as_str())
    }

    fn release(&self, cluster: &ClusterId) {
        self.held.send_modify(|held| {
            held.remove(cluster.as_str());
        });
    }

    /// Holds `cluster` read-only in this process at once: memory only, no file
    /// I/O, safe on the UI thread.
    pub fn hold_read_only(&self, cluster: &ClusterId) {
        if self.read_only_build {
            return;
        }
        self.held.send_modify(|held| {
            held.insert(cluster.as_str().to_owned());
        });
    }

    /// Writes the setting to the file. Blocking: never on the UI thread. On
    /// `Ok(())` or `Err(UNSURE_TEXT)` the hold is released; any other error
    /// leaves it.
    pub fn save_read_only(&self, cluster: &ClusterId) -> Result<(), &'static str> {
        if self.read_only_build {
            return Ok(());
        }
        let result = self.update(|stored| {
            let Some(entry) = stored.clusters.0.get_mut(cluster.as_str()) else {
                return Ok((false, ()));
            };
            if entry.read_only {
                return Ok((false, ()));
            }
            let revision = new_revision()?;
            entry.read_only = true;
            entry.revision = revision;
            Ok((true, ()))
        });
        if result.is_ok() || result == Err(UNSURE_TEXT) {
            self.release(cluster);
        }
        result
    }

    /// For every context of the cluster. Nothing to do for an unknown one.
    pub fn turn_read_only_on(&self, cluster: &ClusterId) -> Result<(), &'static str> {
        self.hold_read_only(cluster);
        self.save_read_only(cluster)
    }

    /// Only while `access` is still `ReadOnly(seen)`, with the revision the user
    /// was shown. Otherwise nothing changes and the user must ask anew. Returns
    /// the access afterwards.
    pub fn turn_read_only_off(
        &self,
        origin: Option<&Origin>,
        seen: Option<&Revision>,
        identity: &Identity,
    ) -> Result<Access, &'static str> {
        if self.read_only_build {
            return Ok(Access::Restricted(Restriction::Build));
        }
        let (cluster, endpoint) = match identity {
            Identity::Known { cluster, endpoint } => (cluster, endpoint),
            Identity::Unclear(text) => {
                return Ok(Access::Restricted(Restriction::Unclear(text)));
            }
        };
        let expected = Access::ReadOnly(seen.cloned());
        let held = self.is_held(cluster);
        if held && let Ok(stored) = self.read() {
            let access = while_held(held, decide(&stored, origin, cluster, endpoint));
            if matches!(access, Access::Restricted(Restriction::Unsaved)) {
                return Ok(access);
            }
        }
        let result = self.update(|stored| {
            let current = decide(stored, origin, cluster, endpoint);
            if current != expected {
                return Ok((false, while_held(held, current)));
            }
            let revision = new_revision()?;
            if let Some(origin) = origin
                && stored_history(stored, origin).is_none()
            {
                record_history(stored, origin, cluster);
            }
            if let Some(entry) = stored.clusters.0.get_mut(cluster.as_str()) {
                entry.read_only = false;
                entry.revision = revision.clone();
            } else {
                stored.clusters.0.insert(
                    cluster.as_str().to_owned(),
                    ClusterEntry {
                        read_only: false,
                        revision: revision.clone(),
                        endpoints: [endpoint.as_str().to_owned()].into(),
                        production: false,
                    },
                );
            }
            Ok((true, Access::Writable(Revision::new(revision))))
        });
        if matches!(result, Ok(Access::Writable(_))) || result == Err(UNSURE_TEXT) {
            self.release(cluster);
        }
        result
    }

    /// Whether the cluster is marked as production. `false` when the identity
    /// is unclear, the file cannot be read, or the cluster has no entry.
    pub fn production(&self, identity: &Identity) -> bool {
        let Identity::Known { cluster, .. } = identity else {
            return false;
        };
        self.read()
            .ok()
            .and_then(|stored| {
                stored
                    .clusters
                    .0
                    .get(cluster.as_str())
                    .map(|entry| entry.production)
            })
            .unwrap_or(false)
    }

    /// Changes only the mark. For a cluster with no entry, marking creates it
    /// read-only with a new revision and the endpoint. Blocking: never on the
    /// UI thread.
    pub fn set_production(&self, identity: &Identity, on: bool) -> Result<(), &'static str> {
        if self.read_only_build {
            return Ok(());
        }
        let (cluster, endpoint) = match identity {
            Identity::Known { cluster, endpoint } => (cluster, endpoint),
            Identity::Unclear(text) => return Err(text),
        };
        self.update(|stored| {
            if let Some(entry) = stored.clusters.0.get_mut(cluster.as_str()) {
                let changed = entry.production != on;
                entry.production = on;
                return Ok((changed, ()));
            }
            if !on {
                return Ok((false, ()));
            }
            stored.clusters.0.insert(
                cluster.as_str().to_owned(),
                ClusterEntry {
                    read_only: true,
                    revision: new_revision()?,
                    endpoints: [endpoint.as_str().to_owned()].into(),
                    production: true,
                },
            );
            Ok((true, ()))
        })
    }

    /// The user accepts that `origin`, which reached `from` before, now reaches this
    /// cluster. Grants nothing else. `from` is what the question named: if the history
    /// says something else by now, nothing changes and the question must be asked anew.
    pub fn confirm_cluster(
        &self,
        origin: &Origin,
        from: &ClusterId,
        identity: &Identity,
    ) -> Result<Access, &'static str> {
        if self.read_only_build {
            return Ok(Access::Restricted(Restriction::Build));
        }
        let (cluster, endpoint) = match identity {
            Identity::Known { cluster, endpoint } => (cluster, endpoint),
            Identity::Unclear(text) => {
                return Ok(Access::Restricted(Restriction::Unclear(text)));
            }
        };
        let held = self.is_held(cluster);
        self.update(|stored| {
            if let Some(seen) = stored_history(stored, origin)
                && seen != from.as_str()
            {
                let access = while_held(held, decide(stored, Some(origin), cluster, endpoint));
                return Ok((false, access));
            }
            let changed = stored_history(stored, origin) != Some(cluster.as_str());
            if changed {
                record_history(stored, origin, cluster);
            }
            let access = while_held(held, decide(stored, Some(origin), cluster, endpoint));
            Ok((changed, access))
        })
    }

    /// The user accepts this endpoint for the cluster, whichever context uses it.
    pub fn confirm_endpoint(
        &self,
        origin: Option<&Origin>,
        identity: &Identity,
    ) -> Result<Access, &'static str> {
        if self.read_only_build {
            return Ok(Access::Restricted(Restriction::Build));
        }
        let (cluster, endpoint) = match identity {
            Identity::Known { cluster, endpoint } => (cluster, endpoint),
            Identity::Unclear(text) => {
                return Ok(Access::Restricted(Restriction::Unclear(text)));
            }
        };
        let held = self.is_held(cluster);
        self.update(|stored| {
            let mut changed = false;
            if let Some(entry) = stored.clusters.0.get_mut(cluster.as_str()) {
                changed = entry.endpoints.insert(endpoint.as_str().to_owned());
            }
            let access = while_held(held, decide(stored, origin, cluster, endpoint));
            Ok((changed, access))
        })
    }

    fn first_visit(&self, origin: &Origin, cluster: &ClusterId) -> Result<(), &'static str> {
        self.update(|stored| {
            let missing = stored_history(stored, origin).is_none();
            if missing {
                record_history(stored, origin, cluster);
            }
            Ok((missing, ()))
        })
    }

    fn read(&self) -> Result<Stored, &'static str> {
        let dir = self.dir.as_ref().ok_or(UNREAD_SETTINGS_TEXT)?;
        match fs::read(dir.join(FILE_NAME)) {
            Ok(bytes) => parse(&bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Stored::empty()),
            Err(_) => Err(UNREAD_SETTINGS_TEXT),
        }
    }

    fn open_lock(&self) -> io::Result<fs::File> {
        let dir = self
            .dir
            .as_ref()
            .ok_or_else(|| io::Error::other("no settings folder"))?;
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(LOCK_NAME))
    }

    fn can_share_lock(&self) -> bool {
        let Ok(file) = self.open_lock() else {
            return false;
        };
        match file.try_lock_shared() {
            Ok(()) | Err(TryLockError::WouldBlock) => true,
            Err(TryLockError::Error(_)) => false,
        }
    }

    fn update<T>(
        &self,
        change: impl FnOnce(&mut Stored) -> Result<(bool, T), &'static str>,
    ) -> Result<T, &'static str> {
        let dir = self.dir.as_ref().ok_or(UNSAVED_TEXT)?;
        fs::create_dir_all(dir).map_err(|_| UNSAVED_TEXT)?;
        let lock = self.open_lock().map_err(|_| UNSAVED_TEXT)?;
        let start = Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if start.elapsed() < LOCK_WAIT => {
                    thread::sleep(LOCK_RETRY);
                }
                Err(_) => return Err(UNSAVED_TEXT),
            }
        }

        let mut stored = self.read()?;
        let (changed, result) = change(&mut stored)?;
        if changed {
            let bytes = serde_json::to_vec(&stored).map_err(|_| UNSAVED_TEXT)?;
            parse(&bytes).map_err(|_| UNSAVED_TEXT)?;
            write_atomic(dir, &bytes)?;
        }
        Ok(result)
    }
}

fn write_atomic(dir: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|_| UNSAVED_TEXT)?;
    temp.write_all(bytes).map_err(|_| UNSAVED_TEXT)?;
    temp.as_file().sync_all().map_err(|_| UNSAVED_TEXT)?;
    temp.persist(dir.join(FILE_NAME))
        .map_err(|_| UNSAVED_TEXT)?;
    #[cfg(unix)]
    {
        let folder = fs::File::open(dir).map_err(|_| UNSURE_TEXT)?;
        folder.sync_all().map_err(|_| UNSURE_TEXT)?;
    }
    Ok(())
}

fn new_revision() -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| UNSAVED_TEXT)?;
    Ok(crate::kube::hex(&bytes))
}

fn stored_access(stored: &Stored, cluster: &ClusterId, endpoint: &EndpointId) -> Access {
    let Some(entry) = stored.clusters.0.get(cluster.as_str()) else {
        return Access::ReadOnly(None);
    };
    if !entry.endpoints.contains(endpoint.as_str()) {
        return Access::Restricted(Restriction::NewEndpoint);
    }
    let revision = Revision::new(entry.revision.clone());
    if entry.read_only {
        Access::ReadOnly(Some(revision))
    } else {
        Access::Writable(revision)
    }
}

/// A context that reached another cluster is asked about that first, whichever
/// operation asked.
fn decide(
    stored: &Stored,
    origin: Option<&Origin>,
    cluster: &ClusterId,
    endpoint: &EndpointId,
) -> Access {
    if let Some(origin) = origin
        && let Some(seen) = stored_history(stored, origin)
        && seen != cluster.as_str()
    {
        return Access::Restricted(Restriction::Moved(ClusterId::new(seen.to_owned())));
    }
    stored_access(stored, cluster, endpoint)
}

/// Held read-only in this process while the file still says `Writable`.
fn while_held(held: bool, access: Access) -> Access {
    if held && matches!(access, Access::Writable(_)) {
        Access::Restricted(Restriction::Unsaved)
    } else {
        access
    }
}

fn stored_history<'a>(stored: &'a Stored, origin: &Origin) -> Option<&'a str> {
    stored
        .contexts
        .0
        .get(&origin.file)?
        .0
        .get(&origin.context)
        .map(String::as_str)
}

fn record_history(stored: &mut Stored, origin: &Origin, cluster: &ClusterId) {
    stored
        .contexts
        .0
        .entry(origin.file.clone())
        .or_insert_with(|| Unique(BTreeMap::new()))
        .0
        .insert(origin.context.clone(), cluster.as_str().to_owned());
}

fn parse(bytes: &[u8]) -> Result<Stored, &'static str> {
    let version: Version = serde_json::from_slice(bytes).map_err(|_| DAMAGED_TEXT)?;
    if version.version > u64::from(VERSION) {
        return Err(NEWER_TEXT);
    }
    if version.version < 1 {
        return Err(DAMAGED_TEXT);
    }
    let mut stored: Stored = serde_json::from_slice(bytes).map_err(|_| DAMAGED_TEXT)?;
    stored.version = VERSION;
    stored.validate()?;
    Ok(stored)
}

#[derive(Deserialize)]
struct Version {
    version: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u32,
    clusters: Unique<String, ClusterEntry>,
    contexts: Unique<PathBuf, Unique<String, String>>,
}

impl Stored {
    fn empty() -> Self {
        Self {
            version: VERSION,
            clusters: Unique(BTreeMap::new()),
            contexts: Unique(BTreeMap::new()),
        }
    }

    fn validate(&self) -> Result<(), &'static str> {
        for entry in self.clusters.0.values() {
            if !valid_revision(&entry.revision) {
                return Err(DAMAGED_TEXT);
            }
        }
        for path in self.contexts.0.keys() {
            if !path.is_absolute() {
                return Err(DAMAGED_TEXT);
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClusterEntry {
    read_only: bool,
    revision: String,
    endpoints: BTreeSet<String>,
    #[serde(default)]
    production: bool,
}

fn valid_revision(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Serialize)]
struct Unique<K, V>(BTreeMap<K, V>);

impl<'de, K, V> Deserialize<'de> for Unique<K, V>
where
    K: Deserialize<'de> + Ord,
    V: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct UniqueVisitor<K, V>(PhantomData<(K, V)>);

        impl<'de, K, V> Visitor<'de> for UniqueVisitor<K, V>
        where
            K: Deserialize<'de> + Ord,
            V: Deserialize<'de>,
        {
            type Value = Unique<K, V>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map without duplicate keys")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut values = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<K, V>()? {
                    if values.contains_key(&key) {
                        return Err(de::Error::custom("duplicate key"));
                    }
                    values.insert(key, value);
                }
                Ok(Unique(values))
            }
        }

        deserializer.deserialize_map(UniqueVisitor(PhantomData))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn known(cluster: &str, endpoint: &str) -> Identity {
        Identity::Known {
            cluster: ClusterId::new(cluster),
            endpoint: EndpointId::new(endpoint),
        }
    }

    fn origin(name: &str) -> Origin {
        Origin {
            file: std::env::temp_dir().join(format!("kybernetra-settings-unit-{name}.yaml")),
            context: name.into(),
        }
    }

    fn dir_of(store: &Store) -> PathBuf {
        store.path().unwrap().parent().unwrap().to_path_buf()
    }

    #[test]
    fn a_read_only_build_opens_nothing_writable() {
        let store = Store::temp();
        let a = known("uid-a", "sha256:one");
        assert!(matches!(
            store.turn_read_only_off(None, None, &a),
            Ok(Access::Writable(_))
        ));
        assert_eq!(store.set_production(&a, true), Ok(()));
        let path = store.path().unwrap();
        let bytes = fs::read(&path).unwrap();

        let build = Store {
            read_only_build: true,
            ..store.clone()
        };
        assert_eq!(
            build.access(None, &a),
            Access::Restricted(Restriction::Build)
        );
        assert_eq!(
            build.check(None, &a),
            Access::Restricted(Restriction::Build)
        );
        assert_eq!(
            build.turn_read_only_off(None, None, &a),
            Ok(Access::Restricted(Restriction::Build))
        );
        assert_eq!(
            build.confirm_endpoint(None, &a),
            Ok(Access::Restricted(Restriction::Build))
        );
        assert_eq!(
            build.confirm_cluster(&origin("dev"), &ClusterId::new("uid-a"), &a),
            Ok(Access::Restricted(Restriction::Build))
        );
        assert_eq!(build.turn_read_only_on(&ClusterId::new("uid-a")), Ok(()));
        assert!(build.production(&a));
        assert_eq!(build.set_production(&a, false), Ok(()));
        assert!(build.production(&a));
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn a_hold_during_the_read_still_refuses_write() {
        let store = Store::temp();
        let a = known("uid-a", "sha256:one");
        assert!(matches!(
            store.turn_read_only_off(None, None, &a),
            Ok(Access::Writable(_))
        ));
        let access = store.check_with(None, &a, |store| {
            store.hold_read_only(&ClusterId::new("uid-a"));
        });
        assert_eq!(access, Access::Restricted(Restriction::Unsaved));
    }

    #[test]
    fn a_temporary_store_removes_its_folder() {
        let store = Store::temp();
        let path = store.path().unwrap();
        fs::write(&path, b"x").unwrap();
        let clone = store.clone();
        drop(store);
        assert!(path.exists());
        drop(clone);
        assert!(!path.exists());
    }

    #[test]
    fn a_store_without_a_folder_opens_nothing() {
        let store = Store::unavailable();
        let a = known("uid-a", "sha256:one");
        assert!(store.path().is_none());
        assert_eq!(
            store.access(None, &a),
            Access::Restricted(Restriction::Settings(UNREAD_SETTINGS_TEXT))
        );
        assert_eq!(
            store.check(None, &a),
            Access::Restricted(Restriction::Settings(UNREAD_SETTINGS_TEXT))
        );
        assert_eq!(store.turn_read_only_off(None, None, &a), Err(UNSAVED_TEXT));
        assert_eq!(
            store.turn_read_only_on(&ClusterId::new("uid-a")),
            Err(UNSAVED_TEXT)
        );
        assert_eq!(store.confirm_endpoint(None, &a), Err(UNSAVED_TEXT));
    }

    #[test]
    fn a_check_never_creates_history_or_waits_for_the_lock() {
        let store = Store::temp();
        let dir = dir_of(&store);
        let a = known("uid-a", "sha256:one");
        let b = known("uid-b", "sha256:two");
        let dev = origin("dev");
        assert_eq!(store.access(Some(&dev), &a), Access::ReadOnly(None));
        let revision = match store.turn_read_only_off(Some(&dev), None, &a) {
            Ok(Access::Writable(revision)) => revision,
            other => panic!("expected writable, got {other:?}"),
        };
        let held = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(LOCK_NAME))
            .unwrap();
        held.lock().expect("hold lock");

        assert_eq!(store.check(Some(&dev), &a), Access::Writable(revision));
        fs::remove_file(dir.join(FILE_NAME)).unwrap();
        let start = Instant::now();
        assert_eq!(
            store.check(Some(&dev), &a),
            Access::Restricted(Restriction::Settings(UNRECORDED_TEXT))
        );
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(!dir.join(FILE_NAME).exists());

        drop(held);
        assert_eq!(store.access(Some(&dev), &a), Access::ReadOnly(None));
        assert_eq!(
            store.check(Some(&dev), &b),
            Access::Restricted(Restriction::Moved(ClusterId::new("uid-a")))
        );
    }

    #[test]
    fn a_writable_cluster_without_history_is_not_writable_to_check() {
        let store = Store::temp();
        let a = known("uid-a", "sha256:one");
        let dev = origin("dev");
        assert!(matches!(
            store.turn_read_only_off(None, None, &a),
            Ok(Access::Writable(_))
        ));
        assert_eq!(
            store.check(Some(&dev), &a),
            Access::Restricted(Restriction::Settings(UNRECORDED_TEXT))
        );
        assert!(matches!(store.access(Some(&dev), &a), Access::Writable(_)));
        assert!(matches!(store.check(Some(&dev), &a), Access::Writable(_)));
    }

    #[test]
    fn a_check_is_as_strict_as_access() {
        let store = Store::temp();
        let dir = dir_of(&store);
        let a = known("uid-a", "sha256:one");
        let revision = match store.turn_read_only_off(None, None, &a) {
            Ok(Access::Writable(revision)) => revision,
            other => panic!("expected writable, got {other:?}"),
        };

        fs::remove_file(dir.join(LOCK_NAME)).unwrap();
        fs::create_dir(dir.join(LOCK_NAME)).unwrap();
        assert_eq!(
            store.check(None, &a),
            Access::Restricted(Restriction::Settings(UNLOCKABLE_TEXT))
        );
        assert_eq!(
            store.access(None, &a),
            Access::Restricted(Restriction::Settings(UNLOCKABLE_TEXT))
        );

        fs::remove_dir(dir.join(LOCK_NAME)).unwrap();
        let dev = origin("dev");
        assert_eq!(
            store.check(Some(&dev), &a),
            Access::Restricted(Restriction::Settings(UNRECORDED_TEXT))
        );
        let bytes = fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        assert!(!bytes.contains("kybernetra-settings-unit-dev"));
        assert_eq!(store.access(Some(&dev), &a), Access::Writable(revision));
        assert!(matches!(store.check(Some(&dev), &a), Access::Writable(_)));
    }
}
