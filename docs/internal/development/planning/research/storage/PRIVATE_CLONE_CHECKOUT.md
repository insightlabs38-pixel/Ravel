# Verify each Blob as a private atomic clone writes its checkout

A complete native clone already has a deeply verified initial ref
before materializing its working tree. Its atomic publication path
used the public materializer's preliminary Blob pass, then independently
verified every Blob while copying it. The supported atomic path now
uses its existing owned TempDir and the checked copy only. Public
exports, non-atomic fallbacks and Project writable workspaces still
use their previous preflight. Every directory check, file flush,
metadata move, final directory barrier and no-replace publication stays.

The new late-corruption test invalidates the second Blob after initial
deep verification. The good file is visible only in private staging,
the bad file never appears, the named destination stays absent and
dropping the stage clears both. Existing two real process cuts, native
materialization, Project and S3 unit routes, strict and no-default
checks passed. Real S3 and hosted platform lanes are separate.

| Six pairs on ext4 | Ordinary wall / CPU | Packed wall / CPU |
| --- | ---: | ---: |
| 72 MiB Blob | 301 → 255 ms / 218 → 173 ms | 418 → 292 ms / 307 → 200 ms |
| 355-Commit Ravel | 2,994 → 2,864 ms / 1,257 → 1,364 ms | 904 → 914 ms / 509 → 505 ms |
| 291-Commit ripgrep | 632 → 611 ms / 275 → 266 ms | 167 → 173 ms / 103 → 104 ms |
| Tiny | 18.7 → 19.2 ms / 7.9 → 7.6 ms | 25.8 → 26.2 ms / 10.1 → 10.9 ms |

All 96 fresh clones and 288 command observations retained exact
transfer receipts, deep inventory, modes, bytes and format floors.
Large clones improved all six wall pairs in both layouts; peak RSS
stayed around 12 MiB. The small and source cases are mixed, so this
is a large-object benefit, not general clone parity.

[Ordinary measurements](PRIVATE_CLONE_CHECKOUT_ORDINARY_EXT4.csv) ·
[packed measurements](PRIVATE_CLONE_CHECKOUT_PACKED_EXT4.csv).
Run the [existing holdout](../../../../../../scripts/packed-ref-fold-holdout.py)
with six pairs, `--ordinary` and `--reverse-first` on the packed arm.
Baseline source `dc9c35b`; optimized native binary digests:
`156dd7af2f331e28d81dff20570423333bb63ff3efd887985fde460c6a2db77a`
and `6e91cfc992258c2a568391015ce1c239cc38d9daa4952d50e5d2ff732ed9be`.
