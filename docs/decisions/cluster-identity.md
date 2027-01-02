# Cluster identity: the UID of the `kube-system` Namespace

Status: Adopted for M8.1 (#30, 2027-01-01).

## Options

| | The UID of `kube-system`, with an endpoint fingerprint beside it (chosen) | The endpoint alone: server, TLS name, CA | The name of the cluster or context |
| --- | --- | --- | --- |
| Through every URL | One identity | Read-only through one URL leaves another writable | One name may be reused |
| A recreated cluster | A new one, also behind the same URL and CA | Inherits the old cluster's write access | Same name, new cluster |
| Requests | One GET of the Namespace | None | None |
| Permission | `get` on the `kube-system` Namespace | None | None |
| Names | Independent of names | Independent of names | kubeadm, k3s and kind repeat names |

## Decision

The identity of a cluster is the UID of its `kube-system` Namespace
(`ClusterId`). A digest of how the cluster is reached and verified
(`EndpointId`) goes with it, only to notice that a context or a cluster
moved; it is not part of the identity. A CA rotation or a second URL keeps
the identity and changes only the fingerprint.

`Backend::identity` returns both, or `Unclear` with a reason. It is
`Unclear`, never a guess, when:

- the server is reached without TLS (`NO_TLS_TEXT`), or TLS verification is
  off (`UNVERIFIED_TEXT`) — the first two send no request, as an unverified
  server could claim any UID;
- the Namespace may not be read (`REFUSED_TEXT`, HTTP 403);
- the read fails or times out (`UNREAD_TEXT`, any other failure, 404 or the
  10 s limit);
- the answer is not the `kube-system` Namespace (`OTHER_TEXT`);
- its UID is missing or malformed (`NO_UID_TEXT`): a valid UID is 1 to 64
  ASCII letters, digits or `-`.

The Namespace is read as metadata only, with `Api::<Namespace>::get_metadata`
and a limit of `REQUEST_TIMEOUT` (10 s). Connecting is unchanged: no
identity request during `connect`, and a failed identity never fails a
connection.

Server URLs, proxy URLs, certificates and server messages never appear in
`Debug`, errors or reasons.

### The fingerprint

`endpoint(config)` refuses anything but `https` (`NO_TLS_TEXT`), then
`accept_invalid_certs` (`UNVERIFIED_TEXT`). Otherwise it returns `sha256:`
and the lowercase hex digest of these fields, each preceded by its length as
a big-endian `u64`:

1. `kybernetra-endpoint-v1`
2. host, lowercase
3. port in decimal, 443 when absent
4. path without final slashes
5. `tls_server_name`, or else the host, lowercase
6. each DER certificate of `root_cert`, sorted, without duplicates; none
   means the system's roots

Proxy URLs and credentials in the URL are not part of the fingerprint.

### Known limits

- A cluster cloned from an etcd snapshot keeps the UID. Only a different
  endpoint tells it apart; behind the same endpoint and CA it cannot be
  told apart.
- `backend::reload` compares a context only with the kubeconfig read at
  launch, so it does not notice a move between launches, nor a CA file
  rewritten in place. The first is the contract of #31; the second now
  changes the fingerprint.

### For #29

Implemented in #29. #29 treats `Unclear` as read-only: the user may browse, read
logs and view YAML within their RBAC, but cannot edit, dry run, apply or open a
terminal until the cause is fixed.

## Contract for #31: storage and context history

Adopted in [cluster-settings.md](cluster-settings.md).

- Settings are keyed by `ClusterId` alone. Also stored: the endpoints
  confirmed for each cluster, and for each context the `ClusterId` first seen
  or last confirmed for it, never merely the last one reached.
- The key of a context's history is the absolute path of the kubeconfig file
  that defines the context, with the context's name. `ContextId` (source and
  name) is not enough: `default` in `dev.yaml` and in `prod.yaml` would
  overwrite each other and look moved at every switch. In a merged
  `$KUBECONFIG` the first file that defines the name counts, as in the merge
  itself; `kube::load` keeps that origin. Links
  in the path are not resolved, so a link turned to another file is noticed
  as a move. A context without history has not moved: the rules for its
  cluster and endpoint apply. Required tests:
  `same_named_contexts_in_different_kubeconfigs_do_not_overwrite_history` and
  `a_merged_context_keeps_the_history_of_the_file_that_defines_it`.
- The first `Known` identity of a context is recorded as its starting point,
  which grants nothing. After that only the user's confirmation of a move
  changes it. Connecting, reconnecting, quitting and `Unclear` never do, or
  a move seen once would look normal at the next launch. Required tests:
  `an_unconfirmed_context_move_stays_read_only_after_restart` and
  `a_first_visit_is_remembered_so_that_a_later_move_is_noticed`.
- If a context reaches another `ClusterId` than the one in its history, also
  after a restart, it is read-only and says why until the user confirms, even
  when that cluster is already known as writable. Back on the cluster in its
  history it needs no confirmation. Required test:
  `a_context_moved_to_a_writable_cluster_between_launches_is_read_only`.
- Read-only always follows the `ClusterId`, through any endpoint. Write
  access extends to a context on a confirmed endpoint, but a new endpoint
  needs confirmation, because of clones. This narrows "a new context of a
  known cluster takes that cluster's setting": agreed in #31.
- An unknown `ClusterId` should start read-only.
- Policy revision: stored with each cluster's setting, it changes with every
  change of the setting and never returns to an earlier value, also when
  damaged settings are replaced. A dry run, the approval that follows from
  it, its apply and a connecting terminal keep the revision they began with;
  if the revision changed, nothing is sent, the draft stays, and it needs a
  new dry run and approval. #31 stores the revision with the setting, #29
  checks it, #32 makes other processes see it at once, and #33 clears the
  stale read-only words after it is turned off, so the draft needs a new dry
  run and a new approval; all four are done.
- An identity that could not be read, for instance after a timeout, never
  changes a stored setting.

## Verified

The identity, its endpoint fingerprint and the mock were tested against
synthetic kubeconfigs, synthetic certificates and mock responses only. A
check on a live cluster is not yet owned; #153 is proposed to take it on a
designated disposable cluster.

## Revisit when

- The permission proves too much to ask.
- Kubernetes offers a cluster ID of its own.
- The live check shows a real cluster where the UID or the fingerprint does
  not tell clusters apart as described.
