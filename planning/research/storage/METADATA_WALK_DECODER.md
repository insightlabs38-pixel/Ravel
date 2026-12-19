# Exact closure verification: reuse codec context, not proof

One graph walk may reuse a Zstd decoder for independently checked canonical
metadata records up to 256 KiB decoded. Larger records get a separate context;
raw records and ordinary isolated metadata reads do not allocate a walk codec.
Every visited encoded frame, decoded length, typed native identity and
structural depth is still checked. This does not cache a successful object
verification across walks, use persisted proof, or change the object format.

Ten alternating optimized Linux/ext4 CLI pairs per fixture, warm storage.
All 100 processes produced the same exact JSON verification receipt as the
independent fixture baseline. Process RSS was unchanged at this resolution.

| Fixture | Median wall ms | Median process CPU ms | Lower CPU pairs |
|---|---:|---:|---:|
| Real ripgrep ancestry, 290 commits | 30.98 → 23.04 | 30.55 → 22.78 | 10/10 |
| 512 compressed trees | 38.39 → 34.72 | 38.11 → 34.46 | 9/10 |
| 512 raw trees | 12.02 → 12.19 | 11.82 → 11.96 | 7/10 |
| 12 wide frames, outside cutoff | 17.51 → 16.45 | 17.25 → 16.10 | 4/10 |
| 32 MiB repeated pinned Blob | 21.36 → 21.31 | 21.08 → 21.05 | 6/10 |

The three controls do not establish a separate speedup. Replay with
`python3 scripts/metadata-decode-holdout.py SCRATCH STOCK CANDIDATE RIPGREP_BARE --prepare-only`,
then repeat without the flag. Use a bare local repository with
`compat-holdout` at the pinned SHA in the [fixture metadata](METADATA_WALK_DECODER.meta).
The [raw data](METADATA_WALK_DECODER.csv) records pair order and exact receipt identity.
