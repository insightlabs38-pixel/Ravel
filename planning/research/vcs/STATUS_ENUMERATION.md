# Exact worktree status enumeration

The candidate still reads and hashes every expected file, walking each ancestor with no-follow semantics. It borrows the already-open root, uses one scratch buffer per tracked scan, and visits the union of commit, staging and deletion inputs once. Tracked-only status keeps only changed rows; the ordinary untracked pass retains membership rows to avoid labeling clean tracked paths untracked. No file timestamp, directory cache or weaker proof can skip a content read.

Holdout: warm Linux ext4, Rust 1.85.1 debug profile (all features, debug info and incremental off), independently compiled images from baseline `422fe4b` and that tree plus the candidate. The real source fixture uses the exact `422fe4b` Git tree; the wide control has 3,072 512-byte files under 47 two-level groups; the large control has six 2 MiB files. Ten paired CLI timings for each workload alternate order. Dirty changes keep length, remove a file, and the discovery case adds ignored plus untracked paths. Every JSON receipt matched byte-for-byte.

| Fixture | Clean tracked | Dirty tracked | With discovery |
| --- | ---: | ---: | ---: |
| Ravel source | 19.34 → 16.59 ms | 18.61 → 16.46 ms | 18.77 → 18.64 ms |
| 3,072 small files | 57.65 → 44.22 ms | 57.77 → 46.45 ms | 73.07 → 66.60 ms |
| Six 2 MiB files | 13.15 → 12.97 ms | 12.32 → 12.61 ms | 12.52 → 12.27 ms |

Wide-case wins were 8/10, 8/10 and 9/10 respectively. Large-file differences were small and mixed; this is not a claim of faster hashing. The scratch/descriptor-only first trial did not establish a consistent wide-tree gain, so it was not shipped by itself. Raw rows: `STATUS_ENUMERATION_RESULTS.csv` and `STATUS_SCRATCH_CONTROL.csv`. Rerun with `python3 scripts/status-holdout.py --before BASELINE --after CANDIDATE --git-source . --revision 422fe4b --scratch LOCAL_EXT4`; refuse comparisons of identical executables.
