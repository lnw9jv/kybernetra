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
| `app/one-varied`, `app/all-varied` | Type into the search field. Only when named; about 5 minutes each |
| `app/refresh` | Reads the list again and again with `r`. Only when named |
| `--preliminary` | One sample each, without a warm-up, from uncommitted sources too. Says that it is no evidence |
| `--self-check` | Kills the fixture in the middle of a list, stalls a list, stalls the changes and sends a broken result. Each must be rejected and leave nothing running. About a minute |

The window of the app opens by itself and must stay visible: macOS stops drawing a
covered window, so such a sample is rejected. A series with a rejected sample or
warm-up shows the reason and no median, ends the runner with an error, and has to be run
again.

To measure `620df67`, take the harness of `6ac971f`, here `$HARNESS`: later ones type into
a search that it does not have. Take what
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
| `one-varied`, `all-varied` | As `one` and `all`, but the Pods differ in app name, age, status and one label |
| `refresh` | As `one`. Before each refresh the first Pod gets another status, which no watch is told |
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

### Typing

In the varied series `api-00004x` is typed and taken back a letter at a time, three
times over: 60 keys that leave most rows, few, none, and all again. This is done with
and without a sort by age, idle and during the 100 changes a second.

- A key is due every 130 ms, whether or not the table keeps up. Its time runs from when
  it was due, so a window too busy to take it counts as slow, until the table was
  painted with its rows or with the words that there are none.
- A key that the next one overtakes before it is painted counts as too late.
- After each key the rows and their order are compared with what the fixture says. A
  wrong one, a key the search did not take, or any request to the cluster voids the
  sample.
- Percentiles are of the painted keys of all samples together, 300 in a batch.

### Refresh

After the load `r` is pressed 25 times, 2 s apart, each time once the answer to the one
before was painted.

- `refresh_01_ms` to `refresh_20_ms`: from just before the key until the first row of the
  new list is painted. The rows of before, which stay on screen, do not count.
- `rss_refresh_01_kib` to `rss_refresh_20_kib`: resident memory 2 s after each of those.
- Five more refreshes are not timed, as looking disturbs them: the memory is read before
  each and then every 20 ms until it is done. `rss_refresh_before_kib`, `_peak_kib` and
  `_rise_kib` are of the one with the median rise. A look can miss a short peak, so the
  rise is a lower bound.
- A refresh that does not show the new status, or is not every page once and one watch,
  voids the sample. So does any other request between the first refresh and the end of
  the rest after the last.

Compare a series only with itself. `backend/all` has no window, so it says nothing about
the app, and proves nothing about one watch per namespace.

## Targets

Set in M6.3 from the [results](baseline-results/README.md#b018965-for-the-targets-of-m63)
of b018965 and 6ac971f. They hold for the median of each batch, on that machine, on
mains power and with both displays. They are limits that a change must not cross, with
room for the variation seen between runs, and not what to aim for. CI checks none.

| Series | Metric | At most | Highest median seen, b018965 |
| --- | --- | ---: | ---: |
| `app/one` | `first_render_ms` | 400 | 339.6 |
| | `cpu_churn_percent` | 30 | 24.9 |
| | `rss_loaded_kib` | 146,288, [for the labels](row-labels.md) | 137,248 |
| `app/all` | `first_render_ms` | 450 | 355.6 |
| | `cpu_churn_percent` | 30 | 24.1 |
| | `rss_loaded_kib` | 147,008, the same 20 MiB over 126,528 | 137,008 |
| `backend/all` | `snapshot_ready_ms` | 400 | 281.7 |
| | `cpu_churn_percent` | 22 | 18.1 |
| | `rss_loaded_kib` | 53,280, the same over 32,800 | 43,568 |
| `app/discovery` | `discovery_ms` | 10 | 3.8 |
| | `rss_loaded_kib` | 110,000 | 103,328 |
| All with Pods | `cpu_idle_percent` | 1 | 0.0 |

- **Typing:** at least 95% of all keys within 100 ms in each of the four, in both varied
  series. On 927e420 [all were](baseline-results/README.md#typing-927e420), the slowest
  after 50.4 ms.
- **Memory over time:** the median of cycles 8 to 10 at most 1 MiB over that of 2 to 4.
  A client above it asks for a longer run; it proves no leak.
- **Refresh:** in `app/refresh`, the median of each of `refresh_01_ms` to `refresh_20_ms`
  at most 350, and of `rss_refresh_20_kib` at most 164,000. On 2f80126 the highest were
  [304.5 ms and 154,704 KiB](baseline-results/README.md#2f80126-refresh). The room for
  memory is about that of `rss_loaded_kib` in `app/one`. The median of rounds 18 to 20 may
  be at most 1 MiB over that of 2 to 4, as for the cycles. `rss_refresh_rise_kib` has no
  target: what the first refreshes took is kept, so its median was 0 KiB in both batches.

b018965 is within all of them, and 2f80126 within those of `app/one` and refresh, the
only series run on it. So nothing has to be made faster for M6.3 as it stands.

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
