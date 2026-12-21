# Verified CI artifact export

On Linux, macOS and Windows, `pipeline export-artifact` writes the
exact recorded artifact into a private sibling first. The exporter
checks its manifest, verifies each payload while copying, preserves
supported file modes, and publishes the completed directory without
replacing an existing path. Each selected output receives its own
file, including repeated payload IDs. A caller never sees partially
written files at the requested path.

A private process cut before publication can leave a staging directory
in the parent. This is not an automatic startup-cleanup protocol or a
power-loss test. Other platforms retain the marked-output fallback.
The backend's internal private materialization is not switched to this
public export route. Neither stored bytes nor Run provenance changes.

Native tests cover a real child exit, a late bad Blob, exact repair,
competing empty and occupied directories, independent files and executable
modes on Unix. A separate CLI holdout captures actual native CI outputs
before measuring complete export. It checks every file, file mode and
artifact ID and refuses identical executables.

On ext4, six alternating pairs per case compared independent optimized
executables. With a real captured 64 MiB opaque artifact, wall medians
were 156 versus 105 ms and CPU 75 versus 60 ms. For 92 small files,
wall medians were 103 versus 68 ms and CPU 18 versus 16 ms. Both layouts
favored the candidate in four of six wall pairs; timing was variable.
Output allocation and verified payload were unchanged. The original
RSS column is not interpreted: the already-inflated Python fixture
masked the child high-water mark. The acceptance reason is the stronger
publication guarantee and elimination of the redundant verification
read, not a universal speedup.

[Raw rows](../../research/ci/ATOMIC_ARTIFACT_EXPORT_EXT4.csv).
For controlled RSS, compile `scripts/s3-holdout-child-usage.c` and set
`RAVEL_HOLDOUT_CHILD_USAGE` to the resulting absolute path before running
`python3 scripts/atomic-artifact-export-holdout.py BASE CANDIDATE ASSET EXT4_SCRATCH 6`.
Stock private revision `5e730c9`, executable
`bbb0dd3c22aece12bf647b9f1d0296846adf9c3621e9683816f49daa22f766c0`;
trial `ce1f2c056529bfeb5ebdebbfa4a72510d153a2d2e8703364096de6ed02b438a0`.

Run output listings, exact single-artifact reads and dependency reads
now share the record-key check. A manifest must match both its own
canonical identity and the recorded output key. An inconsistent or
missing manifest is a data error rather than a silently omitted output.
The storage format and valid artifact IDs are unchanged.

A [metered repeat](../../research/ci/ATOMIC_ARTIFACT_EXPORT_METERED_EXT4.csv)
compared the independently unpacked v14 and v15 candidates, so the
latter includes the Run record-key check. Large-fixture wall medians
were 140 → 88 ms (six of six) and CPU 86 → 53 ms. The 92-small-file
wall medians were 119 → 89 ms (five of six); CPU rose from 21 to 28 ms.
Measured peak was 11,410 → 11,722 KiB (large) and 11,438 → 11,816 KiB
(small). No broad memory benefit is claimed for this change. The
test accepted the same exact artifact IDs, modes and allocated output.

### Report the footprint of one Run

`pipeline artifacts RUN --usage` (add `--project` for a Project Run)
reports logical output occurrences and bytes, distinct expected Blob
bytes, and currently observed named loose-file lengths and allocations
in that Run's runtime artifact pool. Repeated payload IDs count once
for physical observation. Missing and nonregular locations are counted
as unavailable, not followed or adopted. Allocated bytes are omitted
from human output when unavailable.

The report validates manifest records but only stats the payload files.
It does not certify their contents, assign disk blocks exclusively to
this Run, include database/log/deployment space, or give permission to
remove files. Ordinary artifact listings are unchanged.

[Exact realistic proof](../../research/ci/RUN_ARTIFACT_USAGE_PROOF.json):
two independent native Repository/Project schedules each captured a
real 10 MB archive twice and seven additional bytes. Both reported
20,152,513 logical bytes, 10,076,260 unique payload bytes, two observed
files and 10,088,448 allocated bytes. Reproduce with
`python3 scripts/run-artifact-usage-holdout.py RAVEL OPAQUE_SAMPLE SCRATCH`.

A [native fan-out/fan-in proof](../../research/ci/DAG_ARTIFACT_FOOTPRINT.json)
captured the same 10 MB archive in independent producers and joined both
outputs. A warm rerun and a disjoint source edit each reused all three
tasks with separate Run receipts and no growth in the two retained
payload files (30,244,864 allocated bytes). Changing one producer's
input reran it and the dependent join, reused the other producer, and
left four retained files (60,489,728 allocated bytes). The revised
Run's own observed allocation was only 40,329,216 bytes: the rest
belongs to the union of recorded outputs, not to that Run alone.
The first and revised joins were materialized and verified byte-for-byte.
This is storage and provenance evidence, not a timing comparison or
retention permission. Reproduce with
`python3 scripts/artifact-cache-footprint-holdout.py RAVEL OPAQUE_SAMPLE SCRATCH`.

## Runtime artifact inventory

Use `ravel pipeline artifact-census --project --deep` to inspect the
recorded runtime artifact store. Omit `--project` for a standalone
repository, or omit `--deep` to check envelopes rather than payload bodies.
`ravel project doctor --runtime --artifact-storage --artifact-deep`
includes the same inventory beside recorded deployment status, from the
same SQLite read snapshot.

Manifest count, role links, and distinct payload bytes answer different
questions. A Blob may be reused by many Runs, cache entries, or deployment
generations, including desired, serving and prior healthy state. Role
totals overlap; do not sum them into physical usage. Deep mode checks each
distinct referenced Blob once, and admits the total distinct logical
payload bytes before reading any bodies. The default is 4 GiB;
`pipeline artifact-census --deep --verify-budget BYTES` sets an explicit
local read budget, including on a store with individual artifacts above
512 MiB. Metadata-only census does not apply that budget. The physical
scan follows capture and is
advisory. It reports loose file allocation where available, unavailable
and damaged payloads, and loose files outside the captured manifests
separately. None of these observations authorizes deletion or starts a
runner, container, service, or health probe.

The runtime dogfood produced four distinct output payloads across six Run
links. The recorded serving deployments shared two of those payloads;
their three serving links therefore did not count as three stored copies.
The standalone census and attached runtime doctor returned the same
observation. A separate fixture damaged one Blob and withheld another;
deep census identified both without changing runtime rows.
[Exact fixture receipt](../../research/ci/ARTIFACT_CENSUS_DOGFOOD.json).

## Trace an artifact back into Project history

Use `ravel pipeline preview ARTIFACT_ID --run RUN_ID --task TASK`
to serve an already verified task's exact output, optionally with
`--project`. The Run must have succeeded and its task must name the
artifact. `--spool-budget` admits larger outputs through private temporary
storage before the loopback listener opens. No task is rerun, and a
development-only Run still cannot authorize a release.

`ravel project artifact-lineage ARTIFACT_ID` connects exact output
content to its retained task attempts, pinned source Snapshots and
components, locally recorded prepared/published Change Sets, reuse
producers, and desired/last-recorded serving generations. Add
`--history` to include inactive retained generations in the bounded
scan. Output distinguishes unseen history from a negative result when
it reaches a row limit. One artifact can legitimately be linked to
several Runs and Snapshots, or to distinct deployment services.

This checks provenance metadata, not a live route or fresh validation.
For a named rollout, `project rollout trace NAME --deep` separately
checks its retained artifact payloads.

For a complete traversal, run `project rollout trace-artifact ARTIFACT_ID
--retained` and continue with the returned `--after` generation ID.
A page can continue even if it contains no matches. The match limit counts
generations, so two services using the same output are returned together.
The query verifies local release metadata and the matching Snapshot,
without opening the original worktrees or reading artifact payloads.
Each page observes current desired and serving pointers independently;
it is not a live traffic check or a lease across pages.

Where a source was produced by a protected queue, reverse lineage also
joins the local queue operation, its prepared/published/aborted phase and
ordered immutable selections. A Run may already exist for a prepared
queue although the corresponding Snapshot is not published.

## Large outputs with independent budgets

`pipeline run --output-budget BYTES` admits that many logical bytes per
task, after checking all output lengths and before writing any Blob.
The default remains 512 MiB. Outputs are streamed and the same immutable
content and Run provenance rules apply. This flag does not authorize cache
reuse or change deployment budgets.

Use `pipeline export-artifact ID --artifact-budget BYTES --into NEW`
to authorize a separate local copy. S3 artifact push and fetch each
accept their own `--artifact-budget`. S3 selection charges only the
requested output paths, even when the original artifact is larger.
A single Blob still has to fit the chosen remote segment profile.
Signed action capsules and deep census retain their previous bounds.

The local boundary test captured and independently exported 520 MiB
of logical output. The isolated S3 fixture published 528 MiB logical
from 8.25 MiB of distinct payload and restored every output after the
sender went offline. Default or short budgets did not publish a target.

### Capture a full output set with fewer open files

Capture admits the whole output byte budget before copying and retains
each exact opened file. It no longer reserves a directory handle for
every output. After copying, it reopens each parent from the captured
task root and checks that the path still names the same ordinary file.

A task with 128 outputs in separate directories failed after a successful
process exit at a 192-descriptor limit on `0419d9f`. The updated Linux
runner exported all 128 exact files at both 192 and 512 descriptors. Its
artifact ID matched the old runner's successful 512-descriptor control.
The ordinary Linux test suite reproduces the narrower limit.

## Keep an artifact independently of its Run

`ravel pipeline artifact-pin release/demo ARTIFACT_ID` verifies the
complete output before adding a named pin. Use `--project` for a
Project Runtime. The two stores remain independent. `artifact-pins`
lists names and exact content IDs, with `--limit` and `--after` for
paging. `artifact-unpin release/demo --expect-artifact ARTIFACT_ID`
removes only that matching pin. It leaves all bytes and provenance
intact; a name pointing at a different artifact cannot be overwritten.

The census reports explicit pins separately from Run, cache, and
deployment claims. Multiple pins on one artifact do not multiply the
physical footprint. These are local Runtime claims, not compilation
evidence, release approval, an archive, or permission to reclaim
anything. A later collector would still need a shared publication and
reader fence. See [Nix garbage collector roots](https://nix.dev/manual/nix/stable/package-management/garbage-collector-roots)
for the distinction between named roots and ordinary stored objects.

The [real QOI holdout](../../research/ci/RUNTIME_RETENTION_QOI.jsonl)
built equal verified image bytes in standalone and Project Runtimes,
tested independent identical pin names and refused stale deletion.
Unpinning did not remove outputs or change the Run's claim.

### Portable backups of named Runtime pins

`ravel pipeline backup-artifact-pins --pin NAME --pin OTHER --into NEW_DIR`
captures the selected explicit names from one local Runtime view. Add
`--project` for a Project Runtime. The backup consists of canonical
`pins.json` and a compact native `payload.pack`. The aggregate byte budget
admits distinct immutable bodies before copying; two names for the same
artifact don't cause a second payload copy.

With the original Runtime offline, use
`ravel pipeline verify-artifact-pin-backup DIR` to verify every record.
`ravel pipeline recover-artifact-pin DIR --pin NAME --expect-artifact ID
--into NEW_DIR` requires the exact expected artifact and verifies only
its selected bodies before exposing output. `--artifact-budget` admits
larger whole-backup or selected-output work explicitly. Recovery writes
no Run, cache, attestation, or approval record. For either operation
use `--expect-backup ID` with a receipt saved independently to check
the entire manifest, including any recorded rollout origin, before
opening the pack. This is content identity, not a signature or trust
decision. Read the canonical manifest to identify the captured ID
for each named output.

The [real holdout](../../research/ci/RUNTIME_PIN_BACKUP_RAVEL_QOI.jsonl)
built QOI output alongside an 84 MB exact Ravel executable. Both the
repository and Project Runtimes backed up two names as one manifest and
two distinct bodies, refused a too-small budget without publication,
and restored matching outputs byte-for-byte with the original Runtime
directory moved offline.

`ravel pipeline import-artifact-pin DIR --pin NAME --expect-backup BACKUP
--expect-artifact ARTIFACT [--as LOCAL_NAME] [--project]` instead admits
one content-only artifact into an existing repository or Project's Runtime.
The two expected IDs are required, even if the archive names appear correct.
Paths count toward the ordinary selected logical byte limit; identical
payloads are read and retained once. A different existing local pin isn't
replaced. An identical import can be retried.

The manifest and named pin appear in one transaction after exact selected
bodies are durable. An interrupted attempt can leave immutable payloads
without an artifact or pin; retries check and reuse them. Selected restore
does not claim verification of unrelated pack payloads. The imported
content can be exported or served by a new unqualified preview. It has
no Run, action-cache, deployment, source, or approval authority and
cannot be promoted as an existing successful Run.

The [native holdout](../../research/ci/RUNTIME_PIN_IMPORT_RAVEL.json)
recovered two exact executable occurrences as a 148.59 MB artifact
using 74.30 MB of distinct content in each independent repository and
Project receiver. Both exported the same bytes and opened an unqualified
preview after the sender and archive went offline. Both refused the old
Run ID for a Run-qualified preview. Reproduce with
`python3 scripts/runtime-pin-import-holdout.py RAVEL BUILT_RAVEL`;
add `--project` for the independent Project Runtime.

### Restore a whole pin set into an independent Runtime

`ravel pipeline import-artifact-pins DIR --expect-backup BACKUP
[--prefix NAMESPACE] [--project] [--distinct-byte-budget BYTES]` transfers
all the selected backup's names at once. Use the independently saved
backup ID. Before copying, Ravel admits the distinct payload bytes across
the whole set and rejects already occupied names pointing to different
artifacts. During one payload traversal it checks both decoded Blob
identities and the exact encoded pack, then installs every manifest and
name in one transaction. Aliases and shared files use a single stored
body. An identical import creates no additional names.

This operation imports content, not Runs, caches, deployments, or
authority. Interrupted imports can leave checked immutable payloads,
but never a partially visible pin set. Keep the single-pin command for
selective recovery; the batch route verifies all pack bodies. Reproduce
the installed offline workflow with
`python3 scripts/runtime-pin-batch-holdout.py RAVEL BUILT_RAVEL`.
The [real Ravel holdout](../../research/ci/RUNTIME_PIN_BATCH_RAVEL.json)
restored three names and two artifacts with one shared executable after
both source Runtime and backup went offline. A one-byte-short budget
refused before creating a new Runtime.

### Recover exact file bytes across platforms

`ravel pipeline artifact-file ARTIFACT PATH --into NEW_FILE` recovers
one exact output into a new ordinary file, without installing its
original executable permission. The receipt records the original
path, Blob, length and mode separately. This lets Windows extract
bytes from an artifact carrying an executable mode it cannot reproduce.
Use `--project` for a Project Runtime and `--artifact-budget` to
admit a larger selected payload. No bytes are exposed until the
staged file verifies, and an existing output is never replaced.
Use whole or selected tree export when exact host file modes are
required; those operations are unchanged.

The [real Ravel holdout](../../research/ci/ARTIFACT_PORTABLE_EXECUTABLE_BYTES_RAVEL.json)
recovered the 74.30 MB executable bytes with the same independent
SHA-256 as the original, while keeping its executable mode only in
the receipt. Its output was a non-executable ordinary file.

### Export only selected local output files

`ravel pipeline export-artifact ARTIFACT --select PATH --into NEW_DIR`
verifies the original manifest, admits and verifies only the exact named
files, and publishes a new directory containing them. Repeat `--select`
for multiple literal paths. Paths are not globs or directory names.
The projection has its own content identity, and its receipt names the
original artifact separately. Unselected bodies are not verified.
Add `--project` to read from a Project Runtime. Without `--select`,
the existing whole-artifact command and receipt are unchanged.

The same `--select PATH` works on `pipeline recover-artifact-pin DIR`.
Keep `--expect-artifact` set to the original artifact and use
`--expect-backup` to bind the exact archive receipt. This route
neither reads unselected bodies nor opens a Runtime. The projected
identity and byte counts match a local export of the same paths.

The [real projection](../../research/ci/ARTIFACT_PROJECTION_RAVEL.json)
admitted the 12-byte landing file from a 148.59 MB artifact at exactly
12 logical bytes. Direct local and portable backup receipts were equal
in both native receiver scopes. A third run fetched the backup from real
RustFS with its original source and archive offline before recovering
the same exact file. That transport fetched the whole pack; file
projection itself did not read the unselected bodies.

### Capture a static build directory as one declared output

A literal trailing slash explicitly selects an output directory. This is
not a glob. For example, a task can declare `outputs = ["index.html",
"assets/"]` and produce a site with thousands of assets without listing
individual filenames. The artifact retains paths relative to the task
directory, including the directory name. An empty declared tree, an
alias, an overlapping declaration, or a non-regular entry refuses
capture. Symlinks are not followed.

Directory capture admits logical output bytes and the existing manifest
byte envelope before it writes Blob payloads. It does not retain an
open descriptor per file, and it rechecks the admitted paths and file
metadata before the manifest becomes visible. Empty directories are not
artifact entries. The ordinary literal file path and existing artifact
IDs remain unchanged. Older pipeline readers refuse trailing-slash
declarations; older artifact readers may refuse manifests with more
than 128 entries rather than dropping files.

The [real Rustdoc holdout](../../research/ci/ARTIFACT_TREE_RUSTDOC.json)
built Ravel's documentation from a pinned Git source with no dependency
fetches. One artifact retained 1,150 generated site files (28,260,509
bytes), a landing page and a separate checksum file. All site files in the independently
materialized artifact matched the build's SHA-256 list. The real loopback
release served an exact range of the Rustdoc page. A previously installed
reader refused the directory declaration before creating a Runtime. A separate
769-output regression passed with only 64 available file descriptors.

Reproduce with `python3 scripts/artifact-tree-rustdoc-holdout.py RAVEL
RAVEL_GIT_SOURCE FULL_GIT_COMMIT` after setting `CARGO_HOME` and
`RUSTUP_HOME` to a cached Rust 1.85.1 toolchain.
