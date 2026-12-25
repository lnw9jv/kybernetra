# Kybernetra

A native, keyboard-first desktop app for exploring and troubleshooting Kubernetes clusters.

Kybernetra aims to keep your cluster and namespace in view as you move from a
Deployment to its Pods, inspect container logs, and review configuration changes.
The app runs locally and talks directly to the Kubernetes API, without
requiring a hosted backend or an in-cluster agent.

## Run the macOS prototype

Tested on macOS 27.3.1 (Apple silicon) with Xcode 27.3. Install full Xcode,
select its developer directory and install Rust with rustup, which picks the
version in `rust-toolchain.toml`. There is no packaged app yet. From the
repository root, start the offline demo with:

```sh
env -u KUBECONFIG cargo run --locked -p kybernetra-app
```

To browse a test cluster, use a dedicated, trusted kubeconfig:

```sh
KUBECONFIG=/path/to/test.kubeconfig cargo run --locked -p kybernetra-app
```

The app lists contexts and connects when you choose one. It never loads
`~/.kube/config` implicitly. Press Cmd-K to switch contexts or Cmd-R to
retry. Cmd-R reads the kubeconfig again, but if the context now points at
another server or CA, as a recreated local cluster does, or its proxy or TLS
settings changed, restart the app. Tab and Shift-Tab move between the list and
the details panel; only the side that has the keys shows an accented
highlight. Cmd-Q quits. Lists update as resources change. If a
disconnect is detected, the last known rows stay visible while the app
reconnects.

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
    resources: [pods, services, configmaps]
    verbs: [get, list, watch]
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
rest keeps working.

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

Tables ask for names and metadata only, so listing Secrets does not download
their values.

### Known limits

- One namespace at a time: the context's own, or `default`.
- Relationships are read for Deployments, ReplicaSets and Pods. They are a
  snapshot; press `r` to read them again.
- Credential plugins that need a terminal or a prompt are not supported. Cloud
  provider plugins and clusters with several nodes have not been tried yet.

## Switch resource kinds with `:`

Imagine you're viewing Deployments in the `payments` namespace. Type `:cm` to
find ConfigMaps, then press Enter to open the list in the same namespace and
cluster.

```text
Cluster staging (demo)   Namespace payments   View deployments

:cm
  ▸ configmaps      cm      v1
```

The selector shows the original context name beside a source badge. The status
line and details append `(demo)` or `(kubeconfig)` to the full name.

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

1. **Trace the workload.** Follow ownership from the Deployment through its
   ReplicaSet to the Pod. In the staging demo, use Down and Enter to open
   checkout and follow its links. The Pod shows mounted ConfigMaps and
   matching Services. Press Esc to go back or `r` to refresh. Rows without
   a name or UID stay visible but cannot open details.
2. **Read the container's log.** From the Pod's details press `l`; with more
   than one container, pick one. In the staging demo, `p` shows checkout's
   previous run, which ends in the crash. A terminal is planned.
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
Interactive exec is deferred.

| Area | Technology (status) |
| --- | --- |
| Application and native UI | Rust, GPUI, GPUI Kit |
| Kubernetes client and async runtime | kube-rs, Tokio |
| YAML text and highlighting | serde-saphyr, Tree-sitter |
| Terminal integration | libghostty (exec deferred) |

A libghostty terminal experiment found that CJK and emoji markers drifted and
that native Japanese input was unverified, so interactive exec is deferred.

## License

Kybernetra is licensed under the [MIT License](LICENSE).
