# Reuse the decoded Commit in Project verification

Project diagnosis previously decoded each distinct pinned Commit to compare
its expected tree, then decoded it again inside the ordinary exact graph
walk. The walk now compares the pin with the already verified Commit on
first visit. A commit reached as an ancestor before its own scheduled root
is checked just as strictly. Per-repository retention receipts, conflicting
pin rejection, all distinct roots, depth bounds and shallow/deep Blob
verification are unchanged. No proof persists across invocations.

Ten interleaved pairs per mode on ext4, with actual 242-commit Ravel history
plus an independently pinned second repository. Both binaries returned
identical verification reports on the same Project. The dense fixture pins
120 historical revisions in addition to the baseline Snapshots. Eliminating
one path lookup/open and verified decode per distinct pinned Commit follows
directly from the removed pass; OS syscall tracing was not available.

| Published Snapshots | Check | Median wall before → after | Pairs faster |
|---:|---|---:|---:|
| 2 | shallow | 46.6 → 46.7 ms | 5/10 |
| 2 | deep | 70.5 → 67.6 ms | 6/10 |
| 122 | shallow | 51.6 → 49.1 ms | 7/10 |
| 122 | deep | 73.4 → 69.4 ms | 7/10 |

RSS medians were unchanged (13.125 MiB). Timing is noisy, with two large
candidate outliers in the dense shallow run; this is primarily removal of
duplicate IO and validation, not a general latency guarantee. Focused
tests include an incorrect pin first reached through its child, the exact
2/2/1 commit/tree/Blob count and ordinary Project archive/doctor behavior.

`python3 scripts/project-pin-verification-holdout.py BEFORE AFTER RAVEL_GIT SOURCE_REV EXT4_SCRATCH`
reproduces the measurements. The [CSV](PIN_VERIFICATION_EXT4.csv) and
[input hashes](PIN_VERIFICATION_EXT4.meta) preserve the result.
