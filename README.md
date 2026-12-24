# Kybernetra

A native, keyboard-first desktop app for exploring and troubleshooting Kubernetes clusters.

Kybernetra aims to keep your cluster and namespace in view as you move from a
Deployment to its Pods, inspect container logs, and review configuration changes.
The app runs locally and talks directly to the Kubernetes API, without
requiring a hosted backend or an in-cluster agent.

## Run the read-only macOS prototype

Install full Xcode, select its developer directory and install Rust with
rustup. From the repository root, start the offline demo with:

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

Suppose a Pod starts crashing after a configuration change. The prototype supports the first two steps. Writes are planned.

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
   before confirming the apply. If a conflict occurs, the editor will keep
   your draft for review.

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

Reading logs needs `get` on `pods` and on `pods/log` in the namespace.

Not yet supported: several logs at once, search, saving, timestamps, and
selecting text to copy. A network that dies silently while a log is followed
looks like a quiet container.

## Technical direction

The macOS prototype uses Rust, GPUI, GPUI Kit, kube-rs and Tokio.
YAML highlighting is still under evaluation and interactive exec is deferred.

| Area | Technology (status) |
| --- | --- |
| Application and native UI | Rust, GPUI, GPUI Kit |
| Kubernetes client and async runtime | kube-rs, Tokio |
| YAML syntax highlighting | Tree-sitter (evaluating) |
| Terminal integration | libghostty (exec deferred) |

A libghostty terminal experiment found that CJK and emoji markers drifted and
that native Japanese input was unverified, so interactive exec is deferred. See
the [terminal decision](docs/decisions/terminal.md).

## License

Kybernetra is licensed under the [MIT License](LICENSE).
