# Matched active rebase against Git

Compare the supported linear case on actual Ravel history (242 commits),
with an independently advanced upstream and 2 or 12 ordinary topic commits.
A fresh replica of each Git/native template precedes every timed operation.
Both engines publish the same exact tracked paths, file bytes and executable
bits; every paired tree digest agrees. Native deep-verify and the Git clean
worktree/commit-count checks run after timing, not inside the measurement.

Baseline native source `61b4433`, optimized release, and Git 2.56.1 on
ext4. Six alternating pairs per group.

| Topic range | Git wall | Native wall | Git CPU | Native CPU |
|---|---:|---:|---:|---:|
| 2 commits | 25.4 ms | 423.9 ms | 25.0 ms | 298.0 ms |
| 12 commits | 40.0 ms | 1,366.9 ms | 38.9 ms | 521.9 ms |

Git won every pair. The result does not compare interactive, merge-aware,
or conflict-resolution workflows. Native's independent recovery proof,
whole-tree reconstruction and storage durability paths are potential
cost sources; keep the evidence and measure each candidate independently.

`python3 scripts/active-rebase-holdout.py RAVEL RAVEL_GIT SOURCE_REV EXT4_SCRATCH`.
[Raw pairs](ACTIVE_REBASE_GIT_EXT4.csv) and [inputs](ACTIVE_REBASE_GIT_EXT4.meta).
