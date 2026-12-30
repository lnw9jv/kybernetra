# Labels: kept in the rows, matched in the app

Status: Adopted for M6.2 (2026-12-30), and within its budget in two full batches of
`app/one` on `dfc50b6`.

## Options

| | Keep the labels in each row | A label selector on the server |
| --- | --- | --- |
| Requests | None: the labels come with the metadata already read | A new list and watch for every changed query, one for each chosen namespace |
| While typing | Every key narrows the table | Needs an Enter, or it would ask at every key |
| Count | Matches of all that is loaded | Matches only. The total is no longer known |
| Memory | The labels of every row | Less than today, as fewer rows are read |
| Details | A panel's object stays in the list | An object that no longer matches looks deleted |

## Decision

Keep them, and only them: no annotations, no managed fields, no bodies. A row that is
copied into the next snapshot shares its labels with the last one.

The budget is 20 MiB of resident memory for 10,000 Pods with 8 labels each, over the
higher median of the [baseline](baseline-results/README.md) for `app/one`: 125,808 KiB,
so at most 146,288 KiB.

## Measured

Two batches of `app/one` on `dfc50b6`, and one of `6ac971f`, from before M6.2, the same
evening. Medians of five samples, from the [reports](baseline-results/README.md):

| | `6ac971f` | A | B |
| --- | ---: | ---: | ---: |
| `first_render_ms` | 325.3 | 326.9 | 318.4 |
| `rss_loaded_kib` | 125,104 | 135,232 | 134,608 |
| `rss_cycle_10_kib` | 132,768 | 142,080 | 141,888 |
| `cpu_churn_percent` | 28.1 | 32.1 | 31.5 |

- Memory passes: 9,424 and 8,800 KiB over the 125,808 of the budget, of 20,480 allowed.
- The first render is no slower than before.
- At 100 changes a second M6.2 costs 3.4 to 4.0 percentage points of one core, about an
  eighth more. No sample of A or B is below the highest of `6ac971f`, 29.2.
- `6ac971f` itself took 20.1 and 23.1 in M6.0. That difference is not the code. The
  machine was on battery and without the 5K display this time; which of these it was, or
  something else, was not tested.
- Processor time has [targets](performance-baseline.md#targets) since M6.3.
- Nothing was searched, filtered or sorted in these runs. They say nothing about typing.

### Before the code was complete

`--preliminary app/one` on the M4 of the baseline: 10,000 Pods with 8 labels each, one
sample a run, medians of the runs in KiB and percent. The runs without labels are of the
same tree on the same evening, with the field left empty. All of it is from before the
search and sort were built, and no evidence for a release.

| | Runs | `rss_loaded_kib` | `cpu_churn_percent` |
| --- | --- | --- | --- |
| Without labels | 3 | 124,272 | 28.5 |
| With labels | 6 | 134,656 | 30.7 |

The labels take about 10 MiB, within the budget. The processor time of both is above the
20.1 of the baseline, so that evening's machine, not the labels, makes most of the
difference.

## What would change it

- The memory measured is over the budget.
- Lists so long that not all of them can be loaded.
