# Keep four copy workers on ordinary filesystem clones

Phase tracing showed copy and flush dominated actual ordinary clones.
A disposable build varied only the capped worker count, using disjoint
physical shards and the existing per-object and directory durability
barriers. Each measured arm verified its entire independent clone;
no authority, layout or production option changed.

Six rotations covered every order for requested widths 2, 4 and 8.
Both actual histories used the requested count. The 72 MiB single-Blob
and tiny controls still used one worker for every arm. All 72 clones
matched exact receipts, source path bytes/modes and deep verification;
schema 10 and physical metadata allocation were unchanged. The
216 command rows include independent point and deep verification
controls after each clone.

| Fixture / whole clone median | 2 workers | 4 workers | 8 workers |
| --- | ---: | ---: | ---: |
| Ravel, 355 Commits | 4,255 ms | 2,550 ms | 2,957 ms |
| ripgrep, 291 Commits | 979 ms | 659 ms | 444 ms |

Two workers lost all paired wall comparisons to four on both sources.
Eight improved ripgrep in all six pairs, but raised median CPU from
276 to 325 ms. On Ravel it won four of six wall pairs but its absolute
median was slower and CPU rose from 1,120 to 1,465 ms, with peak RSS
rising from 13.9 to 15.1 MiB. The positive ripgrep result and a noisy
mixed Ravel result do not support a broader default. Keeping the
existing policy also avoids extrapolating an ordinary-clone experiment
to packed metadata and Project receivers.

[Exact command rows](PLAIN_CLONE_WIDTH_EXT4.csv) ·
[per-phase traces](PLAIN_CLONE_WIDTH_PHASES.jsonl) ·
[paired comparisons](PLAIN_CLONE_WIDTH_SUMMARY.json) ·
[replayable instrumentation](PLAIN_CLONE_WIDTH_EXPERIMENT.patch).
Apply to `37b6560` and build one optimized all-feature executable
(measured SHA-256
`c6ef98bca62c0536ec8a4832212c3b84b2788689b51ba7071005152218965277`).
Run `python3 scripts/plain-clone-width-holdout.py BIN BIN RAVEL_GIT
RIPGREP_GIT EXT4_SCRATCH NATIVE_METER 6 NEW_PHASE_JSONL --ordinary`.
