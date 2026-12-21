# Physical feasibility: grouping immutable Tree and Commit files

Fresh packed clone groups Blobs but still publishes Trees and Commits
as separate files. Test two disposable layouts containing the same
existing wire bytes: flat records with a sorted fixed-offset side
index, and SQLite WITHOUT ROWID keyed by the same native object ID.
Neither joins the live catalog; no production object moves or retires.

The flat design borrows the separation of locator and record bytes
from [Git's pack format](https://git-scm.com/docs/gitformat-pack).
[Fossil](https://fossil-scm.org/home/doc/ff94437a7cac7e71/www/tech_overview.wiki)
is precedent for an artifact database, not a claim about this SQLite
layout. SQLite's [WITHOUT ROWID documentation](https://www.sqlite.org/withoutrowid.html)
also identifies large rows as a tradeoff. Here both layouts store the
already-encoded bytes without any new codec or delta logic.

| Deep-verified fixture | Metadata rows | Loose allocated | Flat allocated, incl. index | SQLite allocated |
| --- | ---: | ---: | ---: | ---: |
| Ravel, 355 commits | 2,400 | 10,387,456 B | 2,756,608 B | 4,055,040 B |
| ripgrep, compatible 290-commit prefix | 858 | 3,514,368 B | 454,656 B | 577,536 B |
| One-file control | 2 | 8,192 B | 8,192 B | 8,192 B |

Exclude shard directories from the loose figure, and charge all flat
data/index and the SQLite file. Count actual allocated filesystem
blocks. Source identities and typed counts match the separate native
deep verification. Each sampled read checks exact wire bytes against
the same source. Six balanced orders of all three layouts:

| Wide randomized lookup | Loose median | Flat median | SQLite median |
| --- | ---: | ---: | ---: |
| Ravel | 18.37 ms | 6.57 ms | 13.62 ms |
| ripgrep | 5.45 ms | 1.86 ms | 2.85 ms |
| Tiny | 15.4 µs | 20.0 µs | 73.1 µs |

Flat won 6/6 on each wider history, also 6/6 on repeated lookups among
32 selected records. A freshly opened single point favored loose
(roughly 9 µs versus 21–23 µs flat; page cache warm). These are
Python exact-wire driver measurements, not native decode, CLI or
cold-disk claims. The two larger histories justify testing flat with
the actual typed reader. A tiny default or replacing a live pool is
not justified. The next native trial must charge pack/index validation,
per-read canonical proof and checkout/verification before promotion.

[162 timed rows](METADATA_LAYOUT_EXT4.csv) ·
[build and allocation receipts](METADATA_LAYOUT_EXT4.jsonl).
Run `python3 scripts/metadata-layout-holdout.py RAVEL GIT_SOURCE EXT4_SCRATCH BRANCH PIN LABEL`.
Use Ravel `develop` at `71018a3e02d402313719e7084872696acadbfc46275ba58c91722aa4f68102f9`
or the already qualified ripgrep `4ee6dbe422f05025a26388a8a863ba4b99e43bb7`
on a branch in a private donor. Use label `tiny` for the generated
control. Binary is the exact v16 full Linux build `a977bce`.

## Native verification trial

A private single-file pack included all index bytes and validated its
sorted typed locators and record extents on **every** opened sample.
Each lookup ran the same Ravel typed decoder, canonical identity and
graph checks as loose storage. Native Blob reads stayed on the same
pool and were either envelope checks or full deep reads on both arms.
Every decoded Tree/Commit and exact typed graph inventory matched.
This test did not attach a pack to any repository.

| Eight alternating ext4 pairs | Ravel loose → grouped | ripgrep loose → grouped |
| --- | ---: | ---: |
| One fresh point, page cache warm | 15.4 → 57.4 µs | 15.8 → 32.3 µs |
| Full graph, checking Blob envelopes | 39.85 → 30.44 ms (8/8) | 9.05 → 5.74 ms (7/8) |
| Full graph, streaming and verifying Blobs | 67.33 → 57.51 ms (8/8) | 14.49 → 11.30 ms (8/8) |

The native packs retained 2,764,800 B for Ravel and 454,656 B for
ripgrep including headers and indexes, versus 10,387,456 B and
3,514,368 B loose. Private builds took 29.9 ms and 14.7 ms, respectively.
The two-record control has quantized disk allocation and is not a
basis for choosing a new default. [144 native rows](METADATA_PACK_NATIVE_EXT4.csv)
include all original pairs. [Build counts](METADATA_PACK_NATIVE_BUILD.csv).

The replayable [optimized native trial](METADATA_PACK_NATIVE_EXPERIMENT.patch)
applies to `d2e194e538bd220570b7dbb6e30fef7748c1ed685cda7585d09c61cdca24d5f3`.
Run the patched `scripts/native-metadata-layout-holdout.sh` with the
exact earlier CLI, both local Git donors and a private ext4 scratch
directory. The results justify a separately fenced, fresh-receiver
trial; they do not yet establish clone performance or platform parity.
