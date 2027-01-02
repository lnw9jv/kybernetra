use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::ffi::OsString;
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt as _;
#[cfg(unix)]
use std::path::Path;

use kybernetra::cluster::{Access, ClusterId, EndpointId, Identity, Origin, Restriction, Revision};
use kybernetra_cluster::kube::{Io, UNREAD_TEXT, from_paths};
#[cfg(unix)]
use kybernetra_cluster::settings::UNSURE_TEXT;
use kybernetra_cluster::settings::{
    DAMAGED_TEXT, NEWER_TEXT, Store, UNLOCKABLE_TEXT, UNREAD_SETTINGS_TEXT, UNSAVED_TEXT,
};

const VERSION_1: &str = r#"{
  "version": 1,
  "clusters": {
    "uid-a": {
      "read_only": false,
      "revision": "00112233445566778899aabbccddeeff",
      "endpoints": ["sha256:one"]
    }
  },
  "contexts": { "/synthetic/dev.yaml": { "default": "uid-a" } }
}"#;

const VERSION_2: &str = r#"{
  "version": 2,
  "clusters": {
    "uid-a": {
      "read_only": false,
      "revision": "00112233445566778899aabbccddeeff",
      "endpoints": ["sha256:one"],
      "production": true
    }
  },
  "contexts": { "/synthetic/dev.yaml": { "default": "uid-a" } }
}"#;

fn known(cluster: &str, endpoint: &str) -> Identity {
    Identity::Known {
        cluster: ClusterId::new(cluster),
        endpoint: EndpointId::new(endpoint),
    }
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().expect("scratch dir");
    let store = Store::new(dir.path());
    (dir, store)
}

fn file(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("clusters.json")
}

fn lock_file(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("clusters.lock")
}

fn origin(name: &str) -> Origin {
    Origin {
        file: std::env::temp_dir().join(format!("kybernetra-settings-{name}.yaml")),
        context: name.into(),
    }
}

fn moved(cluster: &str) -> Access {
    Access::Restricted(Restriction::Moved(ClusterId::new(cluster)))
}

fn kubeconfig(cluster: &str) -> String {
    format!(
        "apiVersion: v1\nkind: Config\n\
         clusters:\n- name: {cluster}\n  cluster: {{server: \"https://127.0.0.1:1\"}}\n\
         users:\n- name: u\n  user: {{token: synthetic}}\n\
         contexts:\n- name: default\n  context: {{cluster: {cluster}, user: u}}\n"
    )
}

fn listed_origin(paths: Vec<PathBuf>) -> Origin {
    let io = Io::new().expect("runtime");
    let (_, connector) = from_paths(paths, &io)
        .expect("load kubeconfigs")
        .expect("at least one file");
    connector.origin("default").expect("default origin")
}

fn open_with_origin(store: &Store, origin: &Origin, identity: &Identity) -> Revision {
    let seen = match store.access(Some(origin), identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("expected read-only before opening, got {other:?}"),
    };
    match store.turn_read_only_off(Some(origin), seen.as_ref(), identity) {
        Ok(Access::Writable(revision)) => revision,
        other => panic!("expected writable, got {other:?}"),
    }
}

fn seen(store: &Store, identity: &Identity) -> Revision {
    match store.access(None, identity) {
        Access::ReadOnly(Some(revision)) => revision,
        other => panic!("expected read-only with revision, got {other:?}"),
    }
}

fn turn_off(store: &Store, identity: &Identity, seen: Option<&Revision>) -> Revision {
    match store.turn_read_only_off(None, seen, identity) {
        Ok(Access::Writable(revision)) => revision,
        other => panic!("expected writable, got {other:?}"),
    }
}

fn open(store: &Store, identity: &Identity) -> Revision {
    let seen = match store.access(None, identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("expected read-only before opening, got {other:?}"),
    };
    turn_off(store, identity, seen.as_ref())
}

#[test]
fn an_unknown_cluster_is_read_only() {
    let (_dir, store) = store();
    assert_eq!(
        store.access(None, &known("uid-a", "sha256:one")),
        Access::ReadOnly(None)
    );

    let dir = tempfile::tempdir().expect("scratch dir");
    let missing = Store::new(dir.path().join("does-not-exist"));
    assert_eq!(
        missing.access(None, &known("uid-a", "sha256:one")),
        Access::ReadOnly(None)
    );
}

#[test]
fn a_setting_outlives_the_store() {
    let (dir, first) = store();
    let second = Store::new(dir.path());
    let a = known("uid-a", "sha256:one");

    let revision = open(&first, &a);
    assert_eq!(second.access(None, &a), Access::Writable(revision.clone()));

    first.turn_read_only_on(&ClusterId::new("uid-a")).unwrap();
    let first_seen = seen(&first, &a);
    let second_seen = seen(&second, &a);
    assert_eq!(first_seen, second_seen);
    assert_ne!(first_seen, revision);
}

#[test]
fn a_cluster_has_one_setting_for_all_contexts() {
    let (_dir, store) = store();
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:two");
    let dev = origin("dev");

    let a_revision = open(&store, &a);
    let b_revision = open(&store, &b);
    assert_eq!(
        store.access(Some(&dev), &a),
        Access::Writable(a_revision.clone())
    );
    assert_eq!(store.access(None, &a), store.access(Some(&dev), &a));

    store.turn_read_only_on(&ClusterId::new("uid-a")).unwrap();
    assert_eq!(store.access(None, &a), store.access(Some(&dev), &a));
    assert!(matches!(store.access(None, &a), Access::ReadOnly(Some(_))));
    assert_eq!(store.access(None, &b), Access::Writable(b_revision));
}

#[test]
fn every_change_gives_a_new_revision() {
    let (dir, store) = store();
    let a = known("uid-a", "sha256:one");

    let first = open(&store, &a);
    store.turn_read_only_on(&ClusterId::new("uid-a")).unwrap();
    let second = seen(&store, &a);
    let third = turn_off(&store, &a, Some(&second));
    assert_ne!(first, second);
    assert_ne!(second, third);
    assert_ne!(first, third);

    let bytes = fs::read(file(&dir)).unwrap();
    assert_eq!(
        store.turn_read_only_off(None, None, &a),
        Ok(Access::Writable(third.clone()))
    );
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);

    store.turn_read_only_on(&ClusterId::new("uid-a")).unwrap();
    let bytes = fs::read(file(&dir)).unwrap();
    assert_eq!(store.turn_read_only_on(&ClusterId::new("uid-a")), Ok(()));
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);
}

#[test]
fn a_stale_request_cannot_turn_read_only_off_again() {
    let (dir, first) = store();
    let second = Store::new(dir.path());
    let a = known("uid-a", "sha256:one");

    open(&first, &a);
    first.turn_read_only_on(&ClusterId::new("uid-a")).unwrap();
    let r1 = seen(&first, &a);

    open(&second, &a);
    second.turn_read_only_on(&ClusterId::new("uid-a")).unwrap();
    let r2 = seen(&second, &a);
    assert_ne!(r1, r2);

    let bytes = fs::read(file(&dir)).unwrap();
    assert_eq!(
        first.turn_read_only_off(None, Some(&r1), &a),
        Ok(Access::ReadOnly(Some(r2.clone())))
    );
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);

    assert!(matches!(
        first.turn_read_only_off(None, Some(&r2), &a),
        Ok(Access::Writable(_))
    ));
}

#[test]
fn a_stale_first_request_cannot_turn_read_only_off() {
    let (dir, first) = store();
    let second = Store::new(dir.path());
    let a = known("uid-a", "sha256:one");

    assert_eq!(first.access(None, &a), Access::ReadOnly(None));
    open(&second, &a);
    second.turn_read_only_on(&ClusterId::new("uid-a")).unwrap();
    let r2 = seen(&second, &a);

    let bytes = fs::read(file(&dir)).unwrap();
    assert_eq!(
        first.turn_read_only_off(None, None, &a),
        Ok(Access::ReadOnly(Some(r2.clone())))
    );
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);

    fs::remove_file(file(&dir)).unwrap();
    assert_eq!(
        first.turn_read_only_off(None, Some(&r2), &a),
        Ok(Access::ReadOnly(None))
    );
    assert!(!file(&dir).exists());
    let dev = origin("dev");
    assert_eq!(
        first.turn_read_only_off(Some(&dev), Some(&r2), &a),
        Ok(Access::ReadOnly(None))
    );
    assert!(!file(&dir).exists());
}

#[test]
fn an_identity_timeout_leaves_the_stored_setting_as_it_was() {
    let (dir, store) = store();
    let a = known("uid-a", "sha256:one");
    let revision = open(&store, &a);
    let bytes = fs::read(file(&dir)).unwrap();
    let unclear = Identity::Unclear(UNREAD_TEXT);

    assert_eq!(
        store.access(None, &unclear),
        Access::Restricted(Restriction::Unclear(UNREAD_TEXT))
    );
    assert_eq!(
        store.turn_read_only_off(None, None, &unclear),
        Ok(Access::Restricted(Restriction::Unclear(UNREAD_TEXT)))
    );
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);
    assert_eq!(store.access(None, &a), Access::Writable(revision));
}

#[test]
fn a_damaged_file_opens_nothing_and_is_kept() {
    let revision = "00112233445566778899aabbccddeeff";
    let read_only_duplicate = r#""uid-a": {"read_only": true, "revision": "ffeeddccbbaa99887766554433221100", "endpoints": ["sha256:one"]}"#;
    let damaged = vec![
        String::new(),
        "{".into(),
        "[]".into(),
        r#"{"version":1,"clusters":{}}"#.into(),
        r#"{"version":0,"clusters":{},"contexts":{}}"#.into(),
        r#"{"version":1,"clusters":{},"contexts":{},"new":1}"#.into(),
        VERSION_1[..VERSION_1.len() / 2].into(),
        VERSION_1.replace(revision, ""),
        VERSION_1.replace(revision, "00112233445566778899aabbccddeef"),
        VERSION_1.replace(revision, "00112233445566778899aabbccddeefg"),
        VERSION_1.replace(
            "\"clusters\": {",
            &format!("\"clusters\": {{ {read_only_duplicate},"),
        ),
        VERSION_1.replace(
            "    }\n  },\n  \"contexts\": {",
            &format!("    }},\n    {read_only_duplicate}\n  }},\n  \"contexts\": {{"),
        ),
        VERSION_1.replace(
            "\"default\": \"uid-a\"",
            "\"default\": \"uid-a\", \"default\": \"uid-b\"",
        ),
        VERSION_1.replace(
            "\"/synthetic/dev.yaml\": { \"default\": \"uid-a\" }",
            "\"/synthetic/dev.yaml\": { \"default\": \"uid-a\" }, \"/synthetic/dev.yaml\": { \"default\": \"uid-b\" }",
        ),
        VERSION_1.replace("/synthetic/dev.yaml", "dev.yaml"),
        VERSION_2.replace("\"production\": true", "\"production\": 1"),
        VERSION_2.replace(
            "\"production\": true",
            "\"production\": true, \"extra\": 1",
        ),
        r#"{"version":2,"clusters":{},"contexts":{},"new":1}"#.into(),
    ];
    let a = known("uid-a", "sha256:one");
    let cluster = ClusterId::new("uid-a");

    for text in damaged {
        let (dir, store) = store();
        fs::write(file(&dir), &text).unwrap();
        let bytes = fs::read(file(&dir)).unwrap();
        assert_eq!(
            store.access(None, &a),
            Access::Restricted(Restriction::Settings(DAMAGED_TEXT)),
            "{text}"
        );
        assert_eq!(
            store.turn_read_only_on(&cluster),
            Err(DAMAGED_TEXT),
            "{text}"
        );
        assert_eq!(
            store.turn_read_only_off(None, None, &a),
            Err(DAMAGED_TEXT),
            "{text}"
        );
        assert_eq!(store.set_production(&a, true), Err(DAMAGED_TEXT), "{text}");
        assert_eq!(fs::read(file(&dir)).unwrap(), bytes, "{text}");
    }
}

#[test]
fn a_newer_file_is_kept() {
    let (dir, store) = store();
    let text = r#"{"version":3,"clusters":{},"contexts":{},"new":1}"#;
    fs::write(file(&dir), text).unwrap();
    let bytes = fs::read(file(&dir)).unwrap();
    let a = known("uid-a", "sha256:one");

    assert_eq!(
        store.access(None, &a),
        Access::Restricted(Restriction::Settings(NEWER_TEXT))
    );
    assert_eq!(
        store.turn_read_only_on(&ClusterId::new("uid-a")),
        Err(NEWER_TEXT)
    );
    assert_eq!(store.turn_read_only_off(None, None, &a), Err(NEWER_TEXT));
    assert_eq!(store.set_production(&a, true), Err(NEWER_TEXT));
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);
}

#[test]
fn an_unreadable_file_opens_nothing() {
    let (dir, store) = store();
    fs::create_dir(file(&dir)).unwrap();
    let a = known("uid-a", "sha256:one");

    assert_eq!(
        store.access(None, &a),
        Access::Restricted(Restriction::Settings(UNREAD_SETTINGS_TEXT))
    );
    assert_eq!(
        store.turn_read_only_on(&ClusterId::new("uid-a")),
        Err(UNREAD_SETTINGS_TEXT)
    );
    assert_eq!(
        store.turn_read_only_off(None, None, &a),
        Err(UNREAD_SETTINGS_TEXT)
    );
}

#[test]
fn a_deleted_file_starts_read_only_with_new_revisions() {
    let (dir, store) = store();
    let a = known("uid-a", "sha256:one");

    let first = open(&store, &a);
    fs::remove_file(file(&dir)).unwrap();
    assert_eq!(store.access(None, &a), Access::ReadOnly(None));
    let second = open(&store, &a);
    assert_ne!(first, second);
}

#[cfg(unix)]
#[test]
fn version_1_is_stable() {
    let (dir, store) = store();
    fs::write(file(&dir), VERSION_1).unwrap();
    assert_eq!(
        store.access(None, &known("uid-a", "sha256:one")),
        Access::Writable(Revision::new("00112233445566778899aabbccddeeff"))
    );
}

#[test]
fn holding_a_cluster_is_immediate_and_writes_nothing() {
    let (dir, store) = store();
    let a = known("uid-a", "sha256:one");
    let revision = open(&store, &a);
    let cluster = ClusterId::new("uid-a");
    let bytes = fs::read(file(&dir)).unwrap();
    let other = Store::new(dir.path());

    store.hold_read_only(&cluster);
    assert_eq!(
        store.check(None, &a),
        Access::Restricted(Restriction::Unsaved)
    );
    assert_eq!(other.access(None, &a), Access::Writable(revision));
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);

    assert_eq!(store.save_read_only(&cluster), Ok(()));
    assert!(matches!(store.access(None, &a), Access::ReadOnly(Some(_))));
    assert_eq!(store.access(None, &a), other.access(None, &a));
}

#[test]
fn while_it_waits_to_be_saved_it_is_read_only_here() {
    let (dir, store) = store();
    let a = known("uid-a", "sha256:one");
    let revision = open(&store, &a);
    let cluster = ClusterId::new("uid-a");
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_file(&dir))
        .unwrap();
    held.lock().expect("hold lock");
    let other = Store::new(dir.path());

    let saving = {
        let store = store.clone();
        let cluster = cluster.clone();
        thread::spawn(move || store.turn_read_only_on(&cluster))
    };
    let start = Instant::now();
    loop {
        if store.check(None, &a) == Access::Restricted(Restriction::Unsaved) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "not held in time"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(other.access(None, &a), Access::Writable(revision));

    drop(held);
    assert_eq!(saving.join().expect("saving thread"), Ok(()));
    assert!(matches!(store.access(None, &a), Access::ReadOnly(Some(_))));
    assert_eq!(store.access(None, &a), other.access(None, &a));
}

#[test]
fn a_change_that_was_not_saved_still_holds_here() {
    let (dir, store) = store();
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:two");
    let first = open(&store, &a);
    let b_revision = open(&store, &b);
    let cluster = ClusterId::new("uid-a");
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_file(&dir))
        .unwrap();
    held.lock().expect("hold lock");
    let other = Store::new(dir.path());
    let bytes = fs::read(file(&dir)).unwrap();

    assert_eq!(store.turn_read_only_on(&cluster), Err(UNSAVED_TEXT));
    assert_eq!(
        store.access(None, &a),
        Access::Restricted(Restriction::Unsaved)
    );
    assert_eq!(other.access(None, &a), Access::Writable(first.clone()));
    assert_eq!(
        store.turn_read_only_off(None, Some(&first), &a),
        Ok(Access::Restricted(Restriction::Unsaved))
    );
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);
    assert_eq!(other.access(None, &b), Access::Writable(b_revision));

    drop(held);
    assert_eq!(store.turn_read_only_on(&cluster), Ok(()));
    let read_only = seen(&store, &a);
    assert_eq!(
        other.access(None, &a),
        Access::ReadOnly(Some(read_only.clone()))
    );
    let second = turn_off(&store, &a, Some(&read_only));
    assert_ne!(second, first);
    assert_eq!(other.access(None, &a), Access::Writable(second));
}

#[test]
fn a_cluster_turned_off_is_no_longer_held() {
    let (dir, store) = store();
    let a = known("uid-a", "sha256:one");
    open(&store, &a);
    let cluster = ClusterId::new("uid-a");
    fs::remove_file(lock_file(&dir)).unwrap();
    fs::create_dir(lock_file(&dir)).unwrap();
    assert_eq!(store.turn_read_only_on(&cluster), Err(UNSAVED_TEXT));
    assert_eq!(
        store.access(None, &a),
        Access::Restricted(Restriction::Unsaved)
    );
    fs::remove_dir(lock_file(&dir)).unwrap();

    let other = Store::new(dir.path());
    assert_eq!(other.turn_read_only_on(&cluster), Ok(()));
    let read_only = seen(&store, &a);
    assert!(matches!(
        store.turn_read_only_off(None, Some(&read_only), &a),
        Ok(Access::Writable(_))
    ));
    assert!(matches!(store.access(None, &a), Access::Writable(_)));

    assert_eq!(other.turn_read_only_on(&cluster), Ok(()));
    assert!(matches!(store.access(None, &a), Access::ReadOnly(Some(_))));
}

#[test]
fn confirming_while_held_is_not_writable() {
    let (_dir, store) = store();
    let a = known("uid-a", "sha256:one");
    let b_one = known("uid-b", "sha256:one");
    let b_two = known("uid-b", "sha256:two");
    let dev = origin("dev");
    open(&store, &b_one);
    assert_eq!(store.access(Some(&dev), &a), Access::ReadOnly(None));
    store.hold_read_only(&ClusterId::new("uid-b"));

    assert_eq!(
        store.confirm_cluster(&dev, &ClusterId::new("uid-a"), &b_one),
        Ok(Access::Restricted(Restriction::Unsaved))
    );
    assert_eq!(
        store.confirm_endpoint(None, &b_two),
        Ok(Access::Restricted(Restriction::Unsaved))
    );
    assert_eq!(
        store.check(None, &b_two),
        Access::Restricted(Restriction::Unsaved)
    );
}

#[test]
fn a_lock_that_is_never_released_fails_the_change() {
    let (dir, store) = store();
    let a = known("uid-a", "sha256:one");
    let revision = open(&store, &a);
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_file(&dir))
        .unwrap();
    held.lock().expect("hold lock");

    let start = Instant::now();
    assert_eq!(
        store.turn_read_only_on(&ClusterId::new("uid-a")),
        Err(UNSAVED_TEXT)
    );
    assert!(start.elapsed() < Duration::from_secs(10));

    let start = Instant::now();
    assert_eq!(
        store.access(None, &a),
        Access::Restricted(Restriction::Unsaved)
    );
    assert!(start.elapsed() < Duration::from_secs(1));
    assert_eq!(
        Store::new(dir.path()).access(None, &a),
        Access::Writable(revision)
    );
}

#[test]
fn settings_that_cannot_be_locked_open_nothing() {
    let (dir, store) = store();
    let a = known("uid-a", "sha256:one");
    let revision = open(&store, &a);

    fs::remove_file(lock_file(&dir)).unwrap();
    fs::create_dir(lock_file(&dir)).unwrap();
    assert_eq!(
        store.access(None, &a),
        Access::Restricted(Restriction::Settings(UNLOCKABLE_TEXT))
    );
    assert_eq!(
        store.access(None, &known("uid-b", "sha256:two")),
        Access::ReadOnly(None)
    );

    let start = Instant::now();
    assert_eq!(
        store.turn_read_only_on(&ClusterId::new("uid-a")),
        Err(UNSAVED_TEXT)
    );
    assert!(start.elapsed() < Duration::from_secs(1));

    fs::remove_dir(lock_file(&dir)).unwrap();
    assert_eq!(
        store.access(None, &a),
        Access::Restricted(Restriction::Unsaved)
    );
    assert_eq!(
        Store::new(dir.path()).access(None, &a),
        Access::Writable(revision)
    );
}

#[cfg(unix)]
struct Sealed(PathBuf);

#[cfg(unix)]
impl Sealed {
    fn new(dir: &Path) -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.to_path_buf();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o300)).expect("seal folder");
        Self(path)
    }
}

#[cfg(unix)]
impl Drop for Sealed {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
    }
}

#[cfg(unix)]
#[test]
fn a_failure_after_the_replacement_is_not_called_unsaved() {
    let (dir, store) = store();
    let a = known("uid-a", "sha256:one");
    let _sealed = Sealed::new(dir.path());
    if fs::File::open(dir.path()).is_ok() {
        eprintln!("skipped: this user ignores folder permissions");
        return;
    }

    assert_eq!(store.access(None, &a), Access::ReadOnly(None));
    assert_eq!(store.turn_read_only_off(None, None, &a), Err(UNSURE_TEXT));
    let other = Store::new(dir.path());
    assert!(matches!(other.access(None, &a), Access::Writable(_)));

    assert_eq!(
        store.turn_read_only_on(&ClusterId::new("uid-a")),
        Err(UNSURE_TEXT)
    );
    assert!(matches!(store.access(None, &a), Access::ReadOnly(Some(_))));
    assert!(matches!(other.access(None, &a), Access::ReadOnly(Some(_))));
}

#[test]
fn changes_at_the_same_time_all_last() {
    let (dir, _) = store();
    let path = dir.path().to_path_buf();
    let barrier = Arc::new(Barrier::new(5));
    let mut handles = Vec::new();

    for i in 0..4 {
        let path = path.clone();
        let barrier = barrier.clone();
        handles.push(thread::spawn(move || {
            let store = Store::new(path);
            let identity = known(&format!("uid-{i}"), &format!("sha256:{i}"));
            barrier.wait();
            open(&store, &identity);
        }));
    }

    {
        let path = path.clone();
        let barrier = barrier.clone();
        handles.push(thread::spawn(move || {
            let store = Store::new(path);
            let identity = known("uid-0", "sha256:0");
            barrier.wait();
            for _ in 0..200 {
                let access = store.access(None, &identity);
                assert!(
                    !matches!(access, Access::Restricted(_)),
                    "reader saw {access:?}"
                );
            }
        }));
    }

    for handle in handles {
        handle.join().expect("thread");
    }
    for i in 0..4 {
        let store = Store::new(dir.path());
        let identity = known(&format!("uid-{i}"), &format!("sha256:{i}"));
        assert!(matches!(store.access(None, &identity), Access::Writable(_)));
    }
}

#[test]
fn a_first_visit_is_remembered_so_that_a_later_move_is_noticed() {
    let (dir, store) = store();
    let dev = origin("dev");
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:two");

    assert_eq!(store.access(Some(&dev), &a), Access::ReadOnly(None));
    let restarted = Store::new(dir.path());
    assert_eq!(restarted.access(Some(&dev), &b), moved("uid-a"));
}

#[test]
fn a_context_moved_to_a_writable_cluster_between_launches_is_read_only() {
    let (dir, store) = store();
    let dev = origin("dev");
    let prod = origin("prod");
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:two");

    open_with_origin(&store, &prod, &b);
    assert_eq!(store.access(Some(&dev), &a), Access::ReadOnly(None));
    let restarted = Store::new(dir.path());
    assert_eq!(restarted.access(Some(&dev), &b), moved("uid-a"));
}

#[test]
fn an_unconfirmed_context_move_stays_read_only_after_restart() {
    let (dir, store) = store();
    let dev = origin("dev");
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:two");

    assert_eq!(store.access(Some(&dev), &a), Access::ReadOnly(None));
    for _ in 0..3 {
        let restarted = Store::new(dir.path());
        assert_eq!(restarted.access(Some(&dev), &b), moved("uid-a"));
    }
    let back = Store::new(dir.path()).access(Some(&dev), &a);
    assert_eq!(back, Access::ReadOnly(None));
}

#[test]
fn a_confirmed_move_is_the_new_history() {
    let (dir, store) = store();
    let dev = origin("dev");
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:one");
    let b_revision = open(&store, &b);
    assert_eq!(store.access(Some(&dev), &a), Access::ReadOnly(None));

    assert_eq!(
        store.confirm_cluster(&dev, &ClusterId::new("uid-a"), &b),
        Ok(Access::Writable(b_revision.clone()))
    );
    let restarted = Store::new(dir.path());
    assert_eq!(
        restarted.access(Some(&dev), &b),
        Access::Writable(b_revision)
    );
    assert_eq!(store.access(Some(&dev), &a), moved("uid-b"));
}

#[test]
fn a_stale_move_confirmation_cannot_replace_a_newer_one() {
    let (dir, first) = store();
    let second = Store::new(dir.path());
    let dev = origin("dev");
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:one");
    let c = known("uid-c", "sha256:one");
    let b_revision = open(&first, &b);
    assert_eq!(first.access(Some(&dev), &a), Access::ReadOnly(None));
    assert_eq!(first.access(Some(&dev), &b), moved("uid-a"));
    assert!(
        second
            .confirm_cluster(&dev, &ClusterId::new("uid-a"), &c)
            .is_ok()
    );

    let bytes = fs::read(file(&dir)).unwrap();
    assert_eq!(
        first.confirm_cluster(&dev, &ClusterId::new("uid-a"), &b),
        Ok(moved("uid-c"))
    );
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);
    assert_eq!(first.access(Some(&dev), &c), Access::ReadOnly(None));
    assert_eq!(
        first.confirm_cluster(&dev, &ClusterId::new("uid-c"), &b),
        Ok(Access::Writable(b_revision))
    );
}

#[test]
fn a_moved_context_cannot_turn_read_only_off() {
    let (dir, store) = store();
    let dev = origin("dev");
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:two");
    assert_eq!(store.access(Some(&dev), &a), Access::ReadOnly(None));

    let bytes = fs::read(file(&dir)).unwrap();
    assert_eq!(
        store.turn_read_only_off(Some(&dev), None, &b),
        Ok(moved("uid-a"))
    );
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);
}

#[test]
fn turning_read_only_off_is_a_first_visit_too() {
    let (_dir, store) = store();
    let dev = origin("dev");
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:two");

    assert!(matches!(
        store.turn_read_only_off(Some(&dev), None, &a),
        Ok(Access::Writable(_))
    ));
    assert_eq!(store.access(Some(&dev), &b), moved("uid-a"));
}

#[test]
fn a_new_endpoint_needs_confirmation() {
    let (dir, store) = store();
    let one = known("uid-a", "sha256:one");
    let two = known("uid-a", "sha256:two");
    let revision = open(&store, &one);

    assert_eq!(
        store.access(None, &two),
        Access::Restricted(Restriction::NewEndpoint)
    );
    let bytes = fs::read(file(&dir)).unwrap();
    assert_eq!(
        store.turn_read_only_off(None, None, &two),
        Ok(Access::Restricted(Restriction::NewEndpoint))
    );
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);

    assert_eq!(
        store.confirm_endpoint(None, &two),
        Ok(Access::Writable(revision.clone()))
    );
    assert_eq!(store.access(None, &one), Access::Writable(revision.clone()));
    assert_eq!(store.access(None, &two), Access::Writable(revision));
}

#[test]
fn read_only_holds_through_every_endpoint() {
    let (_dir, store) = store();
    let one = known("uid-a", "sha256:one");
    let two = known("uid-a", "sha256:two");
    let three = known("uid-a", "sha256:three");
    open(&store, &one);
    assert_eq!(
        store.confirm_endpoint(None, &two),
        Ok(store.access(None, &two))
    );

    store.turn_read_only_on(&ClusterId::new("uid-a")).unwrap();
    let read_only = seen(&store, &one);
    assert_eq!(
        store.access(None, &one),
        Access::ReadOnly(Some(read_only.clone()))
    );
    assert_eq!(store.access(None, &two), Access::ReadOnly(Some(read_only)));
    assert_eq!(
        store.access(None, &three),
        Access::Restricted(Restriction::NewEndpoint)
    );
}

#[test]
fn a_move_and_a_new_endpoint_are_two_questions() {
    let (_dir, store) = store();
    let dev = origin("dev");
    let prod = origin("prod");
    let a = known("uid-a", "sha256:one");
    let b_one = known("uid-b", "sha256:one");
    let b_two = known("uid-b", "sha256:two");
    let revision = open(&store, &b_one);
    assert_eq!(store.access(Some(&dev), &a), Access::ReadOnly(None));
    assert_eq!(store.access(Some(&prod), &a), Access::ReadOnly(None));
    assert_eq!(store.access(Some(&dev), &b_two), moved("uid-a"));

    assert_eq!(
        store.confirm_cluster(&dev, &ClusterId::new("uid-a"), &b_two),
        Ok(Access::Restricted(Restriction::NewEndpoint))
    );
    assert_eq!(
        store.confirm_endpoint(Some(&dev), &b_two),
        Ok(Access::Writable(revision))
    );
    assert_eq!(
        store.confirm_endpoint(Some(&prod), &b_two),
        Ok(moved("uid-a"))
    );
}

#[test]
fn a_recreated_cluster_starts_read_only() {
    let (dir, store) = store();
    let dev = origin("dev");
    let old = known("uid-a", "sha256:one");
    let new = known("uid-b", "sha256:one");
    let old_revision = open(&store, &old);
    assert_eq!(
        store.access(Some(&dev), &old),
        Access::Writable(old_revision)
    );

    assert_eq!(store.access(Some(&dev), &new), moved("uid-a"));
    assert_eq!(
        store.confirm_cluster(&dev, &ClusterId::new("uid-a"), &new),
        Ok(Access::ReadOnly(None))
    );
    let restarted = Store::new(dir.path());
    assert_eq!(restarted.access(Some(&dev), &new), Access::ReadOnly(None));
}

#[test]
fn two_first_visits_at_once_record_one() {
    let (dir, _) = store();
    let dev = origin("dev");
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:two");
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_file(&dir))
        .unwrap();
    held.lock().expect("hold lock");
    let barrier = Arc::new(Barrier::new(2));

    let spawn = |identity: Identity| {
        let path = dir.path().to_path_buf();
        let dev = dev.clone();
        let barrier = barrier.clone();
        thread::spawn(move || {
            let store = Store::new(path);
            barrier.wait();
            store.access(Some(&dev), &identity)
        })
    };
    let first = spawn(a.clone());
    let second = spawn(b.clone());
    thread::sleep(Duration::from_millis(300));
    drop(held);

    let first_result = first.join().expect("first thread");
    let second_result = second.join().expect("second thread");
    let (first_identity, second_identity, first_cluster) = match (&first_result, &second_result) {
        (Access::ReadOnly(None), Access::Restricted(Restriction::Moved(from))) => {
            assert_eq!(from, &ClusterId::new("uid-a"));
            (&a, &b, "uid-a")
        }
        (Access::Restricted(Restriction::Moved(from)), Access::ReadOnly(None)) => {
            assert_eq!(from, &ClusterId::new("uid-b"));
            (&b, &a, "uid-b")
        }
        other => panic!("unexpected first-visit results: {other:?}"),
    };

    let fresh = Store::new(dir.path());
    assert_eq!(
        fresh.access(Some(&dev), first_identity),
        Access::ReadOnly(None)
    );
    assert_eq!(
        fresh.access(Some(&dev), second_identity),
        moved(first_cluster)
    );
}

#[cfg(unix)]
#[test]
fn a_first_visit_that_cannot_be_saved_opens_nothing() {
    let (dir, store) = store();
    let a = known("uid-a", "sha256:one");
    open(&store, &a);
    let bytes = fs::read(file(&dir)).unwrap();
    let bad = Origin {
        file: PathBuf::from(OsString::from_vec(b"/synthetic/\xff".to_vec())),
        context: "default".into(),
    };

    assert_eq!(
        store.access(Some(&bad), &a),
        Access::Restricted(Restriction::Settings(UNSAVED_TEXT))
    );
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);
}

#[test]
fn a_relative_origin_is_never_written() {
    let (dir, store) = store();
    let a = known("uid-a", "sha256:one");
    let revision = open(&store, &a);
    let bytes = fs::read(file(&dir)).unwrap();
    let relative = Origin {
        file: PathBuf::from("dev.yaml"),
        context: "default".into(),
    };

    assert_eq!(
        store.access(Some(&relative), &a),
        Access::Restricted(Restriction::Settings(UNSAVED_TEXT))
    );
    assert_eq!(fs::read(file(&dir)).unwrap(), bytes);
    assert_eq!(store.access(None, &a), Access::Writable(revision));
}

#[test]
fn same_named_contexts_in_different_kubeconfigs_do_not_overwrite_history() {
    let (_dir, store) = store();
    let configs = tempfile::tempdir().expect("kubeconfig dir");
    let dev_file = configs.path().join("dev.yaml");
    let prod_file = configs.path().join("prod.yaml");
    fs::write(&dev_file, kubeconfig("dev")).unwrap();
    fs::write(&prod_file, kubeconfig("prod")).unwrap();
    let dev = listed_origin(vec![dev_file]);
    let prod = listed_origin(vec![prod_file]);
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:two");

    assert_eq!(store.access(Some(&dev), &a), Access::ReadOnly(None));
    assert_eq!(store.access(Some(&prod), &b), Access::ReadOnly(None));
    assert_eq!(store.access(Some(&dev), &a), Access::ReadOnly(None));
    assert_eq!(store.access(Some(&prod), &b), Access::ReadOnly(None));
}

#[test]
fn a_merged_context_keeps_the_history_of_the_file_that_defines_it() {
    let (_dir, store) = store();
    let configs = tempfile::tempdir().expect("kubeconfig dir");
    let dev_file = configs.path().join("dev.yaml");
    let prod_file = configs.path().join("prod.yaml");
    fs::write(&dev_file, kubeconfig("dev")).unwrap();
    fs::write(&prod_file, kubeconfig("prod")).unwrap();
    let merged = listed_origin(vec![dev_file.clone(), prod_file.clone()]);
    let prod = listed_origin(vec![prod_file]);
    let dev = listed_origin(vec![dev_file]);
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:two");

    assert_eq!(store.access(Some(&merged), &a), Access::ReadOnly(None));
    assert_eq!(store.access(Some(&prod), &b), Access::ReadOnly(None));
    assert_eq!(store.access(Some(&dev), &b), moved("uid-a"));
}

#[test]
fn a_production_mark_is_for_the_cluster_and_its_contexts() {
    let (_dir, store) = store();
    let a = known("uid-a", "sha256:one");
    let b = known("uid-b", "sha256:one");
    let first = origin("first");
    let second = origin("second");
    store.access(Some(&first), &a);
    store.access(Some(&second), &a);

    assert!(!store.production(&a));
    assert_eq!(store.set_production(&a, true), Ok(()));
    assert!(store.production(&a));
    let rev = seen(&store, &a);
    assert_eq!(store.access(Some(&second), &a), Access::ReadOnly(Some(rev)));

    assert!(!store.production(&b));
    assert_eq!(store.set_production(&b, true), Ok(()));
    assert!(store.production(&a));
    assert!(store.production(&b));
    assert_eq!(store.set_production(&a, false), Ok(()));
    assert!(!store.production(&a));
    assert!(store.production(&b));
}

#[test]
fn marking_production_leaves_the_revision_alone() {
    let (_dir, store) = store();
    let a = known("uid-a", "sha256:one");
    let revision = open(&store, &a);

    assert_eq!(store.set_production(&a, true), Ok(()));
    assert_eq!(store.set_production(&a, false), Ok(()));
    assert_eq!(store.access(None, &a), Access::Writable(revision));
}

#[test]
fn a_mark_survives_read_only_changes() {
    let (_dir, store) = store();
    let a = known("uid-a", "sha256:one");
    open(&store, &a);
    assert_eq!(store.set_production(&a, true), Ok(()));

    store.turn_read_only_on(&ClusterId::new("uid-a")).unwrap();
    assert!(matches!(store.access(None, &a), Access::ReadOnly(Some(_))));
    assert!(store.production(&a));
    let seen = seen(&store, &a);
    turn_off(&store, &a, Some(&seen));
    assert!(matches!(store.access(None, &a), Access::Writable(_)));
    assert!(store.production(&a));
}

#[test]
fn marking_a_new_cluster_keeps_it_read_only() {
    let (_dir, store) = store();
    let a = known("uid-a", "sha256:one");
    assert_eq!(store.access(None, &a), Access::ReadOnly(None));

    assert_eq!(store.set_production(&a, true), Ok(()));
    assert!(store.production(&a));
    let seen = seen(&store, &a);
    assert!(matches!(
        store.turn_read_only_off(None, Some(&seen), &a),
        Ok(Access::Writable(_))
    ));
    assert!(store.production(&a));
}

#[test]
fn marking_does_not_confirm_a_new_endpoint() {
    let (_dir, store) = store();
    let a = known("uid-a", "sha256:one");
    open(&store, &a);
    let moved = known("uid-a", "sha256:two");
    assert_eq!(
        store.access(None, &moved),
        Access::Restricted(Restriction::NewEndpoint)
    );

    assert_eq!(store.set_production(&moved, true), Ok(()));
    assert!(store.production(&moved));
    assert_eq!(
        store.access(None, &moved),
        Access::Restricted(Restriction::NewEndpoint)
    );
    assert!(matches!(store.access(None, &a), Access::Writable(_)));
}

#[test]
fn an_unclear_identity_has_no_mark() {
    let (dir, store) = store();
    let unclear = Identity::Unclear(kybernetra_cluster::UNKNOWN_TEXT);

    assert!(!store.production(&unclear));
    assert_eq!(
        store.set_production(&unclear, true),
        Err(kybernetra_cluster::UNKNOWN_TEXT)
    );
    assert!(!file(&dir).exists());
}

#[cfg(unix)]
#[test]
fn version_1_is_read_without_a_mark_and_written_as_version_2() {
    let (dir, store) = store();
    fs::write(file(&dir), VERSION_1).unwrap();
    let a = known("uid-a", "sha256:one");

    assert!(!store.production(&a));
    assert_eq!(store.set_production(&a, true), Ok(()));
    assert!(store.production(&a));
    let written: serde_json::Value =
        serde_json::from_slice(&fs::read(file(&dir)).unwrap()).unwrap();
    assert_eq!(written["version"], 2);
    assert_eq!(written["clusters"]["uid-a"]["production"], true);
    assert_eq!(
        written["clusters"]["uid-a"]["revision"],
        "00112233445566778899aabbccddeeff"
    );
    assert_eq!(
        store.access(None, &a),
        Access::Writable(Revision::new("00112233445566778899aabbccddeeff"))
    );
}

#[cfg(unix)]
#[test]
fn version_2_is_read() {
    let (dir, store) = store();
    fs::write(file(&dir), VERSION_2).unwrap();
    let a = known("uid-a", "sha256:one");

    assert!(store.production(&a));
    assert_eq!(
        store.access(None, &a),
        Access::Writable(Revision::new("00112233445566778899aabbccddeeff"))
    );

    let without = VERSION_2.replace(",\n      \"production\": true", "");
    fs::write(file(&dir), without).unwrap();
    assert!(!store.production(&a));
    assert_eq!(
        store.access(None, &a),
        Access::Writable(Revision::new("00112233445566778899aabbccddeeff"))
    );
}

#[test]
fn a_mark_is_not_written_when_the_settings_cannot_be_used() {
    let a = known("uid-a", "sha256:one");
    for (text, expected) in [
        (
            VERSION_2.replace("\"production\": true", "\"production\": 1"),
            DAMAGED_TEXT,
        ),
        (
            r#"{"version":3,"clusters":{},"contexts":{}}"#.into(),
            NEWER_TEXT,
        ),
    ] {
        let (dir, store) = store();
        fs::write(file(&dir), &text).unwrap();
        let bytes = fs::read(file(&dir)).unwrap();
        assert_eq!(store.set_production(&a, true), Err(expected), "{text}");
        assert!(!store.production(&a), "{text}");
        assert_eq!(fs::read(file(&dir)).unwrap(), bytes, "{text}");
    }

    let (dir, store) = store();
    fs::create_dir(file(&dir)).unwrap();
    assert_eq!(store.set_production(&a, true), Err(UNREAD_SETTINGS_TEXT));
}
