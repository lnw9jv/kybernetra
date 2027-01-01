# Cluster client: kube-rs

Status: Adopt kube-rs and Tokio for read-only browsing (2026-12-19).
The mock and live checks below verified discovery, list/watch recovery,
and permission errors. Silent network loss remains a known limitation.

## Context

M2 needs real Kubernetes access: kubeconfig contexts, API discovery, and a
live watch. We evaluated kube-rs and Tokio against the project requirements
for API support, licensing and build compatibility.

## Evaluation

Measured on 2026-12-19 with `cargo metadata --format-version 1 --locked --offline`.

| Crate | Resolved | License | MSRV |
| --- | --- | --- | --- |
| kube, kube-client, kube-core, kube-runtime | 5.3.0 | Apache-2.0 | 1.95.0 |
| k8s-openapi | 0.29.0 | Apache-2.0 | n/a |
| tokio | 1.54.2 | MIT | 1.85 |
| tower-test (dev) | 0.4.0 | MIT | n/a |
| hyper (dev) | 1.13.1 | MIT | already in lock |
| hyper-util (dev) | 0.1.22 | MIT | already in lock |
| http-body-util (dev) | 0.1.5 | MIT | already in lock |

- **Version drift.** The manifest asks for `5.2.0`, which Cargo treats as
  `^5.2.0`, so it resolved to 5.3.0. The facts the plan relied on were read
  at the 5.2.0 tag and re-checked in the 5.3.0 source: the four discovery
  calls on `Client`, `Kubeconfig::from_env`/`from_yaml`, and the exec
  credential plugin running through `std::process::Command::output()`.
- **MSRV.** 1.95.0 is at most the pinned toolchain, 1.100.1.
- **Licenses.** All 67 packages that the cluster crate adds (those in its
  normal dependency tree but not in the app's) are MIT, Apache-2.0, ISC, or
  BSD-3-Clause, alone or as an `OR`/`AND` of those. No license needed a
  decision. Other licenses in `Cargo.lock` come from GPUI's own tree.
- **Size.** `cargo tree -e normal -p kybernetra-cluster` lists 151 packages,
  67 of them not in the app's 385. The core crate still has none.
- **Build time.** A clean `cargo build -p kybernetra-cluster` in a fresh
  target directory took 17 s wall, 88 s CPU (dev profile, 10-core Apple
  silicon laptop).
- **TLS.** `rustls-tls` with `ring`. No OpenSSL, so no system library is
  needed to build.

## Rules this decision fixes

- **Kubeconfig source.** Contexts come only from the file or files named by
  `$KUBECONFIG`. The app splits the path list, skips empty and missing paths,
  reads each existing file with `Kubeconfig::read_from`, and merges them in
  order. If all named paths are missing, loading fails. `~/.kube/config` is never read, so
  the app cannot connect to a cluster the developer did not name. With
  `$KUBECONFIG` unset the app is offline and shows only the demo contexts.
  The context list is read at startup; every connect reads the files again, so
  renewed credentials and a moved namespace are used
  (`a_connect_reports_the_namespace_the_file_names_now`). A context that by
  then names another cluster, or whose cluster entry has another server, CA,
  TLS server name, TLS verification setting or proxy URL, is refused until a
  restart (`every_connect_reads_the_files_again`); recreating a local cluster
  does that. A context that another kubeconfig file now defines is refused
  until a restart (`a_changed_context_origin_requires_restart`). A CA file
  rewritten in place is not noticed.
- **No implicit connection.** A context is connected only after the user picks
  it. `current-context` is labelled, never preselected.
- **Failure text.** Shown text is built from fixed strings, details
  Kybernetra chose, the HTTP status code, a plain `Status.reason`, and an
  `io::ErrorKind` name. kube's error `Display` and plugin output are never shown
  or logged. Nor is `Status.message`, with one exception: when the server refuses
  a YAML draft, up to 2048 bytes of it are shown. For a Secret, only known field
  names and reasons, or fixed text, are shown instead (`refusal` in
  `cluster/src/kube/manifest.rs`).
- **Exec plugins never prompt.** `connect` sets every exec credential plugin
  that can run without a user to `interactiveMode: Never`, whatever the
  kubeconfig says. In any other mode
  kube hands the plugin this process's stdin and stderr, so its output could
  reach a terminal or a log. A plugin that needs a prompt (a device-code login)
  therefore fails as `Unauthorized`; sign in with the plugin's own tool first
  (test: `a_plugin_is_never_told_it_may_prompt_or_share_stderr`). A plugin
  that declares `Always` is refused before it starts, as Kubernetes asks of a
  caller without a terminal (`an_always_interactive_plugin_is_refused_without_running`).

## Timeouts and retries

kube sets no read timeout by default, so every discovery request gets its own
limit. `/api`, `/api/v1` and `/apis` have 30 s, because kube refreshes a token
with under 60 s left inside the request and a plugin gets 30 s
(`required_listings_wait_for_a_slow_token_refresh`). Each group request has
10 s (`REQUEST_TIMEOUT`); a plugin that keeps returning near-expiry tokens
slower than that leaves the groups skipped. A group that exceeds it is skipped and
counted (`Skipped`: access denied, unavailable) and at most 12 group requests run
at once (a flood would be throttled and lose its budget), and the table says so
(`catalog_note`) so a missing kind is not taken for an absent one;
a timeout on `/api`, `/api/v1`, or `/apis` fails the discovery with
"request timed out". The shared client config is not given a read timeout,
because watches hold long reads.

kube 5.3.0 also enables `config.default_retry = true` by default, which
silently retries HTTP 429, 503, and 504 up to 15 times (exponential backoff
up to 1000 s) inside the client layer before `watcher` sees an error. The
shared client therefore sets `config.default_retry = false` in
`cluster/src/kube/backend.rs::build`: `restarting` reports a 503
immediately for the stale banner, then starts a fresh list after a delay.
Because disabling `default_retry` also removes automatic retries from
discovery (where a group failure is skipped) and from the topology reads,
`cluster/src/kube/discovery.rs::retried` adds bounded retries (up to 2 retries
for 429/503/504, 50 ms base backoff, honoring
`status.details.retryAfterSeconds` when present) inside each request's own
deadline. A 429 without it waits at least 1 s: kube drops the `Retry-After`
header, and a plain-text body carries no details.

## Proxies

kube reads `HTTPS_PROXY`/`https_proxy` and the kubeconfig `proxy-url`. Built
without a proxy feature, `Client::try_from` fails with `ProxyProtocolDisabled`
whenever one is set, so a user behind a proxy could not connect at all. The
`http-proxy` feature is therefore enabled; it adds only an `ipnet` edge
(already in the lock) and `hyper-util/client-proxy`. `socks5` is not enabled,
so a SOCKS proxy URL is refused as an unsupported proxy. Nothing is sent while
the client is built, so apart from a failed credential plugin its errors are
configuration errors, not network ones
(`an_entry_no_client_can_be_built_from_is_not_a_network_error`). The synthetic-plugin
tests passed or failed with the proxy variables of the machine running them
until this was fixed, which is how it was found.

kube 5.3.0 does not exempt loopback addresses from the proxy. A user who sets
`HTTPS_PROXY` must also set `NO_PROXY` for a local cluster (kind, minikube),
or its API server is sent to the proxy and shows as a network error.

## Cancellation and shutdown

- Dropping a discovery or a watch aborts its Tokio task and returns
  `active_requests()` to 0 (tests: `dropping_discovery_aborts_request`,
  `dropping_stream_stops_the_task`).
- An exec credential plugin runs inside `Client::try_from` with blocking
  `std::process`. `connect` runs it on the blocking pool, so it never holds a
  worker (`cancelled_connect_with_slow_plugin_is_discarded_and_runtime_stays_free`).
  On Unix, the connect task owns an empty file and passes ownership to
  the backend on success. Dropping the owner unlinks the file. A fixed
  `/bin/bash -p` script checks before launch and every 50 ms while running.
  A missing file stops the plugin job and children in its process group,
  even if the wrapper was suspended during cancellation. So does a plugin that
  has run for 30 s, which bounds a token refresh that hangs. Detached processes
  can survive. kube 5.3.0 runs the plugin three times, one after another, to
  build a client (for the token, the client certificate and the expiry), and a
  fourth time for the TLS of an `https` proxy, so a connect has 120 s in all
  (`building_a_client_runs_the_plugin_three_times_and_four_behind_an_https_proxy`).
  Only the token run's failure ends the connect. A plugin that hangs is reported
  as a timeout after about 30 s, or 60 s behind an `https` proxy. This requires Bash and fractional `/bin/sleep` on Unix.
  To avoid temporary directory cleanup, the file lives under
  `~/Library/Application Support/kybernetra/plugins` on macOS or
  `$XDG_STATE_HOME/kybernetra/plugins` (default `~/.local/state/kybernetra/plugins`)
  on other Unix systems. The directory must be writable. An abrupt process
  exit can leave an empty file behind. Quitting removes the live files first
  (`shutting_down_removes_the_marker_of_a_live_plugin_session`).
  The plugin command is looked up on the `PATH` the app inherits; a GUI
  launch without a login shell may not find Homebrew or `~/.local` tools, and
  the context then fails with the fixed authentication text. Start the app
  from a shell until it has a bundle that sets `PATH`.
  Other platforms discard late results only. kube still supplies exec info,
  reads credentials and refreshes them. Plugin arguments are passed literally
  and no credentials are written to the directory.
- `Io::shutdown` and `Drop for Io` use `shutdown_background()`, so quitting
  does not wait for such a plugin (`io_shutdown_does_not_wait_for_running_plugin`,
  `dropping_io_does_not_wait_either`).
- Deployments, ReplicaSets, Pods and Nodes are watched as whole objects for ready
  and status, and reduced to a `Row` at once. Every other kind, Secrets above
  all, is listed and watched as the table the server prints: metadata and the
  printed cells, never the whole object. If the server cannot print, only
  metadata is watched.
- A legacy `auth-provider` with `cmd-path` is refused before it runs
  (`a_cmd_path_auth_provider_is_refused_without_running`): kube starts it with
  no way to wrap or stop it, and kubectl dropped it in 1.26.
- A watch that hits a transient error is dropped and started again after a wait
  (1 s, doubling to 30 s; a first 410 starts at once, whether it answers the
  list, the watch request, or arrives on the stream). kube-runtime would resume
  from its last resource version and emit nothing, so a quiet namespace would
  show "reconnecting" for good; the fresh list ends in a snapshot that clears
  the banner (`a_watch_that_failed_lists_again_so_the_banner_can_clear`).
  The wait goes back to 1 s only after a watch delivered an event or ran for
  10 s, so a server that refuses only the watch is not listed every second.
- A credential refresh that fails keeps the last rows under the banner and is
  tried again with the same backoff. After 12 failures in a row, about 3.5
  minutes, the watch ends as `Unauthorized`
  (`credential_refresh_that_keeps_failing_ends_as_unauthorized`).
- kube 5.3.0 refreshes a plugin's token but not its client certificate, and
  leaves `Client::valid_until` to the caller. After that time a lost connection
  is reported as an authentication failure that asks for a reconnect, instead of
  being retried with the old certificate
  (`a_lost_connection_after_the_certificate_expired_asks_to_reconnect`). A
  plugin that gives no `expirationTimestamp` is not noticed.
- A list that makes no progress for 40 s is dropped, shown as "request timed
  out" and started again. The watch after it has kube-runtime's idle limit.
- A 403 on the watch after a good list keeps the rows and says live updates
  are off; a 403 on the list shows only the refusal.
- The topology source read has up to 30 s, because an expired token is
  refreshed inside it (`the_source_read_waits_for_a_token_refresh`). The
  requests for its links then have up to 10 s each within one shared 30 s
  deadline. A source timeout fails the read. After the source identity is verified,
  a timeout keeps completed links and pages and marks unfinished branches
  incomplete (`overall_deadline_preserves_completed_mounts`,
  `deadline_mid_list_keeps_earlier_pages`).
- Watch updates pass through a capacity-1 channel that keeps only the latest
  update, and a terminal failure is never dropped.

## Known limit: a silently dead network

kube 5.3.0 sets no read timeout and no TCP keepalive. A connection that dies
without a reset (Wi-Fi drops, a VPN switches) leaves a watch waiting until
kube-runtime's own idle limit, the server's watch timeout plus 5 s (295 s by
default), drops the stream and watches again. Until then there is no
`Disconnected` and the rows look live; after it, the banner appears only if
that new request fails. A reset (`docker stop`, a restarted API server) is
detected at once. A shorter `watcher::Config::timeout` in `watch_config` would
shorten the stale period at the cost of more requests. Task 7's live check
uses a reset, so it will not show this.

A stream that ends without a word after it has answered still leaves the table
"Live": only one that never answered, or was down, is said to have stopped.

## Last data is not last connected

A banner over old rows says when their data arrived: a list, or a change to it. A quiet
watch brings nothing, so after a quiet hour the time is an hour old, though the
connection was fine until a moment ago. The server's bookmarks could tell more, but
`watcher` does not pass them on. A change is stamped with the snapshot that shows it, up
to 100 ms after it came. Without a timer, the date of a time that became yesterday's
appears with the next repaint after midnight.

## Known limit: a refresh of Nodes counts the Pods anew

`r` on Nodes opens a new watch, and `with_pod_counts` starts without counts. Until
the Pods are counted again the Pods column shows a dash, and a sort by it falls back
to the order of the list, as after Cmd-R. The last counts could be kept in
`KubeBackend` to seed the next watch.

## Verification status

- Step 3 passed on macOS with the offline demo backend.
- Step 4A passed — real kube-rs client against the loopback HTTP fixture
  (`cluster/tests/kube_http.rs`, isolated child processes with proxy env
  scrubbed and parent-owned temp directories): zero requests before selection,
  core/group/CRD discovery and cluster-scoped `/api/v1/nodes`, watch add/delete
  for `m2-probe`, HTTP 503 disconnect/stale retention and automatic recovery,
  empty lists, 401 retry, 403 forbidden, held `GET /api` cancellation before
  the client discovery timeout, and timeout cleanup. Deterministic A → B → A
  stale catalog/row regressions pass in `tests/session.rs`, and discovery
  retry tests pass in `cluster/tests/kube_discovery.rs`.
- Step 4B passed across two native runs with the local HTTP fixture.
  The earlier run verified offline recovery on A's ConfigMaps. Three 503s
  left `baseline` visible with a stale banner. After adding `m2-probe` while
  offline and going online, both rows appeared, the banner cleared and one
  watch resumed in about eight seconds without Cmd-R.
- On 2026-12-19 the rebuilt app ran via Cargo with only the fixture
  kubeconfig and proxies disabled. Foreground keys via cua-driver with
  English input opened the picker. Both demos and four fixture contexts
  appeared with staging highlighted and zero requests across all contexts.
  On A, `:pods` and `:cm` stayed in payments. With one ConfigMaps watch,
  `m2-probe` appeared on add and disappeared on delete without refresh.
- Cmd-K switched contexts. Unauthorized showed authentication failure.
  After `auth-ok`, Cmd-R restored discovery and `:pods` showed `auth-probe`.
  Forbidden denied listing pods in default. B's `:cm` was empty in orders.
- Hold #1 was active at 1116 ms. Cmd-K cancelled A at 1499 ms and B's
  first GET /api arrived at 1843 ms, both relative to A's GET /api.
  B's `:pods` showed only `orders-api` in orders. Release found no active
  request. Typing `:sw` without confirming gave no match on B and matched
  `slowwidgets` back on A. Request totals stayed at 14 on B and 15 on A
  during their respective inputs, each with one active watch. Closing
  the window exited the app with code 0 and left zero watches on every
  context. Fixture quit removed the temporary kubeconfig.
- Step 4C passed on 2026-12-19 using kind v0.33.0, Kubernetes v1.37.0
  and rootless Podman on macOS. The dedicated kubeconfig initially listed
  only `kind-kyb-m2` with a loopback HTTPS endpoint. The selector showed
  both demos and the kind context. A preselection socket check found no
  TCP connection from the app.
- In default, `:pods` was empty and `:cm` listed `kube-root-ca.crt`.
  Creating and deleting `m2-probe` updated the window without refresh.
  Stopping the control plane produced an UnexpectedEof disconnect banner
  with the old row retained. After restart the app briefly reported HTTP
  410 Expired, then recovered automatically. A second create/delete cycle
  confirmed that the watch resumed. (A 410 answering the watch request itself
  now relists silently; not rechecked against a live cluster.)
- After relaunch, `kyb-noread` used a service account with no added grants.
  Discovery succeeded and `:pods` showed "Access denied: cannot list pods in
  default". The app was closed, the cluster deleted and the temporary
  kubeconfig and token removed.

## Topology reads (M3.1, 2026-12-19)

Checked against the locked sources: kube, kube-client and kube-core 5.3.0,
and k8s-openapi 0.29.0. No dependency, license or build change; the JSON value
type comes from `k8s_openapi::serde_json`, which the crate already depends on.

- **Reads.** `Api<DynamicObject>` is built per request from the session's
  discovery `Resource` (group, version, kind, plural), never from a short name.
  `get_opt` / `get_metadata_opt` map a 404 to `None`. `list_metadata` and
  `get_metadata_opt` send the `PartialObjectMetadata` Accept header, so
  ReplicaSet, Pod and ConfigMap link lists carry no spec, data or env values.
  Only the source Pod (volumes and mounts), the source Deployment or ReplicaSet
  (selector, desired replicas and own status), the Service list (selectors)
  and the workload health Pod list are read in full, and only those fields are
  kept.
- **Paging.** `ListParams::limit(500)` plus `continue_token`, following
  `ListMeta.continue_` until it is empty. A failed later page keeps the pages
  already read and marks the branch `Transient`/`Forbidden`. A server that
  keeps offering a continuation stops after 200 pages.
- **Status mapping.** Reuses `classify`: 401 ends the whole request as
  `Unauthorized` for the session's auth path; 403 is a branch `Forbidden`;
  a missing named ConfigMap is `MissingTarget`, or `MissingOptional` when
  every reference to it is `optional`; 404 on a list is
  `UnavailableKind`; anything else, including a 10 s timeout, is `Transient`.
  Status messages and error text are never kept. ConfigMaps are read by name
  and RBAC can name single objects, so a 403 on one marks only that name
  `Forbidden` and the next is still read; a `Transient` outage stops the rest.
- **Cancellation.** The request runs on the Tokio runtime behind
  `AbortOnDrop`; dropping the future aborts the worker and releases the
  `active_requests` count.
- **Owner references.** An owner reference carries UID, group (the part of
  `apiVersion` before `/`), kind and name. `OwnedBy` matches all four against
  the object's own owner references and becomes a branch without a request; a
  link is made only for a namespaced kind in the catalog whose name is a DNS
  subdomain (`is_subdomain`), since the name goes into a URL unencoded. `Owns`
  matches a child's owner reference by UID, group and kind, as before. The
  owner is not read to check it first: following compares its UID, so a
  deleted owner says Missing, a recreated one Replaced and a refused one
  Access denied, without a request or permission per panel.
  A source of any namespaced kind in the catalog is read: a Pod, Deployment or
  ReplicaSet as its whole object, everything else as `PartialObjectMetadata`
  plus Events, so a Secret owner is never read. A Deployment or ReplicaSet
  lists what it owns, as before, and adds workload health below; a kind outside
  the topology kinds has no relationships of its own.
  Service selectors must be non-empty and every pair must match the Pod's
  labels. Direct and projected ConfigMap volumes are followed.
- **Service endpoints.** A Service source lists EndpointSlices in its namespace
  from the catalog's `discovery.k8s.io` `EndpointSlice` resource (any served
  version) with `labelSelector=kubernetes.io/service-name=<service>`, reading
  full objects and projecting only addresses, `conditions.ready` and `targetRef`.
  No Pods are read for this branch, and a missing EndpointSlice kind is
  `UnavailableKind` with no request. `targetRef` identity is validated from raw
  values; `clean` is used only for display. An absent or empty `apiVersion`, or
  `"v1"`, is accepted for a Pod target because the EndpointSlice controller omits
  it; other values such as `/v1` or `apps/v1` never become a link or core group.
  A `targetRef` field present with a non-string value marks the target malformed:
  it stays a neutral note and is never linked, even when fallback values would
  otherwise match. A link needs the same namespace, a valid DNS-subdomain name
  and a UID. Pod
  endpoints in several slices merge by namespace, name and UID, with sorted
  addresses; readiness is `ready` or `not ready` only when every endpoint agrees
  and `readiness unknown` otherwise (also when `conditions.ready` is absent).
  Missing Pod name/UID keeps the address/readiness as a neutral note and also
  reports `MissingName`/`MissingUid`; other endpoints (non-Pod, another namespace,
  invalid name or `apiVersion`, or any endpoint when Pods are absent from
  discovery) stay neutral notes only. An EndpointSlice whose `endpoints` field
  is present but not a list is reported as incomplete while endpoints from other
  slices are kept; an absent or null `endpoints` is empty. An empty branch says
  `No endpoints`; refused or failed lists report their issue and never
  `No endpoints`. Pod → Service `SelectedBy` still uses Service selectors.
- **Volume claims.** A Pod's PersistentVolumeClaims are read by name,
  including claims no container mounts, one GET per distinct valid DNS-subdomain
  name with the existing retry policy. Metadata alone has no phase, so each
  claim is read in full and reduced at once to identity, labels, owners, the
  controller UID and state; annotations and the rest are dropped. `status.phase`
  is kept, or `Terminating` when `metadata.deletionTimestamp` is set; absent is
  unknown. A 403 is that name's alone, as for ConfigMaps. An ephemeral volume's
  claim links only when it is in the Pod's namespace and its `controller: true`
  owner reference has the Pod's UID, as Kubernetes decides it; otherwise it is
  a `NotOwned` conflict. Claims are read after Services because they share the
  same deadline.
- **Workload health.** A Deployment source is read whole, then its ReplicaSets
  as metadata for the links and its Pods whole by `spec.selector`; a ReplicaSet
  source is read whole, then its Pods as metadata for the links and its Pods
  whole by `spec.selector`. There is never a Pod list per ReplicaSet. The
  selector must have at least one label or expression, `In` and `NotIn` must
  have values, and unknown operators are refused; otherwise no Pod list is sent
  and health is `Unknown` (`Incomplete`). Only a Pod whose `Ready` condition is
  `True` is ready; absent or `Unknown` is not ready. Status word and level come
  from the Pod's row (`Running` becomes `Not ready`, or `Readiness unknown`
  without a known condition), and a non-ready Pod is never `Good`. Only active
  Pods count; terminating and `Succeeded`/`Failed` Pods are named apart.
  Ownership is exact by controller UID, group and kind at both steps
  (ReplicaSet to Deployment, Pod to ReplicaSet); links keep their existing
  rules, so an owned Pod whose labels no longer match stays a link but is not
  counted. A Deployment's ReplicaSets list must succeed completely before Pods
  are listed; a ReplicaSet's Pod metadata list must succeed completely before
  its health list. Refused, partial, timed-out or unparseable reads become
  `Unknown` with the cause and keep links and Events; a 401 ends the whole read,
  and refused Events do not affect health. A changed read is `Unknown` with
  `Changed` when a health-list active Pod's controller is an `apps` ReplicaSet
  that the Deployment's earlier list did not contain, or when a ReplicaSet's
  health-list active Pod is controlled by it but its UID was not in the earlier
  Pod list. Foreign controllers (Job, StatefulSet, another API group or none)
  are ignored, a listed ReplicaSet the Deployment does not control is ignored,
  and a new terminating Pod or an earlier Pod missing from the health list does
  not make the read changed. Health shares the existing relationships deadline
  and Events read; it starts no deadline of its own. The UI summarizes desired
  0 as neutral, never calls a Deployment `Good` when its own status is not
  `Good`, prevents a non-ready surge Pod from being `Good`, and shows the
  Deployment's own status when it is not `Good`. This is a snapshot, not live
  health, rollout progress, metrics or other workload kinds.

- **Object identity.** A row without a UID uses namespace/name only for table
  display. An Apply replaces the previous row at the same namespace and name
  even if its key changes. Delete matches only the event key so an old UID
  cannot delete a replacement. Rows without a name or UID cannot open details.
  Missing names or UIDs on a detail read invalidate the source or leave the
  affected branch incomplete. A different verified UID means replacement.

## Pod logs (2026-12-22)

Read through `Api<Pod>::log_stream` with `tailLines=1000`, following unless the
previous run was asked for. Only `get` on `pods` and `pods/log` is used.

- **Identity.** Kubernetes serves a log by Pod name. The Pod's UID is checked
  before the stream opens and again before any line is passed on, so a Pod
  recreated under the same name is refused
  (`a_pod_replaced_during_the_open_sends_no_lines`).
- **End of stream.** The kubelet ends a followed stream before it reports why,
  so the Pod is read again, up to 5 times a second apart, until it says gone,
  replaced, restarted or stopped. A container still running after that had its
  stream cut, and the view says so (`the_end_waits_for_the_status_to_catch_up`).
- **Removed runs.** A kubelet that no longer has a run can answer with success
  and `unable to retrieve container logs for <runtime>://<id>`, without a newline.
  Exactly that is reported as not kept, not shown as a line
  (`a_run_the_node_removed_is_not_shown_as_its_log`); anything more is the
  container's own (`a_container_line_that_only_starts_with_those_words_is_shown`).
- **Unscheduled Pods.** A Pod without `nodeName` gets an empty log with a
  success status (read in the Kubernetes source), so the view says it is not
  scheduled instead of opening one (`an_unscheduled_pod_says_so`).
- **No deadline on a followed open.** The kubelet flushes no headers before the
  first byte of log, so a quiet container answers nothing until it prints
  (`a_quiet_container_is_waited_for`; seen on a real cluster below). Pod reads keep
  30 s, and so does each wait for more of a previous run, which is all there
  already (`a_previous_run_that_stalls_ends_and_keeps_what_came`).
- **Bounds.** A line that passes 16 KiB is sent at once, cut, and the rest
  discarded to the newline, so a stream without newlines cannot grow memory or
  stay unseen. The buffer
  keeps at most 10,000 lines and 8 MiB.
- **Sideways scrolling.** Its reach is the measured width of the widest line
  drawn so far, not a guess from character codes, which once left line ends
  unreachable (`the_end_of_the_widest_line_is_reached_whatever_the_script`).
- **Cancellation.** Every await is raced against the receiver closing, so
  closing the view ends the request even while the container is silent
  (`dropping_the_receiver_closes_a_silent_stream`).
- **No idle timeout.** A followed stream on a silently dead network looks like a
  quiet container.
- **Verified** on 2026-12-22 against the local HTTP fixture, in
  `logs_stream_from_the_topology_pod_and_refuse_a_recreated_one` and by hand in
  the app: lines arrived while following, the previous run showed its crash
  line, `r` after the Pod was recreated showed Replaced, and Escape left no open
  log stream.
- **Real cluster.** Run on 2026-12-22 against Kubernetes v1.37.4 (kubeadm,
  containerd, one node, a disposable Lima VM): a first line after 71 s and a
  7-minute silence, crashes ending as stopped or restarted, a kubelet restart
  ending as still running, Pending, ImagePullBackOff, denied `pods/log`,
  replaced Pods, a removed previous run, a line without a newline, and a flood
  of about 70,000 lines a second. Not tried: cloud credential plugins, several
  nodes, and a network that drops without closing the connection.

## Release check (2026-12-22)

M3's check, on Kubernetes v1.37.4 in a disposable Lima VM, with the app built
from a checkout of the staged files alone and a service account that held only
the Role in the README. The API server's audit log recorded that account.

- From a crash-looping Deployment through its ReplicaSet and Pod to the mounted
  ConfigMap, then the container's error, in the current log while it was down
  and in the previous run once it was up again.
- 103 requests: 86 `get`, 11 `list`, 6 `watch`, all answered 200. No other verb,
  and no exec, attach, port-forward or Secret request.
- Nothing was sent before a context was chosen. Cmd-K during a followed log
  closed every connection within 2 s, and the server had no request left open.
- With the container down, the node had already removed the run before it, and
  `kubectl logs -p` failed the same way.

## Release check (2026-12-28)

M4's check, and M5.1's check of namespace navigation, at `457e68c` in a debug
build on macOS 27.3.1 (26C91). The cluster was Kubernetes v1.37.0 in a
disposable kind 0.33.0 cluster (rootless Podman). The API server's audit log
recorded the app's service account. It was bound to `cluster-admin`, so RBAC was
not what kept it from writing, except in the two access cases below, where it was
bound to `view`.

M4, rejected and approved edits of a test ConfigMap:

- The mock request traces in `cluster/tests/kube_dry_run.rs` and
  `app/tests/yaml_draft_ui.rs` passed with the whole workspace (837 tests).
- A discarded draft and a discarded review, after its dry run, stored nothing.
- Invalid YAML, which was not sent, a dry run refused as invalid, one refused for
  access, a competing edit and a replaced object stored nothing either. Each kept
  the draft and said why.
- Access removed between review and Apply: one update, answered 403, not sent
  again. The draft was kept.
- An approved edit: one dry run, then one update. Only that ConfigMap's
  `resourceVersion` and value changed, and `r` showed the stored value.
- In all, the app sent 9 updates: 7 dry runs, the refused one and the approved
  one. No other write, no subresource and no Secret request.

M5.1, namespace navigation:

- Nothing was sent before a context was chosen.
- Picker rows keep their height, also in a small window, and `:cm` opened
  ConfigMaps in the current namespace.
- Known limit: with a Thai keyboard layout `:` opened the picker, but the `c` and
  `m` keys typed Thai letters there, so the driver put the text `cm` in. `:cm`
  needs an English input source, as `AGENTS.md` says.
- The sidebar showed the namespace. Choosing one in Namespaces returned to the
  kind it was chosen from, and Cmd-R kept it over the kubeconfig's. Without a
  choice, Cmd-R took up a changed kubeconfig namespace. Another context started
  in its own.
- A five-digit age (`20089d`) stayed on one line, in a full and a small window.
  A test relay backdated `creationTimestamp` to get it.

Not tried: applying with `cmd-enter` in the native app, as the driver could not
release Cmd between presses (the button was used, and tests cover the key), and
the service account limited to the README's Role.

## Release check (2027-01-01)

M7's check at `94f8ff4` in a debug build on macOS 27.3.1 (26C91). The cluster
was Kubernetes v1.37.0 in a disposable kind 0.33.0 cluster (rootless Podman
6.2.1, kubectl v1.38.0), one namespace with synthetic workloads only. The app
ran from the merged `main` with service accounts limited to the Role in the
README or that Role minus one kind; the admin kubeconfig was used only by
`kubectl`.

- **Causes.** CrashLoopBackOff, ImagePullBackOff, OOMKilled (last stopped, exit
  code 137, with the 16Mi limit), Pending for Insufficient cpu (requested cpu
  64), a claim with an unknown storage class (the Pod's claim link opened the
  PVC, whose Events said `storageclass.storage.k8s.io "no-such-storage-class"
  not found`), a Pod naming a missing claim (`Missing: missing-claim was not
  found` and FailedScheduling), and a bound volume that does not mount
  (RunContainerError from runc mounting the bound PVC at `/`) were each found
  without leaving the app.
- **Health.** Deployment health was compared with `kubectl get ... -o json` at
  every step. A rollout went from failing (`0 of 2 Pods ready`, `2 Error`,
  `Deployment: Unavailable`; and `0 of 2 Pods ready`, `2 Not ready`,
  `Deployment: Updating`) through mixed (`2 of 3 Pods ready, 2 desired`,
  `1 Not ready`, `Not counted: 2 Terminating`, `Deployment: Updating`) to ready
  (`2 of 2 Pods ready`, `Not counted: 4 Terminating`, `Available`). A readiness
  gate kept a Deployment at `0 of 1 Pods ready` and `1 Not ready` with the
  container ready and `Ready=False (ReadinessGatesNotReady)`; after patching
  `example.com/ready=True` with `kubectl patch --subresource=status` it showed
  `1 of 1 Pods ready` and `Available`. Scaling to 0 showed `Scaled to 0` with
  `Not counted: 2 Terminating`, and a deleted Pod stayed `Not counted: 1
  Terminating` while its replacement was ready.
- **Refusals.** Without Pods, health was `Unknown: Pods may not be read`; without
  ReplicaSets, `Unknown: ReplicaSets may not be read` and the Owns branch said
  `Access denied`. Both kept the links and Events that could be read. Without
  Events, health and links stayed and Events said `Access denied: cannot list
  events`.
- **Events.** With only `list` on `events`, the Events table listed them but
  showed `Live updates are off (access denied: cannot watch events in
  payments)`. With `watch` added, a new Warning Event of another object appeared
  without `r`, and the Normal filter showed 151 of 178 and hid it. The README
  now says the Events table needs `watch` on `events` to stay live.
- **Services.** One Service showed its ready Pod as `ready` and its unready Pod
  as `not ready`, with addresses; one selecting no Pod said `No endpoints`;
  without EndpointSlice access a Service said `Access denied: cannot list these
  objects`, apart from `No endpoints`.

Not tried: several nodes, other workload kinds, live health or rollout progress,
and the YAML, terminal and log views on this cluster. The Podman machine was
started for the check and stopped afterwards; the kind node image remains.
