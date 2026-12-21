# Pack compression holdout, first physical pass

**Decision:** retain the raw v1 production pack. Whole-object compression merits an explicit archival profile, not a default. The result also exposes a separate opportunity in the stock raw read loop.

All trial records were rebuilt and checked against their exact native Blob IDs and input bytes. The physical file includes the full framed record inventory, digest, and index. The stored profile admits a frame only if it saves at least 5% plus room for its framing; individual encodes are capped at 8 or 32 MiB.

| Held inputs | Raw v1 on ext4 | Trial physical allocation | Change |
|---|---:|---:|---:|
| 242 distinct files, three exact Ravel source/test histories | 3,125,248 B | 888,832 B (level 3, 8 MiB cap) | −71.6% |
| Four independently built Linux Ravel executables | 87,310,336 B | 36,737,024 B (level 1, 32 MiB cap) | −57.9% |
| Already-compressed source archives | 811,008 B | 811,008 B | no frames encoded |
| Deterministic independent random files | 9,478,144 B | 9,482,240 B | no frames encoded; one extra physical block |

In eight alternating warm reads the compressed source and executable strata were roughly 1.9× slower than stock raw. Do not treat that ratio as isolated codec cost: the two readers use different payload I/O. The trial's *uncompressed* controls were roughly twice as fast as stock raw, suggesting that the next appropriate control is a matched-buffer comparison against the actual v1 raw reader. No WAN, cold-read, write CPU, restart, or supported wire-format promise is inferred from this experiment.

Run `RAVEL_CODEC_SCRATCH=EXT4 bash scripts/pack-codec-holdout.sh`. Add `RAVEL_CODEC_EXECUTABLES=DIR` to exercise actual ELF files. The held executables were extracted from verified full package builds of `a810c74`, `d78a893`, `549e132`, and `9646d33`. The script uses three content-addressed source archives and a fixed random generator for the controls. Raw rows are in `PACK_CODEC_TRIAL_RESULTS.csv`.
