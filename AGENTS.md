# Kybernetra

Kybernetra is a native, keyboard-first desktop workspace for exploring and
troubleshooting Kubernetes clusters. A typical workflow starts at a Deployment,
follows its dependencies, and opens logs, a terminal, or a YAML diff without
losing the active cluster and namespace.

## Project status and direction

The app opens on a context selector. Demo contexts use synthetic discovery and
rows; contexts from `$KUBECONFIG` use kube-rs. Check the current tree and manifests
before assuming a feature, dependency, or build command exists. The workflows
below describe intended behavior. Implement only the slice requested.

- Prefer Rust and native UI. Keep ordinary workflows local to the desktop and
  Kubernetes API, without requiring a hosted backend or in-cluster agent.
- Use GPUI and GPUI Kit in the app crate. Use kube-rs and Tokio for
  cluster access. Evaluate Tree-sitter for YAML highlighting and libghostty
  for terminal support. Verify APIs, licenses, and build requirements
  against the actual versions before committing to them.
- macOS is the first test platform. Keep platform bindings outside the
  application core. Prototype terminal rendering, input, and resize together
  before making the UI depend on a particular Ghostty integration.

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

## Troubleshooting workflows

- **Topology** — Make related objects navigable. Use owner references and
  UIDs for ownership, selectors for matches, and explicit references for
  dependencies such as a Pod mounting a ConfigMap. Label the relationship
  and distinguish missing permissions from an empty result.
- **YAML** — Keep the original object and editable draft separate. Validate
  syntax, preview the diff, and use a server-side dry run before applying.
  Show the target context, namespace, kind, and name for confirmation.
  Surface conflicts and preserve the draft. Never force ownership silently.
- **Terminal and logs** — Identify the cluster, namespace, Pod, and container
  for each session. Never silently retarget an open session. Close streams
  and release resources when the session ends.

## Safe development and verification

Use synthetic fixtures or mock Kubernetes responses by default. Do not use the
developer's current kubeconfig context implicitly for tests. Run live checks
only against an explicitly designated test cluster. Keep credentials, Secret
values, and terminal contents out of logs, snapshots, and commits.

On macOS, install full Xcode and select its developer directory. From the
workspace root, run `env -u KUBECONFIG cargo run -p kybernetra-app` for the
offline demo. Use an English input source for `:cm`.

To browse a real cluster, point `KUBECONFIG` at a dedicated file for a
designated test cluster, for example
`KUBECONFIG="$TMPDIR/test.kubeconfig" cargo run -p kybernetra-app`. The app
reads only `$KUBECONFIG`, never `~/.kube/config`. It lists the contexts
without connecting and labels `current-context` without selecting it. It
connects only to the context you choose. `cmd-k` returns to the selector and
`cmd-r` retries the current one.

Run these checks from the workspace root as applicable.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Add regression tests for changed behavior. For navigation, cover alias matching,
ambiguous custom resources, cancellation, focus handling, and stale results
after context switches. For writes, verify that cancellation and failed dry
runs send no apply request. Report which checks ran and any unverified native
or cluster behavior. Update these instructions when the actual workflow changes.
