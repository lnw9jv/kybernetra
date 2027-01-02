# Kybernetra

Kybernetra is a native, keyboard-first desktop workspace for exploring and
troubleshooting Kubernetes clusters. A typical workflow starts at a Deployment,
follows its dependencies, and opens logs, a terminal, or a YAML diff without
losing the active cluster and namespace.

## Project status and direction

Use the [Kybernetra Roadmap GitHub Project](https://github.com/users/lnw9jv/projects/1)
for current status. Track each active work item in a repository issue grouped by
milestone. Update both the issue and the Project as work progresses.
The Project README preserves the original requirements, design decisions,
completion criteria, release blockers and verification steps. Its checklists
are historical. If you lack Project access, consult the
[repository milestones](https://github.com/lnw9jv/kybernetra/milestones)
and [decision records](docs/decisions/).

The app opens on a context selector. Demo contexts use synthetic discovery and
rows; contexts from `$KUBECONFIG` use kube-rs. Check the current tree and manifests
before assuming a feature, dependency, or build command exists. The workflows
below describe intended behavior. Implement only the slice requested.

- Prefer Rust and native UI. Keep ordinary workflows local to the desktop and
  Kubernetes API, without requiring a hosted backend or in-cluster agent.
- Use GPUI and GPUI Kit in the app crate. Use kube-rs and Tokio for
  cluster access, Tree-sitter for YAML highlighting and libghostty-vt for the
  terminal. All `unsafe` code stays in `terminal/`, around libghostty. Verify APIs, licenses, and build requirements
  against the actual versions before committing to them.
- macOS is the first test platform. Keep platform bindings outside the
  application core.

## Resource navigation

Use the same navigation state for the sidebar, resource table, topology links,
and command picker. Keep the active context visible. Scope cached data and
background work to the cluster that produced them. Cancel obsolete watches and
discard late results after a context change. Keep network I/O off the UI thread.

Treat command mode and live completion as one feature.

1. From a resource view, pressing `:` opens the picker. Leave printable keys
   alone when a terminal, editor, search field, or other text input has focus.
2. Filter suggestions locally on each keystroke. Populate the catalog from
   active-cluster API discovery, including custom resources, kind names,
   singular and plural resource names, and advertised short names. Show the
   API group for ambiguous matches. Avoid a network request per keystroke.
3. Use Up/Down to highlight, Enter or a click to navigate, and Escape to
   cancel. Highlighting alone must leave the current view intact.
4. For example, from Deployments in namespace `payments`, typing `:cm` and
   choosing ConfigMaps should open ConfigMaps in `payments` on the same
   cluster. Omit the namespace for cluster-scoped requests. Keep the previous
   namespace available when returning to namespaced resources.

`cmd-k` opens a menu of contexts, below the context in the sidebar or, in a log
or YAML view, in the title bar. Nothing connects or closes until another context
is chosen there.

A list is read in one namespace, in up to ten, or in all of them (`navigation::Scope`).
The field over the table, or `n` in the table or the panel, opens a menu of all
namespaces and each one, narrowed by typing. A click on a name, or Enter, shows it
alone. Its check box or Space ticks it and changes nothing until Enter or the button. It reads the namespaces only while it
is open. A cluster-scoped kind has no such field. When the namespaces cannot be
listed, and only then, a typed name is taken as it is. In Namespaces, a click on a
row or Enter returns to a namespaced table in that namespace. The scope outlives a
change of kind, Cmd-R and `r`, not a change of context. All namespaces are one
cluster-wide list and watch; its refusal says so and is never shown as an empty
table. Several are a watch each, which `cluster::watch_together` makes one table, first
shown when each has answered and then updated at most once per 100 ms. The banner
names those in trouble (`ListState::Partial`); a row missing from one of them never
means that its object is gone. With several or all, the table has a Namespace column, which outlasts Age and Ready in a
narrow window. Whatever acts on an object takes the namespace from its row, never
from the navigation.

`r` in the table, or the button over it, reads that list again on the same
connection (`Session::refresh_list`); Cmd-R reconnects. The rows stay until an answer
replaces them, and filters, sort, highlight, scroll and the panel stay. It does
nothing while a list is loading or being read again. Rows whose namespace is now
refused go at once, without waiting for the others, and stay gone. A list that
ends without an answer is `ListState::Ended`: "Not updating", with what was read
before.

The banner over rows that are not live says when their data last arrived
(`Session::received`), by namespace, in local time, with the date if not today's.
`kube::watch::stamped` takes the time in the backend, before `forward_latest`, where
an update may wait for a busy UI. A new count of Pods has none. Whatever drops the
rows drops their time. No timer: a quiet watch brings nothing, so this is not when it
was last connected. Tests of these texts use `common::now` and `MockCluster::set_clock`.

The start screen is shown only at launch. Its demo contexts come
first, so that a stray Enter reaches no real cluster.

`kybernetra::sections` groups the sidebar. API groups that Kubernetes does not
come with start collapsed. Going to a kind by any route opens its group.

Deployments, ReplicaSets, Pods and Nodes are watched as whole objects for ready and
status (`kube::status`), and reduced to a `Row` at once. Every other kind, Secrets
above all, is watched as the server prints it (`kube::table`), which gives the
columns of `kubectl get` and never the object. Ask for the table alone, so that a
server which cannot print refuses; then watch metadata only. A column that tells
time is right only when printed, so such a table is read again every minute.
`Row::extra` holds a kind's own columns, most important first: `table::layout` drops
those a narrow window has no room for. The Pods of a Node are counted every 30 s from
the server's table of all Pods (`kube::nodes`), never by reading whole Pods. A count
that is refused shows as a dash, not 0, and never hides that the nodes are stale.
A snapshot copies every row, so `kube::watch` batches ordinary changes at most
once per 100 ms. The first change after a quiet period and each completed list
are shown immediately. Flush pending changes before a watch fails or ends.
Use `KubeBackend::paced` for each watch. It spaces successive attempts to open
that watch at least one second apart, even if a proxy closes it immediately.

Search, filter and sort work on the rows already loaded and never ask the cluster.
`table_view::TableView` points into the full snapshot, which stays in `Session`:
whatever draws a row or acts on one goes through `Shell::table_view`. It follows
`Session::revision`, which goes up wherever `Session::list` is set. Topology, counts and
column widths use all rows, not the visible ones. Rows keep labels, and no annotations
(`docs/decisions/row-labels.md`). A row's element is named by `Row::key`, not its place,
or a click cut in two by an update opens another row. A column whose text would sort
wrongly, a time or a size, is not `Column::sortable`. Filters go with another kind,
scope or context, a sort with another kind or context; Cmd-R and `r` keep both.

## Look

`theme::Palette` has all colours. Only the window's edges are glass: what is read
or written sits on the opaque card. On glass, use text colours for text, never an
accent or state colour. Tell state by symbol and word, not colour alone, and use
the filled button only for the step that writes. `?` shows the keys of the view for
five seconds, over it and never moving it, and they fade; list only keys that work
there. Buttons show no key, only their tooltip does. Back, refresh and close are
icons alone; every other button has an icon and its words. A click that opens or
closes a view goes through `ui::once`: the second half of a double click would hit
what came up under it. List an icon the kit does
not bundle in `icons.rs`, or it is drawn as nothing. Where text is typed, `?` is text and the button in the title bar does it. Test changed colours with `app/tests/theme.rs`.

## Troubleshooting workflows

- **Topology** — Make related objects navigable. Use owner references and
  UIDs for ownership, selectors for matches, and explicit references for
  dependencies such as a Pod mounting a ConfigMap. Label the relationship
  and distinguish missing permissions from an empty result. Relationships
  are a snapshot read when opened, not a live view. An object links to what owns
  it from its own metadata, with no request; the owner may be of any namespaced
  kind in the catalog. A kind outside the topology kinds is read as metadata and
  Events only; a Pod is read as its whole object; a Deployment or ReplicaSet
  is read whole for its selector, desired count and own status, and lists what
  it owns, as before. A Deployment or ReplicaSet panel starts with Pod health:
  active Pods whose controller UID, group and kind match at both ownership steps
  (ReplicaSet to Deployment, Pod to ReplicaSet); links stay unchanged, so an
  owned Pod whose labels no longer match is still a link but is not counted. A
  Pod is ready only when its `Ready` condition is `True`; containers being ready
  is not enough. Terminating and finished Pods are named apart. Desired 0 is
  neutral; a Deployment whose own status is not `Good` is not called `Good`; a
  surge Pod that is not ready prevents `Good`. The Deployment lists ReplicaSets
  as metadata, then Pods by its selector; a ReplicaSet lists Pods as metadata
  for links, then whole Pods by its selector. An empty or invalid selector sends
  no Pod list. Refused, incomplete, timed-out, unparseable or changed reads
  show `Unknown` with the cause and keep links and Events; a changed read means
  a new active Pod that the earlier list cannot explain. Health uses the
  existing relationships deadline and adds no request per ReplicaSet. It is a
  snapshot, not live health, rollout progress or metrics, and other workload
  kinds are not summarized. A Service panel reads its endpoints from
  EndpointSlices in its namespace, labels linkable Pod targets and shows their
  addresses and readiness (`ready`, `not ready`, `readiness unknown`), keeps
  every other endpoint as a neutral note with its address and readiness
  (including when Pods are absent from discovery, identity is missing or invalid,
  or the target is not a Pod), reports missing name/UID alongside that note,
  says `No endpoints` when none are selected, and says so when the list is
  refused or unavailable; a ConfigMap panel still shows only where you came
  from and its owner. A Pod's PersistentVolumeClaims are read by name,
  including those no container mounts; a claim of an ephemeral volume links
  only if the Pod is its controller. Claims are read after Services, so a slow
  claim costs no other relationship. Why one is Pending is in the claim's own
  Events, never inferred. Other kinds do not open from their table. Events are part of the snapshot
  (`kybernetra::events`), read together with the relationships and matched by UID,
  for a static Pod by the one in its mirror annotation. Refused Events are said to be
  so and hide nothing else. An Event's message may quote a container: keep it out of
  logs, errors and Debug output. A printed cell may quote one too, so `Extra` leaves
  the text of cells out of Debug; do not test that a text is absent through `{rows:?}`.
  The conditions and container states of a Pod
  (`kybernetra::pod`) come from the same GET as its volumes and stand above the links.
  Their messages are `Quoted`, for the same reason. So are the values of a Pod's
  annotations, which may hold a secret: they belong to the details only, and that of
  last-applied-configuration is never kept. Images, resources, QoS class, Node and IP are
  from that GET too. The row's Node and IP go first only while its list is live and not
  being read again. Never cut a name of a resource or Node: two could become one. A
  state or an exit code that the server did not give is unknown, never 0; only a Pod
  without a node has containers that are "not started". Keys:
  - Table: Up/Down highlight; Enter or a click opens a Deployment,
    ReplicaSet, Pod, Service or ConfigMap.
  - Table: `/` searches: words are parts of a name or namespace, `key=value` is an
    exact label, and all must match. In the field letters, `:` and `?` are text; Enter
    goes to the table, Escape clears all filters, then leaves. Escape in the table
    clears them too. `r` reads the list again. `f` filters by status, Events by type, `s` sorts, as a click on a heading does, and
    `c` copies the name, namespace or UID of the highlighted row. Clearing a filter and
    opening a row take a key pressed anew (`Shell::key_repeats`), whatever it closed.
  - Details: Up/Down highlight a link; Enter or a click follows it; Escape
    goes Back (an open picker closes first) and highlights the link it came
    through; `r` refreshes; Page Up/Page Down scroll, as the arrows stop at
    the last link.
  - Tab and Shift-Tab move between the table and the details panel.
    Only the side that has the keys shows an accented highlight. `cmd-q` quits.
  - `cmd-w` in the table or the panel closes the panel, however long the trail.
    A held `cmd-w` that closed a terminal must not go on to close it.
  - Logs: `l` in a Pod's details. `f` follow or hold, `p` previous run, `c`
    container, `r` reopen, arrows/Page Up/Page Down/End scroll, Escape closes.
    The log view replaces the table and panel, and `:` does nothing in it.
- **YAML** — `y` on a table row or in the details opens a read-only view: `r`
  reads again, `v` shows a Secret's values, `e` starts a draft, Escape closes.
  Letter keys must stay text in a draft and in the editor's search field. Never
  put a Secret's text in Debug output or an error. In a draft, `cmd-enter`
  reviews it with a server-side dry run, Escape goes back a step, and leaving a
  changed draft takes the same key twice, released in between. For another
  context, that is choosing it twice in the menu. In a review that
  shows a change, `cmd-enter`, pressed anew, or the button applies it. Keep it so:
  only an approved draft of that object in that context is written, by
  `kube::manifest::apply` alone, with the `uid` and `resourceVersion` just read.
  An apply is sent once; only after a 409, with a new version and the same text
  on the object, is it sent again. An unclear answer is never taken for success
  or failure: read the object. Surface conflicts, preserve the draft, and never
  force ownership. Check numeric values only, leaving mapping keys and text
  such as `0o89` intact. Reject ambiguous unquoted values like `09` before
  dry run. Use `9` for a decimal number or `"09"` for text. Valid octal
  file modes such as `0644` remain numbers. Respect explicit `!!str 09` and
  `!!float 09` tags, including `!!float '09'`. Reject binary, octal and
  hex integers outside the JSON integer range. For `!!float` with a binary, octal or hex prefix,
  use that base and reject magnitudes of 2^53 or more before dry run.
- **Terminal and logs** — Identify the cluster, namespace, Pod, and container
  for each session. Never silently retarget an open session. Close streams
  and release resources when the session ends. A terminal opens with `t` in a
  Pod's details; `kube::exec` checks the Pod's UID before opening and before the
  first key. Closing leaves the shell running in the container, as `kubectl` does;
  say so rather than typing into it to end it. Every key goes to the container
  except Cmd keys: `cmd-c`, `cmd-v`, `cmd-up`/`cmd-down` to scroll, `cmd-w` to
  close. Closing and quitting warn even while connecting.
  `ctrl-d` and `exit` just close. Any other end keeps the screen and says why.
  Cmd-K and Cmd-R do nothing there.
  Each is a tab with its own connection (`cmd-1` Resources, `cmd-2` to `cmd-9`,
  `cmd-shift-[` and `]`), which nothing in Resources may touch. When one goes
  away, show Resources, never another terminal: a key still down would reach it.
  Send nothing before the session opens. Output may not reach the clipboard, and
  typed or printed text never goes to a log, error or Debug output. Draw each
  non-ASCII cell at its own column, or the text after it drifts.

## Safe development and verification

Before changing any file, create a branch for the task from an up-to-date `main`:
`git fetch origin && git switch -c <task-name> origin/main`. Never work or commit
directly on `main`. If the tree already has uncommitted changes that are not
yours, leave them out of your commits.

Use synthetic fixtures or mock Kubernetes responses by default. Do not use the
developer's current kubeconfig context implicitly for tests. Run live checks
only against an explicitly designated test cluster. Keep credentials, Secret
values, and terminal contents out of logs, snapshots, and commits.

On macOS, install full Xcode and select its developer directory. Run
`terminal/scripts/build-libghostty-vt.sh` once (needs Zig 0.17); without the
library under `target/`, or in `$GHOSTTY_VT_PREFIX`, nothing builds. From the
workspace root, run `env -u KUBECONFIG cargo run -p kybernetra-app` for the
offline demo. Use an English input source for `:cm`.

To browse a real cluster, point `KUBECONFIG` at a dedicated file for a
designated test cluster, for example
`KUBECONFIG="$TMPDIR/test.kubeconfig" cargo run -p kybernetra-app`. The app
reads only `$KUBECONFIG`, never `~/.kube/config`. It lists the contexts
without connecting and labels `current-context` without selecting it. It
connects only to the context you choose. Credential plugins are found on
the `PATH` the app inherits, so start it from a shell until it has a bundle. `cmd-k` switches context and
`cmd-r` reconnects the current one, reading the kubeconfig again: renewed
credentials are used, as is a changed namespace unless you picked one or all, but a context that another
kubeconfig file now defines, or that now points at another server or CA, as a recreated local cluster does,
or that changes its proxy or TLS settings, needs an app restart.

A cluster is told by `Backend::identity` (`docs/decisions/cluster-identity.md`),
never by the name of a context or cluster entry, nor by its URL. Treat
`Unclear` as read-only.

Whether a connection may write is asked of `settings::Store` (`docs/decisions/cluster-settings.md`) each time, never kept: another process may have changed it. Call it off the UI thread. Anything but `Writable` is read-only. Never overwrite a settings file that cannot be read, and raise its `version` with any new field.

The policy lives in `kybernetra_cluster::policy` (`Policy`, `describe`, `short`, `refusal`, `sentence`). `Backend::access` reads the identity once per connection (an `Unclear` answer is asked again); `dry_run` returns `Reviewed` with the `Revision` it began under, `apply` and `exec` take that revision. `manifest::send` and `exec::session` check before each PUT and before `client.connect` through `Policy::still`, which uses `Store::check`: the one rule, which refuses a context with no history yet (`UNRECORDED_TEXT`) and never records a visit or waits for the lock; `Store::access` records a first visit and then calls `check`. `KubeBackend` runs `access`, `production` and the five setting changes on `spawn_blocking`. `KubeBackend::with_identity` exists only under `test-support`, which the cluster crate turns on for its own tests alone; never name that feature in another manifest. The app keeps `Access`, checks it before every key and button, shows a short badge in view heads and the full sentence in the sidebar, never calls the store on the UI thread, and opens with `Store::unavailable()` when `state_dir()` fails. `Store.held` is the set of clusters this process holds read-only. `Store::hold_read_only` changes only that set: synchronous, memory only, safe on the UI thread; `Backend::hold_read_only` uses only the connection's cached `Known` identity and never waits for identity or network I/O. The app calls it synchronously on the second press, before any background work; only `Store::save_read_only` writes the file, on the blocking pool, and clears the hold on `Ok` or `UNSURE_TEXT`, leaving it on any other error. `Store::check` checks the hold before reading the file, again after reading, and again after `can_share_lock`, immediately before answering `Writable`; a held cluster whose file still says `Writable` is `Restricted(Unsaved)`, which says other windows and the next start do not know and offers `Save read-only`. `turn_read_only_off` refuses with `Unsaved` only while the file still says `Writable`, and clears the hold on `Ok(Writable)` or `Err(UNSURE_TEXT)`; the confirmations return `Unsaved` where they would answer `Writable` while held. `Policy::revoked` looks whenever this process turns read-only on and once a second, and `kube::exec::run` ends its session when it returns; `relay` asks `Policy::still` before each input frame, and `dry_run` asks it again after the answer. The app always asks twice before turning read-only on (`Save read-only` for an already-held change saves without asking); Escape, a context change, a revision change or another policy action clears the pending confirmation and its warning text. `Shell::set_access` is the one place an access goes; it withdraws a review (`YamlPane::access_changed`: `Asking` when access is not `Writable`, `Done` when its revision no longer matches) and `access_task` is the single owner of access reads, so a newer policy action cancels an older read. `Shell::set_access` clears the sidebar notice and the YAML view or draft policy message when the access changes and no review was withdrawn; `yaml_review` and `yaml_apply` set the access before showing a refusal; a terminal re-reads its own access for its badge when its tab is shown (`TerminalView::refresh_access` in `show_tab`), and its ended message uses the access in `ExecEnd::ReadOnly`; turning read-only off brings no approval back. `Asking` keeps only the draft; the backend's final `still` rejects an on/off during a dry run. While a draft is open the shell reads access once a second. The demo mock has no one-second timer: an idle demo terminal ends on its next key after another window changes the setting. Run `cargo test -p kybernetra-cluster --test read_only_processes -- --nocapture` for the two-process suite. The production mark is `production` in the cluster's entry (`clusters.json` version 2; version 1 is read without it); `Store::set_production` and `Backend::set_production` change only the mark and leave the revision alone, and `Backend::production` reads it; the app reads both with access, shows the mark in the sidebar and in the heads of YAML, logs, terminals and the container picker, and toggles it with `cmd-p` in the table and details only (a Cmd key like `cmd-l`; not in YAML, where Cmd-P is the familiar open-file key); the read-only build reads the mark but does not change it.

`cmd-l` in the table, details and YAML runs the one action the current access offers, and `?` lists it; it is a Cmd key rather than a letter so typing never changes the setting. Add to the checks `cargo clippy --workspace --all-targets --features read-only -- -D warnings` and `cargo test -p kybernetra-app --features read-only --test read_only`; the other tests need a writable store, which the read-only build never gives, so do not run them with it.

Run these checks from the workspace root as applicable.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

For dependency checks, use the commands in `.github/workflows/security.yml`.
CI checks advisories on macOS and Windows with the default policy. Only the
Linux check uses `.github/deny-linux.toml`. The default policy reports the
outstanding zbus 5 advisory on FreeBSD and the unfiltered graph.

Run the tests in a debug build. With `--release`, UI tests that need element
bounds are ignored, because GPUI records them only in debug builds. Mark a new
one that calls `debug_bounds`, directly or through a helper, the same way.

Tests that build a client use `HTTPS_PROXY`/`https_proxy` as the app does. With
a SOCKS proxy set they fail, so run
`env -u HTTPS_PROXY -u https_proxy cargo test --workspace`.

The timing marks of the performance baseline (`docs/decisions/performance-baseline.md`)
exist only with `--features baseline`. When you change `start_list`, `apply_catalog`,
`render_rows`, `Shell::search` or `kube::backend::rows_of`, run Clippy and the tests with it too, as CI
does. Never compare its times unless they come from release builds on one machine.

Add regression tests for changed behavior. For navigation, cover alias matching,
ambiguous custom resources, cancellation, focus handling, and stale results
after context switches. For writes, verify that cancellation and failed dry
runs send no apply request. Report which checks ran and any unverified native
or cluster behavior. Update these instructions when the actual workflow changes.
