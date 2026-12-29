# All namespaces: one cluster-wide list and watch

Status: Adopted for M6.1 (2026-12-29). Its cost with 10,000 Pods is not measured yet.

## Options

| | One cluster-wide list and watch | One per namespace |
| --- | --- | --- |
| Permissions | `list` and `watch` on the kind in a ClusterRole | The same in each namespace, and `list` on namespaces to find them |
| Requests | One list, in pages, and one watch | A list and a watch for each namespace, opened and closed as namespaces come and go |
| Refused | As a whole, and said so | In part, so the table would have to say whose rows are missing |
| Memory in the app | Every row | Every row, and a watch for each namespace |

## Decision

One cluster-wide list and watch. The backend already asks for it when it is given no
namespace, so nothing new can go wrong in reading. An account that may not list
cluster-wide sees "Access denied", naming all namespaces, and chooses or types one
namespace instead.

## What would change it

- The all-namespaces set of the M6.0 benchmark shows a cost that a list per
  namespace would avoid.
- Accounts with several namespaces but no cluster-wide list turn out to be common.

## Several chosen namespaces

Added 2026-12-29. Kubernetes has no request for a set of namespaces, so each chosen
one has a list and a watch of its own, merged into one table.

- A cluster-wide list filtered in the app was the alternative. It needs a ClusterRole,
  which those who choose a few namespaces often lack, and reads every row for a few.
- The cost is a watch per namespace, so no more than ten can be chosen. The number is
  a guess, not measured.
- Some can be refused or drop while others work. The table shows the rest, names those
  in trouble, and keeps the last rows of one that dropped.
- The choice is not saved when the app closes, like every other part of the scope.
