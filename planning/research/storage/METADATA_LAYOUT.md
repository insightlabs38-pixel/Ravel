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
