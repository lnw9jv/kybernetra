# Kybernetra

A native, keyboard-first desktop app for exploring and troubleshooting Kubernetes clusters.

Kybernetra aims to keep your cluster and namespace in view as you move from a
Deployment to its Pods, inspect container logs, and review configuration changes.
The app runs locally and talks directly to the Kubernetes API, without
requiring a hosted backend or an in-cluster agent.

## Run the macOS prototype

Tested on macOS 27.3.1 (Apple silicon) with Xcode 27.3. Install full Xcode,
select its developer directory and install Rust with rustup, which picks the
version in `rust-toolchain.toml`. There is no packaged app yet.

The terminal uses libghostty-vt, which has to be built once. This takes
[Zig 0.17](https://ziglang.org/download/), the network and a few minutes, and
puts it under `target/`, so `cargo clean` removes it:

```sh
terminal/scripts/build-libghostty-vt.sh
```

From the repository root, start the offline demo with:

```sh
env -u KUBECONFIG cargo run --locked -p kybernetra-app
```

To browse a test cluster, use a dedicated, trusted kubeconfig:

```sh
KUBECONFIG=/path/to/test.kubeconfig cargo run --locked -p kybernetra-app
```

The app lists contexts and connects when you choose one. It never loads
`~/.kube/config` implicitly. Press Cmd-K, or click the context in the sidebar,
to switch to another one. Nothing changes until you choose it, and open terminals
stay connected. Press Cmd-R to retry, or `r` in the table to read only that list
again on the same connection. Cmd-R reads the kubeconfig again, but if
another kubeconfig file now defines the context, or the context now points at another server or CA,
as a recreated local cluster does, or its proxy or TLS settings changed, restart the app. Tab and Shift-Tab move between the list and
the details panel; only the side that has the keys shows an accented
highlight. Escape in the panel goes back one step and Cmd-W closes it. Cmd-Q quits.
Press `?` (Shift-/) to see the keys that work where you are; they fade after five
seconds, or at once when you press it again. In a terminal or where you type text,
click the `?` in the title bar instead. Pointing at a button tells its key too. Click a heading in the sidebar to open or close its group; custom resources start
closed. Deployments, ReplicaSets and Pods show how many replicas or containers are
ready and what is wrong. Lists update as resources change. If a
disconnect is detected, the last known rows stay visible while the app
reconnects.

The field over the table shows which namespace it lists. Click it or press `n` to
choose another, or all namespaces at once. To see several together, up to ten, tick
their boxes or press Space on each, then press Enter. If some of them cannot be read,
a line over the rows names them and the others are still shown. The field starts as the context's own, or
`default`. Type to search the list. If you may not list namespaces, type the full
name of yours instead. Cmd-R and going to another kind keep your choice; another
context starts with its own.

### Permissions it needs

Browsing only reads. This Role covers the whole path from a Deployment to its
container logs in one namespace:

```yaml
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata:
  name: kybernetra-viewer
  namespace: payments
rules:
  - apiGroups: [""]
    resources: [pods, services, configmaps, persistentvolumeclaims]
    verbs: [get, list, watch]
  - apiGroups: [""]
    resources: [events]
    verbs: [list]
  - apiGroups: [discovery.k8s.io]
    resources: [endpointslices]
    verbs: [list]
  - apiGroups: [apps]
    resources: [deployments, replicasets]
    verbs: [get, list, watch]
  - apiGroups: [""]
    resources: [pods/log]
    verbs: [get]
```

Bind it to your user or group with a RoleBinding. Any other kind you want to
list needs `list` and `watch`, through a ClusterRole if it is cluster-scoped.
Finding out which kinds exist uses API discovery, which Kubernetes allows every
signed-in user by default. A kind you may not read says "Access denied"; the
rest keeps working. The table of Events also needs `watch` on `events` to stay
live; with only `list` it shows the Events read so far and says live updates
are off.

Kybernetra tells clusters apart by the UID of their `kube-system` Namespace, so
it asks for one more permission, cluster-wide:

```yaml
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: kybernetra-cluster-identity
rules:
  - apiGroups: [""]
    resources: [namespaces]
    resourceNames: [kube-system]
    verbs: [get]
```

Bind it with a ClusterRoleBinding. It gives the Namespace object itself, of
which Kybernetra asks only the metadata, and nothing inside `kube-system`: no
Pods, Secrets or ConfigMaps. It needs no `list`. Without it the cluster cannot
be verified, and editing, applying and terminals stay off there.

Showing all namespaces at once needs `list` and `watch` on the kind through a
ClusterRole and a ClusterRoleBinding. The menu of namespaces needs the same on
`namespaces`. Without them, choose or type the names of yours: several namespaces are
read one by one, so a Role in each is enough.

Changing an object as YAML needs `get` and `update` on its kind. Grant it
separately, and only where you mean to edit. For ConfigMaps:

```yaml
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata:
  name: kybernetra-editor
  namespace: payments
rules:
  - apiGroups: [""]
    resources: [configmaps]
    verbs: [get, update]
```

Opening a terminal needs `get` on `pods`, and both `get` and `create` on
`pods/exec`. Whoever has these can do in the container whatever its own user can,
and read its Secrets:

```yaml
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata:
  name: kybernetra-terminal
  namespace: payments
rules:
  - apiGroups: [""]
    resources: [pods]
    verbs: [get]
  - apiGroups: [""]
    resources: [pods/exec]
    verbs: [get, create]
```

### Read-only

Every cluster starts read-only. Read-only blocks editing, dry runs, applies and
terminals; browsing, relationships, Events, logs and viewing YAML keep working,
within your RBAC. Turn it off for all contexts of a cluster from the button in
the sidebar or the YAML view, or with Cmd-L. The state stands under the active
context in the sidebar and as a short badge in the top bar of YAML, logs and
terminals. A preview build made with the `read-only` feature is always
read-only, whatever the settings say.

Turning read-only on asks first: press the button or Cmd-L twice, except `Save
read-only` for a change already held. The first press says that it ends every
open terminal of that cluster, in every window, and that what runs in them may
go on. After the second press it ends every open terminal of that cluster, in
every window, at once or within a second; the screen stays. An edit keeps its
draft but needs a new review; a change already sent cannot be taken back.
Turning read-only off brings no approval back, however briefly it was on: a
draft needs a new dry run and a new approval, and a terminal that ended stays
ended until Enter. If the setting could not be saved it holds only in this
window, which says so and offers `Save read-only`.

Mark a cluster as production for all its contexts from the button under the
active context in the sidebar, or with Cmd-P in the table or details. The mark
shows as a warning symbol and the word `Production` in the sidebar and in the
heads of YAML, logs, terminals and the container picker. Marking changes no
access and no approval: read-only stays as it was and a review stays valid. A
preview build made with the `read-only` feature shows the mark but does not
change it.

Nodes are cluster-wide, so their table needs a ClusterRole. The Pods column also
needs to list Pods in all namespaces, and shows a dash without it:

```yaml
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: kybernetra-nodes
rules:
  - apiGroups: [""]
    resources: [nodes]
    verbs: [list, watch]
  - apiGroups: [""]
    resources: [pods]
    verbs: [list]
```

Tables have the columns of `kubectl get`, custom resources' too. The server prints
them, so listing Secrets shows their type and number of values without downloading
the values. Deployments, ReplicaSets, Pods and Nodes are read whole, to tell how they
are.

### Known limits

- Columns that `kubectl get` shows only with `-o wide` are left out. In a narrow
  window, so are those there is no room for.
- The Pods of a node are counted every 30 seconds, without those that have finished.
- The demo's synthetic terminal has no one-second check: if another window turns
  read-only on, an idle demo terminal ends only on its next key.
- The table lists up to ten namespaces, or all of them. The choice is forgotten when
  the app closes.
- Relationships are read for Deployments, ReplicaSets, Pods and Services. They
  are a snapshot; press `r` to read them again.
- Events are shown in the details of Deployments, ReplicaSets, Pods, Services,
  ConfigMaps and PersistentVolumeClaims, and only the newest 50 of the object itself.
  They are part of the same snapshot.
- The details of a Pod show its conditions, the state of each container and why it
  last stopped, also as part of that snapshot, with its image and image ID, and the
  requests and limits of its spec. Labels and annotations come last. Ready and Restarts
  above them are live. So are Node and IP while the table of Pods is updating; otherwise
  they are those of the snapshot, as the QoS class always is.
- Workload health is a snapshot of a Deployment's or ReplicaSet's Pods, shown first in
  its details; press `r` to read it again. It counts only active Pods whose controller
  matches, uses the `Ready` condition rather than container counts, and says `Unknown`
  when the Pods or their list cannot be read completely. Live health, rollout progress,
  metrics and other workload kinds are not included.
- Credential plugins that need a terminal or a prompt are not supported. Cloud
  provider plugins and clusters with several nodes have not been tried yet.
- Japanese input has not been tried in a terminal. Thai and English work.

## Switch resource kinds with `:`

Imagine you're viewing Deployments in the `payments` namespace. Type `:cm` to
find ConfigMaps, then press Enter to open the list in the same namespace and
cluster.

```text
payments › Deployments

:cm
  ▸ configmaps      cm      v1
```

Contexts are listed under Kubeconfig or Demo by their original name. The title bar,
the log, YAML and terminal views and the Apply button append `(demo)` or
`(kubeconfig)` to it.

The picker uses Kubernetes API discovery to suggest resources available
on the active cluster, including custom resources. Suggestions update
locally as you type. API groups distinguish resources with the same name.

| Key | Action |
| --- | --- |
| `:` | Open the picker from a resource view |
| `↑` / `↓` | Highlight a suggestion without changing views |
| `Enter` | Open the highlighted resource list |
| `Esc` | Return to the current view |

You can also click a suggestion. Inside a terminal, YAML editor, or text field,
`:` stays a regular character.

## Investigate a failing rollout

Suppose a Pod starts crashing after a configuration change. The prototype supports all three steps.

1. **Trace the workload.** Open a Deployment or ReplicaSet to see its Pod health
   first: how many active Pods are ready, why the others are not, and which
   terminating or finished Pods are left out. In the staging demo, `refunds` shows
   one of two Pods ready with `CrashLoopBackOff`, while `reconciler` is scaled to 0.
   Follow ownership through its ReplicaSet to a Pod. The Pod shows mounted
   ConfigMaps, its PersistentVolumeClaims and matching Services. Open the `ledger`
   Pod to follow `ledger-data` to the claim and its Events. Press Esc to go back or
   `r` to refresh; a workload whose Pods cannot be read says `Unknown` rather than
   healthy. Rows without a name or UID stay visible but cannot open details.
2. **Read the container's log.** From the Pod's details press `l`; with more
   than one container, pick one. In the staging demo, `p` shows checkout's
   previous run, which ends in the crash. Press `t` for a
   terminal in the container.
3. **Review a fix.** Edit a YAML draft, compare it with the live object, and
   run a server-side dry run. Check the cluster, namespace, kind, and name
   before confirming the apply. If a conflict occurs, the editor keeps your
   draft for review.

## Read container logs

| Key | Action |
| --- | --- |
| `l` | Open the log from a Pod's details (or click Logs) |
| `f` | Follow new lines, or hold the view |
| `p` | Show the previous run, or return to the current one |
| `c` | Choose another container |
| `r` | Open the same log again |
| `↑` `↓` `Page Up` `Page Down` `←` `→` | Scroll; going up stops following |
| `End` | Jump to the newest line and follow |
| `Esc` | Close the log and its stream (or click Close) |

The header always names the cluster, namespace, Pod and container. A log starts
with the last 1,000 lines and keeps at most 10,000 lines or 8 MiB; a line over
16 KiB is cut. Colour codes and control characters are removed. Nothing
reconnects by itself: when a stream ends, the view says why. If a Pod has been
recreated under the same name, its log is not shown under the old one.

A node keeps few old runs. While a crashed container waits to restart, its error
is in the current log, and `p` may say that the previous run is no longer kept.

Not yet supported: several logs at once, search, saving, timestamps, and
selecting text to copy. A network that dies silently while a log is followed
looks like a quiet container.

## Open a terminal in a container

In the demo contexts the shell is synthetic and touches nothing. Press `t` in a
Pod's details, or click Terminal; with more than one container, pick one. Every
key then goes to the container, `Esc`, `Tab` and `:` included, except these:

| Key | Action |
| --- | --- |
| `Cmd-C` | Copy what was selected with the mouse |
| `Cmd-V` | Paste |
| `Cmd-↑` `Cmd-↓` | Scroll by a page; the mouse wheel scrolls too |
| `Cmd-W` | Close the terminal (or click Close, or the cross of its tab) |
| `Cmd-1` | Go to Resources, the rest of the app |
| `Cmd-2` to `Cmd-9` | Go to that terminal |
| `Cmd-Shift-[` `Cmd-Shift-]` | Go to the tab before or after |

Each terminal has a tab of its own, up to 8. It stays on the cluster it was
opened on, whatever context you choose in Resources, and goes on while you look
at something else. After one closes you are back in Resources, never in another
terminal.

`Cmd-W` and `Cmd-Q` warn while a terminal is connecting or connected. Release
the key and press it again to confirm. Quitting from the Dock, logging out and
shutting down do not warn. `Ctrl-D` or `exit` leaves the shell and closes the
terminal without asking.

If a session ends in any other way, its last screen stays with the reason, and
`Enter` opens a new one in the same Pod. That includes an `exit` right after a
command was killed (code 137 or 143), which looks the same as a killed shell, and
a shell that ended while its tab was not on screen. If the Pod was replaced
meanwhile, `Enter` says so and the old screen stays.

**Leave with `Ctrl-D` or `exit` where you can.** Closing a terminal, quitting the
app or losing the connection ends only the connection: Kubernetes leaves the shell
and what it runs in the container until the container stops. `kubectl exec` does the
same.

The app checks that the Pod is still the one you chose, before the shell opens and
again after, and never opens one again by itself. It starts `bash` where the image
has it, otherwise `sh`; an image without either has no terminal. In an image that
sets no `LANG`, `bash` may show Thai as codes while you type; it is sent correctly.
A network that dies silently is noticed after a minute.

Text of several lines, which would run as it is pasted, takes `Cmd-V` twice
unless the program can tell pasted text from typed.

About 10,000 lines can be scrolled back to, or fewer if they are long and
colourful: at most 16 MiB is kept. Programs in the container cannot reach the
clipboard. They get no mouse events.

## View an object as YAML

Press `y` on a highlighted table row, of any kind, or in the details panel
(there is a YAML button too). The text is read-only and as it was when opened;
its `status` and the metadata the server sets are left out.

| Key | Action |
| --- | --- |
| `y` | Open the YAML |
| `r` | Read it again |
| `e` | Start a draft |
| `v` | Show or hide a Secret's values and annotations, which start hidden |
| `Cmd-F` | Search in the text |
| `Esc` | Close the search, then the view |

Reading an object needs `get` on its kind. A Secret's values are downloaded when
its YAML is opened, shown as base64, and never logged.

### Change an object

In a draft, `Cmd-Enter` sends a server-side dry run and shows how the object
would differ, defaults and webhook changes included. Nothing is saved yet. The
review names the target; `Cmd-Enter` again, after letting go of Cmd, or the Apply
button **writes to the cluster**. You then see the object as stored. There is no
undo. A Deployment replaces its Pods only when its `.spec.template` changes.
Pods may need a restart to see a changed ConfigMap or Secret.

`Esc` goes back one step. Leaving a changed draft
warns first; the same key again discards it, once released. Drafts are never
written to disk. Quitting from the Dock, logging out and shutting down do not
warn yet, and lose the draft.

If someone changed the object meanwhile, you see what they did, and `n` goes on
with your draft. It is not merged, so the next review shows whether it would undo
their change. That also holds between the review and the apply: nothing is written
over a change you have not seen. A dry run needs `update` on the kind, the same as
a real change.

An apply is sent again by itself only when the server refused it because the
object's version moved, and its text is still what you reviewed against: at most
3 times. If the connection fails or the answer is unclear, the object is read
again, and the view says whether your change is there. If Helm, a GitOps tool or
a controller manages the object, the review warns that it may undo the edit.

## Technical direction

The macOS prototype uses Rust, GPUI, GPUI Kit, kube-rs and Tokio.

| Area | Technology (status) |
| --- | --- |
| Application and native UI | Rust, GPUI, GPUI Kit |
| Kubernetes client and async runtime | kube-rs, Tokio |
| YAML text and highlighting | serde-saphyr, Tree-sitter |
| Terminal integration | libghostty-vt |

## License

Kybernetra is licensed under the [MIT License](LICENSE). It links libghostty-vt
and code that comes with it, under [their own licenses](terminal/THIRD-PARTY-LICENSES).
