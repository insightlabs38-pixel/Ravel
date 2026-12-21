# Empirical evaluation

Ravel records real workload and control outcomes, not a single headline
throughput number. A qualification names an exact source or executable,
input history, feature/profile, and what was independently checked.
Allocated storage, decoded bytes, transfer bytes, and RSS are different
measurements. Compare like-for-like before attributing a speedup or a
density improvement.

| Workload | Observed result | What was checked |
| --- | --- | --- |
| Large QOI-derived Git history | 1,002,915 objects; about 202 MB packed versus 4.25 GB allocated loose | Independent exact native and Git identities after offline migration. This is one repetitive history, not a general compression ratio. |
| Real QEMU and QOI Project on RustFS | 328,390 native objects and 6.73 GB decoded | Exact independent pins and 13 QEMU Gitlinks after disabling the original owners. |
| 3,160-file real Rustdoc artifact | Median cold upload 30.3 → 5.8 s on loopback RustFS | Same object IDs and 50,094,560 transferred content bytes in matched runs. |
| Select one offsite file | 15.58 MB rather than 74.30 MB encoded archive transfer | The same 12-byte output, using two checked parts. This is a selected-file result, not whole-backup verification. |

[Compact Git evidence](../internal/development/planning/research/exchange/GIT_COMPACT_INBOUND_BRIDGE_QOI.json) ·
[QEMU/QOI restore](../internal/development/planning/research/exchange/S3_PACKED_QEMU_QOI_WHOLE.json) ·
[Rustdoc measurements](../internal/development/planning/research/exchange/S3_WIDE_RUSTDOC_ARTIFACT.md) ·
[Selected S3 receipt](../internal/development/planning/research/exchange/S3_PIN_BACKUP_PROJECTION_RAVEL.json).

An [exact checkout comparison](../internal/development/planning/research/vcs/CHECKOUT_PROJECTION.md)
verified both complete immutable Tree inventories while retaining only
changed file rows. On a pinned Ravel checkout, the single-file switch
median was 126.7 ms before and 51.6 ms after in matched native Linux debug
runs. The 96-file case was 367.0 ms before and 339.0 ms after. The smaller
ripgrep control also improved. These are measurements of the full
checked switch, not a claim about release-build speed on every filesystem.

Negative results also matter. Retained depth-one deltas reduced stored
source history but increased verified read cost and lost on mixed pin
lifetimes; they were not enabled by default.
[Retained-delta evidence](../internal/development/planning/research/storage/RETAINED_DELTAS.md).
A fixed seekable archive geometry lowered narrow decoded work but
significantly expanded full real histories; the normal format was kept.
[Seekable geometry control](../internal/development/planning/research/exchange/PROJECT_ARCHIVE_SEEKABLE_GEOMETRY.md).

A follow-up [path-family prototype](../internal/development/planning/research/exchange/PROJECT_ARCHIVE_PATH_FAMILIES.md)
grouped related histories before framing and loaded exact record index
pages for the selected paths. On the independent ripgrep and zlib-ng
fixture it stored 15.30 MB versus 37.45 MB for the native compact backup.
Four files needed 2.76 MB of encoded input; an independent reader also
reconstructed the complete native archive byte-for-byte and passed the
native full checker. The CLI does not accept the original research wire format. The saved results count bytes, not duration, peak RAM or
unverified regions outside the selected paths.

The [native family formatter](../guides/recovery.md#use-the-ordinary-backup-for-selective-recovery)
uses its own checked wire format rather than the prototype's. The
[native run](../internal/development/planning/research/exchange/PROJECT_ARCHIVE_NATIVE_FAMILIES_RIPGREP_ZLIB_NG.json)
stored 15.40 MB compared with 37.49 MB for the ordinary compact archive.
It recovered the same four files from 2.80 MB of encoded data and
31.62 MB of decoded work. Whole unframing reproduced all 376.98 MB of
canonical bytes after the original archive and both imported repositories
were unavailable. Both staged conversions survived an observed interruption and clean retry.
The whole-archive checker and one-byte-short
selection control passed. This is a source-heavy case, not a general
compression ratio.

The [mixed native trial](../internal/development/planning/research/exchange/PROJECT_ARCHIVE_NATIVE_FAMILIES_MIXED.json)
included two actual Ravel executable revisions. The same backup stored
51.26 MB versus 62.37 MB compact. Selecting a 91.99 MB executable as
well as three source files read 25.08 MB encoded and decoded 120.65 MB.
That is a smaller storage gain and considerably more decoded work. The
native full archive still reconstructed byte-for-byte.

The [evidence archive](../internal/development/planning/research/) includes
reproducers and controls where they exist. Re-run the harness on the exact
source, provider, and workload you intend to compare. Loopback transfer
is not a WAN estimate; dedicated stress inputs are not ordinary user
latency.

Ravel's family format and the upstream
[Zstandard seekable format](https://github.com/facebook/zstd/blob/dev/contrib/seekable_format/zstd_seekable_compression_format.md)
both use independent compressed frames and a seekable directory. The
Ravel directory maps typed Project owners and object records, rather
than just offsets in a continuous byte stream; the formats are not
interchangeable. Family reassembly must still satisfy the canonical
Project archive verifier before its contents become ordinary native
repository state.

For sealed release sources, the
[adaptive-format trial](../internal/development/planning/research/exchange/ADAPTIVE_SEALED_RELEASE_SOURCE.json)
reduced the encoded source from 11.59 MB to 4.51 MB on a repetitive
historical input and from 30.32 MB to 23.30 MB on a mixed executable and
source workload. Both used the same pinned Ravel and QOI histories.
A seeded high-entropy control kept the compatible compact encoding and
the same exact archive identity. In the mixed case, RustFS served three
verified source parts; a retry reused all three, and an offline rebuild
reproduced the exact output. The two-file selective check read about
898 KB encoded and verified 21,605 payload bytes. These figures measure
archive size and admitted read work, not general performance.

## Exact change tracing across histories

`ravel trace-change COMMIT` separates ancestry from matching edits applied
under different Commit IDs. It can report exact copies, containing
changes, exact inverses, or more limited fragment matches. Whitespace in
the actual edited lines is preserved; unlike Git's ordinary
[stable patch ID](https://git-scm.com/docs/git-patch-id.html), Ravel's
comparison does not deliberately strip whitespace. It is an advisory
structural comparison, not a claim of behavioral equivalence or release
approval.

On the [zlib-ng history](https://github.com/zlib-ng/zlib-ng), the
[real receipt](../internal/development/planning/research/vcs/ZLIB_NG_EXACT_CHANGE_TRACE.json)
examined 4,098 Commits and 156 heads. It reproduced the exact copied
changes on `develop` and `next-stable`, distinguished the original on
`2.3.x`, and found no exact copy on the three older release branches.
Independent Git ancestry and zero-context patch IDs corroborated both
copies. This observed single debug run computed 77 full patch identities
after exact path checks; it is not a portability or latency guarantee.

## Declared inputs in an offline rebuild

A [two-owner QOI rebuild](../internal/development/planning/research/deployment/PROJECTED_OFFLINE_RELEASE_REBUILD_QOI.json)
verified its full archived source before starting a new isolated Run.
The selected codec tasks needed 21,379 bytes from three mounted files.
They reproduced the same artifact without copying an unrelated
138,479,344-byte file into the Run's capture. The original repositories
were offline. A full rebuild correctly reported a missing tool needed
by a different service. The result demonstrates narrower execution
capture, not a partial archive-verification shortcut or a speed claim.

A [source-only RustFS recovery trial](../internal/development/planning/research/exchange/SEALED_RELEASE_SOURCE_RUSTFS.json)
preserved 10,525 native source objects, including a historical 72 MiB
file, in an 11,590,572-byte sealed source transfer. The full release
fetch refused after an original output was removed. The source-only
transfer recovered both verified parts; a second transfer reused both
and downloaded no payload. A fresh offline Run reproduced the expected
artifact exactly without recovering the missing original output. This
does not establish that the original output was available or that
either Run could authorize publication.

The [focused Project trial](../internal/development/planning/research/ci/FOCUSED_OFFLINE_PROJECT_RAVEL_QOI_ZLIB.json)
built the same QOI artifact from an exact Ravel, QOI, and zlib-ng
Snapshot. It captured 19,011 bytes from two declared paths while the
unaffected zlib-ng owner was offline. An ordinary full Run refused
that unavailable composition. This is a narrower development Run,
not evidence that the omitted repository or a full release verified.

## How to reproduce a comparison

1. Record the exact source and packaged executable. A source checkout
   can have a newer CLI than the binary actually being timed. Save
   `ravel --json build-info` and the binary hash alongside the result.
2. Record where each input comes from. For migration, preserve the Git
   format, exact ref IDs, an ordered parent digest, and whether explicit
   local donor stores were involved. For archive recovery, disconnect
   the originating repositories when the claim is a standalone restore.
3. Use the same inputs, budgets, and verification in both arms. If one
   arm opens only a selected file while the other verifies a full
   archive, report the scopes separately rather than calling that a
   change in whole-archive speed.
4. Run multiple interleaved trials for performance and report the
   distribution or paired observations. Label single-run observations
   as such. Record filesystem type, cache assumptions, provider and
   network topology, and the actual host profile.
5. Independently check results: strict Git verification and ancestry
   for interoperability, exact output IDs and actual contents for CI,
   complete published ref IDs and byte verification for recovery.
   Important refusal, interruption, and restart controls should
   verify that the previous state remains authoritative.

For example, the [QEMU pack-reuse pairs](../internal/development/planning/research/storage/PACK_REUSE_QEMU_PAIRS.jsonl)
tested the same native tip, pack identity, and 6.72 GB of decoded
content. Four trials, two per arm, gave median elapsed times of
80.8 s for the stream-and-build route and 52.4 s for reusing the
verified pack. That is evidence for one large offline filesystem
clone, not a CI or WAN throughput estimate. The small number of
pairs does not characterize variability on other disks.

The [QEMU Git exactness receipt](../internal/development/planning/research/exchange/GIT_QEMU_V210_EXACT.json)
documents a full historical workload with 55,397 commits and 327,331
Git objects and checks ordered parents and strict Git verification
independently. The million-object QOI-derived workload exercises higher
object cardinality but is derived from a much smaller real source and
has deliberately repetitive structure. Use both types of workload:
the former reduces overfitting to manufactured paths, while the latter
tests scale boundaries that are difficult to exercise repeatedly.

## Experiment on combinations without publishing them

A first-parent bisection answers a different question from composition
testing. The former locates a boundary in a line of observed revisions;
the latter selectively varies independently pinned component inputs in
a controlled experiment. Ravel records which configuration and
provider ran, and keeps each experiment in an independent ledger, so
the test does not manufacture a Project publication or a protected
approval.

Prepare exact good and bad Snapshot anchors and qualifying fresh Run
evidence on the same relevant pipeline and provider. The following
example intentionally costs up to 48 fresh executions; choose a budget
that fits the workload:

```sh
ravel --at review project bisect-composition --good GOOD_SNAPSHOT --bad BAD_SNAPSHOT \
  --run GOOD_RUN --run BAD_RUN --task verify --pipeline pipeline.toml --component app \
  --provider trusted-host --adaptive --disjoint --repeats 2 --budget 48 --into analysis-ledger
```

Choose the received exact Run IDs independently. The `--resume` path
reuses checked observations from this exact ledger; it does not assume
a renamed pipeline or changed anchor is equivalent. A compact ledger
can discard private task checkouts after conclusive Runs while retaining
evidence and inconclusive checkouts. Choose a normal ledger if you need
the full experimental working directories.

A combination can pass even if a subset failed, or vice versa.
Repeated disagreement is evidence of uncertainty, not an instruction
to select a favorable result. The recommended pins are the chosen
largest **observed** passing candidate under the search and budget,
not a proof that no larger safe combination exists. The
[manifest-change holdout](../internal/development/planning/research/project/BISECT_MANIFEST_DOGFOOD.json)
makes an actual task fail when a support mount moves and tests exact
historical inputs rather than retroactively substituting a current
manifest. For pending Changes, queue triage applies the same discipline
to exact speculative selections before any protected validation.

## Hold weaker alternatives instead of moving the default

The independent parity checks matter because a faster parser can read
a narrower subset, a faster verifier can prove fewer bytes, and a
smaller archive can defer work to every reader. Retained depth-one
deltas and fixed seekable geometry are useful examples of why a
positive narrow benchmark need not become a default. For a new
profile, write down the situations where you would keep the incumbent
and check both warm and cold paths. Preserve measured negative results
and the explanation for not shipping them. Treat an optional
experimental profile as distinct from production support until it has
appropriate correctness, interruption, memory, and interoperability
evidence.

Bounded parallel deep proofs retain no more than 2,048 pending Blob IDs
in a wave, with a maximum of eight byte-verification workers. They still
check every distinct body and return an error for the first failing body
in traversal order. Three interleaved debug trials per arm gave median
full-revision verification of 1,543 to 1,008 ms for packed Ravel and
487 to 357 ms for loose ripgrep; whole-verification receipts were
identical on both arms. The [record](../internal/development/planning/research/storage/BOUNDED_DEEP_PROOF.json)
and [fixture](../../scripts/bounded-deep-proof-holdout.py) identify the
exact histories and build hashes. These warm local results do not
measure cold disks, network storage, or reduced verification coverage.
