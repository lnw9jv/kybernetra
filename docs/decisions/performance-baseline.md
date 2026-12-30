# Performance baseline: synthetic load, measured from outside

Status: Complete. See [medians and raw samples](baseline-results/README.md).

## Decision

- A separate process serves a fixed synthetic cluster on 127.0.0.1, and each sample is
  a fresh client: the real app window (`app/examples/baseline_app.rs`), or the
  Kubernetes path alone (`cluster/examples/baseline_backend.rs`).
- The times are marked inside the client, where things happen. Memory and processor time
  are read from outside with `ps` and `/usr/bin/time -l`.
- The marks are compiled only with the feature `baseline`. An ordinary build has none.
- CI builds and tests the harness, and checks no times: its machines differ from run to
  run.

## How to run it

On macOS, with a clean tree, the window left uncovered and little else running:

```sh
cargo run --locked --release -p kybernetra-cluster --features baseline \
  --example baseline_run > target/run.md
```

Keep the output under `target/`, which Git ignores: the shell makes the file before the
runner looks, and a new file anywhere else makes the tree unclean.

| Argument | Does |
| --- | --- |
| none | Runs `app/one`, `backend/all`, `app/all` and `app/discovery`, on `620df67` without `app/all`: one discarded warm-up, then five fresh clients each. About 15 minutes |
| `app/one ..` | Runs only the series named |
| `--preliminary` | One sample each, without a warm-up, from uncommitted sources too. Says that it is no evidence |
| `--self-check` | Kills the fixture in the middle of a list, stalls a list, stalls the changes and sends a broken result. Each must be rejected and leave nothing running. About a minute |

The window of the app opens by itself and must stay visible: macOS stops drawing a
covered window, so such a sample is rejected. A series with a rejected sample or
warm-up shows the reason and no median, ends the runner with an error, and has to be run
again.

To measure `620df67`, take the harness of a commit that has it, here `$HARNESS`, and what
that app needs otherwise from [a patch](performance-baseline-620df67.patch). Commit it on
a branch of its own, which is never merged:

```sh
git switch -c baseline-620df67 620df67
git checkout "$HARNESS" -- '*baseline*.rs'
git show "$HARNESS:docs/decisions/performance-baseline-620df67.patch" | git apply --index
git commit -m "Measure 620df67"
```

Use the same tree, or give a second worktree its own target directory and set
`GHOSTTY_VT_PREFIX`. With a shared one Cargo may take the crates of one commit for those
of the other. When a file named `*baseline*.rs` changes, check that the patch still fits.

## What is served

Fixture revision 1, in `cluster/tests/support/baseline_fixture.rs`.

| Case | Data |
| --- | --- |
| `one` | 10,000 Pods in one namespace |
| `all` | 10,000 Pods, 100 in each of 100 namespaces, with the same names in each |
| `discovery` | 500 kinds: Pods, Deployments, and 498 in 50 groups, 48 of 10 and 2 of 9. 54 requests |

A Pod is about 8.3 KiB of JSON, shaped like a real one. A list is 100 pages of 100,
about 826 KiB each. The
changes are 1,000 to the first 20 Pods, 100 a second.

**Everything answers over loopback. The 100 pages are asked for one after the other, so
a cluster 30 ms away adds about 3 s to the complete list, which no result here shows.**

## What is measured

Times are in milliseconds, from just before the kind is chosen. For discovery, from just
before the context is.

| Metric | Until |
| --- | --- |
| `first_response_ms` | The first Pod is decoded, and with it the first page |
| `complete_list_ms` | The last page is, before the rows are copied and sorted |
| `snapshot_ready_ms` | The table, or the backend client, has all rows |
| `first_render_ms` | The first visible row is painted. What the compositor adds is not in it. App only |
| `discovery_ms` | All kinds can be picked |

| Metric | Is |
| --- | --- |
| `rss_*_kib` | Resident memory: before the start, loaded, after the changes, and after each of ten times to Deployments and back |
| `peak_*_kib` | The most the process ever had, from `time -l` |
| `cpu_idle_percent`, `cpu_churn_percent` | Percent of one core over 10 s, without and with changes |
| `events_per_second` | Changes the fixture really sent |
| `requests`, `list_kib` | All the client asked for, and the size of one whole Pod list |
| `snapshots`, `frames` | Tables made and drawn during the changes. Fewer than the changes, which are shown together at most every 100 ms |

Compare a series only with itself. `backend/all` has no window, so it says nothing about
the app, and proves nothing about one watch per namespace.

## Results

On the same Apple M4, single-namespace first-paint medians were 342.0 and 333.0 ms
before M6.1 and 340.1 and 333.7 ms after it. Variation between runs exceeds the
change in either paired measurement. Backend cluster-wide snapshot medians were
285.0 and 285.1 ms before and 280.7 and 286.2 ms after.

Keep the [cluster-wide watch](all-namespaces.md). On 6ac971f the app painted
10,000 Pods across 100 namespaces in 340.5 and 339.6 ms. Median loaded RSS was
123.6 and 122.9 MiB. At 100 changes per second CPU use was 21.9% and 23.3% of one
core. After ten round trips median RSS was 130.0 and 129.9 MiB. This establishes
a baseline for that view. We did not measure separate watches per namespace
or real network latency.

For search, filter and sort in M6.2, only `app/one` was run, with `6ac971f` again beside
it: see [row-labels](row-labels.md#measured).

The [reports](baseline-results/README.md) include the discarded attempt.
Use a distinct output filename for each invocation to retain all attempts.
