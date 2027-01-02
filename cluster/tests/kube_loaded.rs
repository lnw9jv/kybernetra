//! `from_env` itself is not tested: the environment is process-global and
//! tests run in parallel. `from_paths` is what it calls, with the paths split
//! out of `$KUBECONFIG`.

use std::fs;
use std::path::PathBuf;

use kybernetra::session::Failure;
use kybernetra_cluster::kube::{CONFIG_TEXT, Io, KUBECONFIG_TEXT, from_paths};
use kybernetra_cluster::settings::Store;
use kybernetra_cluster::{Connector, Source};

const SECRET: &str = "SYNTHETIC-TOKEN-DO-NOT-LEAK";

fn config(current: &str, contexts: &[(&str, &str)]) -> String {
    let mut yaml = format!(
        "apiVersion: v1\nkind: Config\ncurrent-context: {current}\n\
         clusters:\n- name: c1\n  cluster: {{server: \"https://127.0.0.1:1\"}}\n\
         users:\n- name: u\n  user: {{token: {SECRET}}}\ncontexts:\n"
    );
    for (name, namespace) in contexts {
        yaml.push_str(&format!(
            "- name: {name}\n  context: {{cluster: c1, user: u, namespace: {namespace}}}\n"
        ));
    }
    yaml
}

/// A scratch directory, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("kyb-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("scratch dir");
        Dir(path)
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, text).expect("write fixture");
        path
    }

    fn missing(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Name, namespace, and whether it is the current context.
type Seen = (String, String, bool);

fn names(paths: Vec<PathBuf>, io: &Io) -> Result<Option<Vec<Seen>>, Failure> {
    Ok(from_paths(paths, io)?.map(|(entries, _)| {
        entries
            .into_iter()
            .map(|e| {
                assert_eq!(e.source, Source::Kubeconfig);
                (e.name, e.namespace, e.current)
            })
            .collect()
    }))
}

fn pair(name: &str, namespace: &str, current: bool) -> Seen {
    (name.into(), namespace.into(), current)
}

#[test]
fn nothing_named_is_not_an_error() {
    let io = Io::new().expect("runtime");
    assert!(matches!(names(vec![], &io), Ok(None)));
    // `KUBECONFIG=:` splits into empty entries.
    assert!(matches!(
        names(vec![PathBuf::new(), PathBuf::new()], &io),
        Ok(None)
    ));
}

#[test]
fn contexts_come_back_sorted_and_marked() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("sorted");
    let file = dir.file(
        "a",
        &config("zeta", &[("zeta", "default"), ("alpha", "payments")]),
    );

    assert_eq!(
        names(vec![file], &io).unwrap().unwrap(),
        [
            pair("alpha", "payments", false),
            pair("zeta", "default", true)
        ]
    );
}

#[test]
fn a_missing_file_in_the_list_is_skipped_like_kubectl_does() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("skip");
    let good = dir.file("good", &config("one", &[("one", "default")]));
    let expected = [pair("one", "default", true)];

    let before = vec![dir.missing("gone"), good.clone()];
    assert_eq!(names(before, &io).unwrap().unwrap(), expected);
    let after = vec![good, dir.missing("gone")];
    assert_eq!(names(after, &io).unwrap().unwrap(), expected);
}

#[test]
fn an_empty_current_context_does_not_hide_a_later_one() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("empty-current");
    let first = dir.file("first", &config("\"\"", &[("dev", "default")]));
    let second = dir.file("second", &config("prod", &[("prod", "default")]));

    assert_eq!(
        names(vec![first, second], &io).unwrap().unwrap(),
        [pair("dev", "default", false), pair("prod", "default", true)]
    );
}

#[test]
fn files_are_merged() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("merge");
    let first = dir.file(
        "first",
        &config("b", &[("b", "default"), ("shared", "first-ns")]),
    );
    let second = dir.file(
        "second",
        &config("c", &[("c", "ops"), ("shared", "second-ns")]),
    );

    assert_eq!(
        names(vec![first, second], &io).unwrap().unwrap(),
        [
            pair("b", "default", true),
            pair("c", "ops", false),
            pair("shared", "first-ns", false),
        ]
    );
}

#[test]
fn the_first_file_that_defines_a_context_is_its_origin() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("origin");
    let first = dir.file("first", &config("a", &[("a", "x"), ("shared", "x")]));
    let second = dir.file("second", &config("b", &[("b", "x"), ("shared", "y")]));
    let gone = dir.missing("gone");
    let (_, connector) = from_paths(vec![gone, first.clone(), second.clone()], &io)
        .unwrap()
        .unwrap();
    let file = |context: &str| connector.origin(context).map(|origin| origin.file);
    assert_eq!(file("a"), Some(first.clone()));
    assert_eq!(file("shared"), Some(first));
    assert_eq!(file("b"), Some(second));
    assert_eq!(file("other"), None);
}

#[cfg(unix)]
#[test]
fn an_origin_is_absolute_and_keeps_links() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("origin-link");
    let real = dir.file("real", &config("a", &[("a", "x")]));
    let link = dir.missing("link");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");
    // `absolute` drops the `.`, which a path taken as it is would keep.
    let (_, connector) = from_paths(vec![dir.0.join("./link")], &io)
        .unwrap()
        .unwrap();
    assert_eq!(
        connector.origin("a").unwrap().file.as_os_str(),
        link.as_os_str()
    );
}

#[test]
fn a_changed_context_origin_requires_restart() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("origin-changed");
    let shared = config("\"\"", &[("shared", "default")]);
    let first = dir.file("first", &shared);
    let second = dir.file("second", &shared);
    let (entries, connector) = from_paths(vec![first, second], &io).unwrap().unwrap();
    let connect = || {
        io.handle()
            .block_on(connector.connect(&entries[0], Store::temp()))
    };
    assert!(connect().is_ok());

    // The second file names the same cluster and server: only the file differs.
    dir.file("first", &config("\"\"", &[("other", "default")]));
    assert_eq!(
        connect().err(),
        Some(Failure::Config(
            "another kubeconfig file now defines this context; restart to connect to it".into()
        ))
    );

    dir.file("first", &shared);
    assert!(connect().is_ok());
}

#[test]
fn only_missing_files_is_a_failure_not_silence() {
    // A typo in `$KUBECONFIG` must not look like "no contexts".
    let io = Io::new().expect("runtime");
    let dir = Dir::new("typo");

    let failure = names(vec![dir.missing("nope")], &io).expect_err("a failure");
    assert_eq!(failure, Failure::Config(KUBECONFIG_TEXT.into()));
}

#[test]
fn an_unparsable_file_keeps_only_the_fixed_text() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("broken");
    let good = dir.file("good", &config("one", &[("one", "default")]));
    let bad = dir.file("bad", &format!("token: {SECRET}\n  bad: ["));

    // A broken file is reported even when another one is fine.
    let failure = names(vec![good, bad], &io).expect_err("a failure");
    assert_eq!(failure, Failure::Config(KUBECONFIG_TEXT.into()));
}

#[cfg(unix)]
#[test]
fn a_symlink_loop_is_a_failure_not_skipped() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("loop");
    let good = dir.file("good", &config("one", &[("one", "default")]));
    let looped = dir.missing("loop");
    std::os::unix::fs::symlink(&looped, &looped).expect("symlink loop");

    // `Path::exists` would report false and silently skip the loop.
    let failure = names(vec![good, looped], &io).expect_err("a failure");
    assert_eq!(failure, Failure::Config(KUBECONFIG_TEXT.into()));
}

/// One context `c` on cluster `cluster`, signing in with `user`.
fn single(cluster: &str, user: &str) -> String {
    at(cluster, "{server: \"https://127.0.0.1:1\"}", user)
}

/// [`single`] with the cluster entry spelled out.
fn at(cluster: &str, endpoint: &str, user: &str) -> String {
    format!(
        "apiVersion: v1\nkind: Config\n\
         clusters:\n- name: {cluster}\n  cluster: {endpoint}\n\
         users:\n- name: u\n  user: {user}\n\
         contexts:\n- name: c\n  context: {{cluster: {cluster}, user: u}}\n"
    )
}

#[test]
fn every_connect_reads_the_files_again() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("reload");
    // Refused without running the plugin: it wants a user at a terminal.
    let stale = "{exec: {apiVersion: client.authentication.k8s.io/v1, \
                 command: /bin/false, interactiveMode: Always}}";
    let path = dir.file("config", &single("c1", stale));
    let (entries, connector) = from_paths(vec![path], &io).unwrap().unwrap();
    let connect = || {
        io.handle()
            .block_on(connector.connect(&entries[0], Store::temp()))
    };
    assert!(matches!(connect(), Err(Failure::Unauthorized(_))));

    let renewed = format!("{{token: {SECRET}}}");
    dir.file("config", &single("c1", &renewed));
    assert!(connect().is_ok(), "the renewed credentials are used");

    // The selector still says c1, so another cluster is not connected to.
    dir.file("config", &single("c2", &renewed));
    assert!(matches!(connect(), Err(Failure::Config(_))));

    // Also when c1 is still in the file, unchanged: only the context moved.
    let moved = single("c2", &renewed).replace(
        "clusters:\n",
        "clusters:\n- name: c1\n  cluster: {server: \"https://127.0.0.1:1\"}\n",
    );
    dir.file("config", &moved);
    let refused = connect().err();
    assert!(
        matches!(&refused, Some(Failure::Config(text)) if text.contains("another cluster or server")),
        "{refused:?}"
    );

    // Nor is another cluster under the same names, as kubeadm and k3s write them.
    for elsewhere in [
        "{server: \"https://127.0.0.1:2\"}",
        "{server: \"https://127.0.0.1:1\", certificate-authority: /other/ca.crt}",
        "{server: \"https://127.0.0.1:1\", certificate-authority-data: c3ludGhldGlj}",
        // Nor by another route, or without the same proof of who it is.
        "{server: \"https://127.0.0.1:1\", insecure-skip-tls-verify: true}",
        "{server: \"https://127.0.0.1:1\", tls-server-name: elsewhere.invalid}",
        "{server: \"https://127.0.0.1:1\", proxy-url: \"http://127.0.0.1:3\"}",
    ] {
        dir.file("config", &at("c1", elsewhere, &renewed));
        // Some of these entries could not be built either, so the reason counts.
        let refused = connect().err();
        assert!(
            matches!(&refused, Some(Failure::Config(text)) if text.contains("another cluster or server")),
            "{elsewhere}: {refused:?}"
        );
    }

    // Spelling out the default changes nothing.
    let spelled = "{server: \"https://127.0.0.1:1\", insecure-skip-tls-verify: false}";
    dir.file("config", &at("c1", spelled, &renewed));
    assert!(connect().is_ok());
}

/// A marker folder that cannot be made is the app's problem, not the file's.
#[cfg(unix)]
#[test]
fn a_plugin_folder_that_cannot_be_made_is_not_blamed_on_the_kubeconfig() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("no-folder");
    let plugin = "{exec: {apiVersion: client.authentication.k8s.io/v1, command: /bin/false, \
        interactiveMode: Never}}";
    let path = dir.file("config", &single("c1", plugin));
    let in_the_way = dir.file("not-a-folder", "");
    let (entries, connector) = from_paths(vec![path], &io).unwrap().unwrap();
    let connector = connector.with_plugin_dir(in_the_way.join("plugins"));

    let result = io
        .handle()
        .block_on(connector.connect(&entries[0], Store::temp()));
    assert_eq!(
        result.err(),
        Some(Failure::Config(
            "the Kybernetra plugin folder could not be created or written".into()
        ))
    );
}

#[cfg(unix)]
#[test]
fn shutting_down_removes_the_marker_of_a_live_plugin_session() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("markers");
    let plugin = "{exec: {apiVersion: client.authentication.k8s.io/v1, command: /bin/sh, \
        args: [-c, 'echo \"{\\\"apiVersion\\\":\\\"client.authentication.k8s.io/v1\\\",\\\"kind\\\":\\\"ExecCredential\\\",\\\"status\\\":{\\\"token\\\":\\\"synthetic\\\"}}\"'], \
        interactiveMode: Never}}";
    let path = dir.file("config", &single("c1", plugin));
    let markers = dir.missing("plugins");
    let (entries, connector) = from_paths(vec![path], &io).unwrap().unwrap();
    let connector = connector.with_plugin_dir(&markers);

    let backend = io
        .handle()
        .block_on(connector.connect(&entries[0], Store::temp()))
        .expect("connect");
    let held = || fs::read_dir(&markers).unwrap().count();
    assert_eq!(held(), 1);

    // The backend is still alive, as the window is when the app quits.
    io.shutdown();
    assert_eq!(held(), 0);
    drop(backend);
}

#[test]
fn a_connect_reports_the_namespace_the_file_names_now() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("namespace");
    let in_namespace = |namespace: &str| {
        let user = format!("{{token: {SECRET}}}");
        single("c1", &user).replace(
            "user: u}",
            &format!("user: u, namespace: \"{namespace}\"}}"),
        )
    };
    let path = dir.file("config", &in_namespace("payments"));
    let (entries, connector) = from_paths(vec![path], &io).unwrap().unwrap();
    let namespace = || {
        let backend = io
            .handle()
            .block_on(connector.connect(&entries[0], Store::temp()));
        backend.expect("connect").namespace()
    };
    assert_eq!(namespace().as_deref(), Some("payments"));

    dir.file("config", &in_namespace("orders"));
    assert_eq!(namespace().as_deref(), Some("orders"));

    // Empty means the default one, as in the context list.
    dir.file("config", &in_namespace(""));
    assert_eq!(namespace().as_deref(), Some("default"));
}

/// Nothing is sent while the client is built, so what stops it is the entry.
#[test]
fn an_entry_no_client_can_be_built_from_is_not_a_network_error() {
    let io = Io::new().expect("runtime");
    let dir = Dir::new("unbuildable");
    let connect = |cluster: &str, user: &str| {
        let path = dir.file("config", &at("c1", cluster, user));
        let (entries, connector) = from_paths(vec![path], &io).unwrap().unwrap();
        io.handle()
            .block_on(connector.connect(&entries[0], Store::temp()))
            .err()
    };
    let broken = Some(Failure::Config(CONFIG_TEXT.into()));
    let token = format!("{{token: {SECRET}}}");
    let plain = "{server: \"https://127.0.0.1:1\"}";
    // Valid base64 of text that is no certificate.
    let junk = "bm90IGEgY2VydGlmaWNhdGU=";

    let pair = format!("{{client-certificate-data: {junk}, client-key-data: {junk}}}");
    assert_eq!(connect(plain, &pair), broken);
    // A certificate block around the same text.
    let block = "LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0tCmJtOTBJR0VnWTJWeWRHbG1hV05oZEdVPQot\
                 LS0tLUVORCBDRVJUSUZJQ0FURS0tLS0tCg==";
    for data in [junk, block] {
        let ca = format!("{{server: \"https://127.0.0.1:1\", certificate-authority-data: {data}}}");
        assert_eq!(connect(&ca, &token), broken, "{data}");
    }
    // With verification off the CA is not used, so it stops nothing.
    let unused = format!(
        "{{server: \"https://127.0.0.1:1\", certificate-authority-data: {junk}, \
         insecure-skip-tls-verify: true}}"
    );
    assert_eq!(connect(&unused, &token), None);

    // The URL can carry a password, so the text never repeats it. The server is
    // one that no `NO_PROXY` of the machine running this exempts.
    let socks = "{server: \"https://cluster.invalid\", \
                 proxy-url: \"socks5://user:SYNTHETIC-PASSWORD@127.0.0.1:2\"}";
    assert_eq!(
        connect(socks, &token),
        Some(Failure::Config(
            "the proxy from the kubeconfig or HTTPS_PROXY is not supported; \
             use an http or https proxy"
                .into()
        ))
    );
}
