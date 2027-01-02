# Cluster settings: read-only per cluster

Status: Adopted for M8.1 (#31, 2027-01-01).

## Options

| | One JSON file per user, keyed by cluster (chosen) | One file per frontend | A database |
| --- | --- | --- | --- |
| Frontends agree | Every frontend reads the same file | A change in one frontend is invisible to another | A shared file still needs a path and lock |
| Dependencies | `serde` and `serde_json` already in the lock | Same | A new dependency |
| Damage | One damaged file affects every cluster; it fails closed and is kept | A damaged file affects only one frontend | A damaged database can be repaired or recreated |
| Inspection | A small text file | Several small text files | A tool is needed |
| Location | The folder Kybernetra already uses for state | Same | Same |

Layout preferences are not kept here. A damaged window size must not lock
every cluster; they get their own file.

## Decision

Settings are stored in `clusters.json` under the folder for what Kybernetra
keeps on this computer:

- macOS: `~/Library/Application Support/kybernetra`;
- other Unix systems: `$XDG_STATE_HOME/kybernetra`, or
  `~/.local/state/kybernetra` when `$XDG_STATE_HOME` is unset;
- Windows: `%LOCALAPPDATA%\kybernetra`.

This is a state folder, not `$XDG_CONFIG_HOME`: a write-access decision must
not travel with dotfiles between computers.

### Format, version 2

```json
{
  "version": 2,
  "clusters": {
    "<ClusterId>": {
      "read_only": false,
      "revision": "<32 lowercase hex digits>",
      "endpoints": ["<EndpointId>"],
      "production": false
    }
  },
  "contexts": {
    "<absolute path of the kubeconfig>": {
      "<context>": "<ClusterId>"
    }
  }
}
```

Version 1 and version 2 are both read; a missing `production` is `false`, and
the next change writes version 2. A new field raises `version`, so an older
build refuses the file instead of dropping the field. Unknown fields and wrong
types are refused. Valid JSON of this shape is still damaged, as a whole, when
it could grant access or hide a move:

- a key occurs twice in `clusters`, in `contexts` or in one file's contexts:
  the last would win, and it may be the writable one;
- a `revision` is not 32 lowercase hex digits;
- a path in `contexts` is not absolute: no context would ever match its
  history.

Any other odd value, such as an unknown `ClusterId`, matches nothing and so
grants nothing.

### How access is decided

The first rule that applies wins:

1. Identity `Unclear`: `Restricted(Unclear(text))`. The file is neither read
   nor written.
2. File unreadable, damaged or newer: `Restricted(Settings(text))`.
3. Context without history: its cluster is recorded. If that fails:
   `Restricted(Settings(text))`, as a later move would go unnoticed.
4. History names another cluster: `Restricted(Moved(<that cluster>))`.
5. Cluster without an entry: `ReadOnly(None)`.
6. Endpoint not confirmed: `Restricted(NewEndpoint)`, also when the cluster is
   read-only.
7. The entry: `ReadOnly(Some(revision))`, or, if `clusters.lock` can be
   locked or another process holds it, `Writable(revision)`. Otherwise
   `Restricted(Settings(UNLOCKABLE_TEXT))`: read-only could not be turned on
   there, so writing is not allowed either, whatever was saved before.

A context's history is keyed by the absolute path of the kubeconfig file that
defines it and the context name. Links in the path are not resolved. A new
context of a known cluster takes that cluster's setting, but a new endpoint of
a known cluster needs confirmation before it may write.

`turn_read_only_off` carries the revision the user saw. If the state changed
while waiting for the lock, nothing is written and the user must ask again.
A cluster with no entry yet is `ReadOnly(None)`; if another process creates
one meanwhile, the old request is stale.

### Production mark

The mark is the entry's `production` field, shared by every context of the
cluster. It is a label, not access: changing it leaves the revision alone,
changes no access and withdraws no review. Marking a cluster with no entry
creates it read-only, with a new revision and the endpoint it was reached
through. The app shows the mark in words and with a warning symbol in the
sidebar and in the view heads of YAML, logs, terminals and the container
picker, and sets it with the sidebar button or `cmd-p` in the table and details
only (not YAML, a review or a terminal). The read-only build reads the mark but
does not write the file. Revisit when a cluster needs more than a mark.

### Storage and concurrency

Every check reads the file anew; no process acts on an old copy. A change
holds `clusters.lock` for read, change and replace, waiting at most 2 s.
Readers never wait for the lock because an atomic rename shows either the old
file or the new one. Before answering `Writable`, a reader tries a shared
lock once without waiting: a lock held by another process is fine; a lock
that cannot be taken at all makes the answer `Restricted`, because read-only
could not be turned on there.

The file is replaced whole: a temporary file in the same folder, sync, rename,
then sync the folder. A failure before the rename changed nothing
(`UNSAVED_TEXT`); a failure after it has changed the setting for every process
(`UNSURE_TEXT`). The new content is checked by the same rules used to read it
before it is written. `clusters.lock` is never deleted.

Each cluster's `revision` is 128 random bits, new with every change, so an
approval holds only for the revision it was given under and never returns to
an earlier value.

### Damaged, newer or unreadable

Every cluster is `Restricted`. The file is never overwritten. Moving it away
starts anew, all read-only. No path, context name, server URL or serde message
appears in an error.

### Seeing a change

Every check reads the file: before each privileged request, each retry, and
each terminal input, including input waiting in a queue. Reading it again at
most 1 s apart is only to end idle sessions and update the UI; a timer alone
cannot prevent a terminal from sending for up to 1 s after another process
turns read-only on. In the process where read-only is turned on, sessions end
without waiting for the timer. After `UNSAVED_TEXT` that process still acts as
if read-only were on and says that other processes and the next launch do not
know; after `UNSURE_TEXT` it is on for every process.

The production mark is read with access: on connecting, when YAML or logs
opens, when a terminal's tab is shown, after a policy action, after a mark
change, and once a second while a draft is open. The container picker shows
the shell's last read, and a new terminal reads the mark when it opens.

Issue #29 adds `Access::Checking`, `Restriction::Build`, the
`kybernetra_cluster::policy` module, `Store::check` (a read that never waits for
the lock, never records a first visit, and refuses a context with no history
yet with `UNRECORDED_TEXT`) and the backend checks. Issue #32 adds the 1 s
reading, per-input checks and the in-process rule. `Restriction::Unsaved` is a
cluster held read-only in this process while the file does not say so; it says
other windows and the next start do not know, and offers `Save read-only`.
`Store::hold_read_only` changes only the in-memory set (`Store.held`) and is
safe on the UI thread; `Store::save_read_only` writes the file on the blocking
pool and clears the hold on `Ok` or `UNSURE_TEXT`, leaving it on any other
error. `Store::check` checks the hold before reading, again after reading, and
again after `can_share_lock`, immediately before answering `Writable`.
`turn_read_only_off` refuses with `Unsaved` only while the file still says
`Writable`, and clears the hold once the file changes. `Policy::revoked` looks
whenever this process turns read-only on and once a second, and `exec::run`
ends its session when it returns; `relay` checks `still` before each input
frame and `dry_run` after the answer. The app asks twice before turning
read-only on, holds synchronously on the second press, withdraws a review when
the revision changes, and keeps only the draft in `Asking`. When the access
changes, `Shell::set_access` clears the stale read-only messages and the
sidebar notice; the draft keeps its text and needs a new review.

## Known limits

- minikube and others that change their port at a restart ask for confirmation
  each time.
- A tool that writes a new kubeconfig file per shell gives each a new history.
  Cluster and endpoint still decide.
- Another spelling of a path (`a/../dev.yaml`) is another history.
- Restoring an old copy of the file by hand brings its revisions back.
- On a file system without locks nothing is writable, also what was saved as
  writable before.
- Between processes "at once" means nothing is sent after a check that saw the
  change. What passed its check just before is sent, and an idle terminal of
  another process may stay open, and show output, for up to 1 s.
- It guards against mistakes, not against another program of the same user.

## Revisit when

- Confirmations after a changed port or CA prove too frequent.
- Someone needs to repair a damaged file without a file manager.
- Settings should follow the user to another computer.
