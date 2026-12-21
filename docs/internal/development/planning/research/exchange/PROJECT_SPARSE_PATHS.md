# Direct Project path export vs clone then select

The same optimized `897e2dd` binary ran both commands. This measures a
specific job: get the exact same chosen file without needing a clone.
The previous application workflow clones all history for the component,
then materializes the chosen path from that full clone. Direct export
does not produce that extra standalone history or its metadata.

Six AB/BA pairs per fixture on ext4, with original worktrees and Project
unavailable. Both workflows used the same immutable filesystem bank and
published pin. Every selected file was byte-identical to the original
Git revision or independently known fixture content. Timed wall and
children CPU cover both operations in the clone-then-select arm.

| Exact selection | Median wall clone→direct | Median CPU clone→direct | Extra allocated native clone |
|---|---:|---:|---:|
| 1,756 B Cargo.toml, 242 actual commits | 7.312 → 0.024 s | 1.280 → 0.006 s | 38.99 MiB → none |
| 20 B notes beside a 9.3 MB opaque binary | 0.122 → 0.010 s | 0.028 → 0.004 s | 9.12 MiB → none |

Both won six of six pairs. Allocation excludes the shared source bank and
the identical selected output. These are task-level comparisons, not an
improvement to full-clone latency, network/WAN performance or live checkout.
Separate native checks prove missing required bytes refuse before publication,
and real RustFS checks cover a small app next to a large segmented sibling
and a selected large streamed Blob.

`python3 scripts/project-sparse-path-holdout.py RAVEL RAVEL_GIT SOURCE_REV OPAQUE_FILE EXT4_SCRATCH`.
See [all paired rows](PROJECT_SPARSE_PATHS_EXT4.csv) and [inputs](PROJECT_SPARSE_PATHS_EXT4.meta).
