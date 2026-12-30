# Labels: kept in the rows, matched in the app

Status: Adopted for M6.2 (2026-12-30) after a preliminary measurement. Two full batches
of `app/one` on the committed code are still to come.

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
