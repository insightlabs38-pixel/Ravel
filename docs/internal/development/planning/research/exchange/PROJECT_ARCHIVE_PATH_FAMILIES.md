# Path-family framed Project archives

This follow-up changes two variables from the held [fixed geometry
experiment](PROJECT_ARCHIVE_SEEKABLE_GEOMETRY.md): records with related source
paths share compression neighborhoods, and narrowly scoped readers fetch only
the relevant exact-ID index pages. Native archive semantics do not change.
Nothing in this experiment is accepted by a shipped Ravel reader.

## Matched working sets

The source of truth is a native named-ref backup. The driver first recovers the
same file selection with native Ravel and compares it with independent Git
objects. The study then reads those typed records through each layout. Results
include the entire stored catalog and directory in storage totals; selective
wire counts include the requested catalog pages, directory and data frames.

| Workload and 4 MiB target | Current native compact or matched control | Type-separated experiment | Path-family experiment | Path-family selected wire |
| --- | ---: | ---: | ---: | ---: |
| Ravel and QOI; 13,363 owner-scoped records | 17.20 MB (matched single frame) | 24.13 MB | 6.27 MB | 2.10 MB |
| Independent ripgrep and zlib-ng; 37,674 records | 37.44 MB (native compact) | 50.27 MB | 15.41 MB | 2.81 MB |

The directory-only type grouping cannot explain the result: it made both
archives larger than the baseline. On the independent history, the target
tradeoff was a stored size of at most 110% of the baseline and selected
encoded bytes of at most 45% of that baseline. Layout selection kept the
level, 8 MiB window, content-size and checksum parameters equal in the model,
and separately recorded the actual current command's compact size.

The independent physical run then stored a real 15,302,117-byte
prototype beside the 37,451,625-byte native compact archive. The selected
record fetch read 2,763,221 encoded bytes across ten catalog pages and
eight data frames; it decoded 31,470,440 bytes and found all ten expected
records. A separate reader decoded each frame once to reconstruct the
canonical archive byte-for-byte, including its native footer. Native
`project check-bundle` independently checked the reconstructed archive.
Raw values are in [first history](PROJECT_ARCHIVE_PATH_FAMILIES_RAVEL_QOI.json),
[independent history](PROJECT_ARCHIVE_PATH_FAMILIES_RIPGREP_ZLIB_NG.json) and
[physical round trip](PROJECT_ARCHIVE_PATH_FAMILIES_PHYSICAL.json).

The [mixed physical control](PROJECT_ARCHIVE_PATH_FAMILIES_PHYSICAL_MIXED.json)
selected the final 91.30 MB Ravel executable, the seeded entropy file,
and source files across two unrelated repositories. The stored result was
55.02 MB versus 64.35 MB native compact; selection needed 26.74 MB encoded
and 121.30 MB decoded. That is a smaller advantage than the source-heavy
trial. The requested binary itself accounted for most decoded work, so the
result does not demonstrate small memory when selecting a large record.
The complete native archive also round-tripped byte-for-byte.

## Reproduce

Use Python 3.11 or later with `zstandard` installed in an isolated
experiment environment. Pass a Ravel binary that supports the existing
native `project bundle-refs` and `recover-bundle-paths` commands, not an
instrumented binary. Use local Git repositories that contain the
pinned objects below. The driver moves only its own disposable imported
repositories out of the way before checking the archive.

```sh
python3 scripts/project-path-family-frame-holdout.py /path/to/ravel \
  --source "search:/local/ripgrep:3e85c6c148fdce38a99ceeb9d2780dc7b03b4a4f:README.md:crates/core/main.rs" \
  --source "compression:/local/zlib-ng:7e623fbf6d6f837afd247b7f2836d95edcacabd8:README.md:zlib.h.in" \
  --physical-prototype
```

Use the same driver with repeated `--mixed-binary /path/to/exec` to add two
successive independent executable bodies and a seeded high-entropy control.
The driver selects the last binary and independently checks it along with
ordinary files. Its report records actual encoded work; decode totals are
not peak RSS or elapsed time. The prototype maps native fixtures and is
not for untrusted inputs or for recovery of valuable data.

## Interpretation and engineering requirements

Each family is an owner, type, and canonical Tree path label. Where a
deduplicated object occurs under several names, the model chooses
the lexicographically smallest path it encountered. The exact record
format is unchanged. The label is a compression hint, not evidence about
path membership. On-disk index entries are addressed by owner and object
ID, and the independent native verification remains the correctness
control. [Git pack-objects](https://git-scm.com/docs/git-pack-objects)
documents a related path-based notion of locality for candidate
selection; [LoopDelta](https://www.usenix.org/conference/atc23/presentation/zhang-yucheng)
illustrates why improved dedup does not warrant extra restore I/O by itself.

A production decoder must bound compressed extent sizes, decoded work,
index retention, and cumulative selected output independently. An object
larger than a normal frame needs a streaming path rather than memory
proportional to the object. The index must never substitute for checking
the exact Project/Snapshot pins, typed rows, or selected payload bytes.
Whole recovery must verify closure and reject partial results before
publication. The evidence supports further implementation and testing, not
a default promotion or replacing the existing compact archive.
