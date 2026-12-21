# Attachment staging lease: cost and recovery

An exact child-process cut left a 1 MiB Blob's unpublished attachment in
the private staging shelf. Report-only mode observed its full staged file
length. Cleanup refused both while a writer's shared lease was held and
while an unexpected entry existed. The subsequent explicit disposable
cleanup removed exactly one file, left the donor untouched, and a fresh
attachment read the exact logical Blob. A named registered pack survived
cleanup. Scope: attachment scratch only, not loose-object or pack retention.

The new lock and directory are extra work at attach. Compare actual
attachment on alternating before/after optimized executables, each using
a fresh repository and the same immutable donor on ext4. Every before/after
receipt (identity, bytes, entries, and registrations) matched; verify every
registered pack independently after timing. Six pairs per fixture.

| Source | Pack bytes | Median attach wall before → after | Median CPU before → after |
|---|---:|---:|---:|
| One small Blob | 158 | 8.59 → 8.88 ms | 4.62 → 4.45 ms |
| Actual Ravel source history | 29,651,588 | 57.01 → 56.05 ms | 38.84 → 38.22 ms |

Wall time won 3/6 in each cohort and median peak RSS stayed at 13 MiB.
This supports no reliable speed claim or clear whole-operation regression;
the reason to keep the change is safe staged-file recovery.

`python3 scripts/pack-staging-holdout.py BEFORE AFTER RAVEL_GIT SOURCE_REV EXT4_SCRATCH`.
[Raw pairs](PACK_STAGING_EXT4.csv) and [exact inputs](PACK_STAGING_EXT4.meta).
