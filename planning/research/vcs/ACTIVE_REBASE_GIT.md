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

### Reuse the freshly built receipt, not a recovered proof

A private typed value now conveys a successfully checked, unpublished
stack to initial journal creation. The planner verified original inputs,
every proposed delta and the final native closure. A deserialized recipe
cannot acquire that type. The executor still independently verifies every
recorded delta and checks the exact branch and journal when applying or
resuming any file change.

Six rotations through all orders of Git, baseline native, and the candidate
kept the same final digest in each cohort. Two-commit native median wall
fell 388→315 ms (5/6) and CPU 285→220 ms (5/6). Twelve-commit native CPU fell
448→403 ms, but wall was noisy (1,211→1,238 ms, candidate faster in 4/6).
This does not establish a longer-stack wall-time gain or Git parity.
The Project integration test also proves an already-published Snapshot
keeps its exact old component pin when its repository branch is rebased.

[Rotated rows](ACTIVE_REBASE_PROOF_REUSE_EXT4.csv) and [binary IDs](ACTIVE_REBASE_PROOF_REUSE_EXT4.meta).
