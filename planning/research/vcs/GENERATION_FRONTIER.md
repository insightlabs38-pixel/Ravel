# Topological first pages: real-history model, not enabled

The Duet full-sort candidate can establish child-before-parent order before
returning any row, but it opens every reachable Commit even for `--limit 1`.
The model measures how many adjacency records a generation-ranked frontier
needs given an *already verified* complete index. Each rank is one plus the
maximum parent rank. A priority queue cannot emit a parent while any unvisited
descendant could still reach it: a discovered frontier node on that path has
a strictly higher rank. Duplicate parent edges count once in the model.

[`git rev-list --topo-order`](https://git-scm.com/docs/git-rev-list/#Documentation/git-rev-list.txt---topo-order)
also uses branch-oriented presentation, which rank order need not match.
The [Git commit-graph design](https://git-scm.com/docs/commit-graph) distinguishes
computed rankings from unknown generations; this experiment has no mixed
known/unknown mode and uses no timestamps.

| Fixture | Reachable Commits | Full-sort adjacencies | Ranked 10 / 100 / 1,000 |
| --- | ---: | ---: | ---: |
| QEMU | 55,397 | 55,397 | 10 / 100 / 1,000 |
| ripgrep | 2,381 | 2,381 | 10 / 100 / 1,000 |
| Ravel | 754 | 754 | 10 / 100 / 754 |

All full outputs contain the exact Git history, with every child ahead of
every parent. QEMU differs from Git's presentation at 100 and 1,000 entries.
This counts logical adjacency reads, not milliseconds, file reads, index
writes, or cursor bytes. A cold rank build still reads the entire graph;
neither lazy verification of unknown entries nor Git-equivalent presentation
was demonstrated. Keep Ravel’s current default. A later opt-in index must
bind its ranks to the exact verified parent edges, remain disposable, and
show gains on a cold control plus repeated windows across moving refs.

Reproduce using complete local Git sources at the anchors in
[the JSONL receipt](GENERATION_FRONTIER.jsonl):
`python3 scripts/generation-frontier.py qemu=/path/to/qemu ripgrep=/path/to/ripgrep ravel=/path/to/ravel`.
