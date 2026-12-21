# Backup, recovery, and offline rebuilding

Plan a recovery around the thing you need to regain: one editable
repository, every named ref, a Project composition, a verified output,
or both the sources and outputs of a historical release. These needs
have different portable formats. Treat the identity you expect and the
archive you receive as separate inputs. Record the expected identity
from the originating system before an outage; a self-consistent archive
is not proof that it is the one you intended.

| Requirement | Format or operation | Intentionally outside scope |
| --- | --- | --- |
| Recreate the exact history of one native revision | `bundle write` and `bundle restore` | Unselected refs, working changes, and local CI policy |
| Recover named branches, role names, and tags | `bundle write-refs` and `bundle restore-refs` | Arbitrary contents of the old working directory |
| Recover published Project refs and native pins | `project bundle-refs` and `project restore-refs` | Local active processes, pending edits, and unrelated owners |
| Recover selected mounted files | Project archive path recovery or remote path projection | Complete verification of omitted paths |
| Recover exact built bytes | Artifact pin backup, release output recovery, or immutable S3 fetch | Permission to approve a protected proposal |
| Rebuild a historical release | Exact source archive plus its archived build inputs | Guaranteed output equality for nondeterministic builds |
| Relocate shared storage while preserving enrolled owners | Verified pool checkpoint | Changes committed or staged after the captured root set |

## Rehearse a named-ref backup with the source unavailable

From a native repository with an existing branch and an immutable tag,
write a new independently stored archive:

```sh
ravel bundle write-refs --into ../notes.rvarchive --compact
ravel bundle inspect-refs ../notes.rvarchive
ravel bundle check-refs ../notes.rvarchive
ravel bundle restore-refs ../notes.rvarchive --into ../restored --packed --checkout
ravel --at ../restored verify --deep
```

`inspect-refs` reads declarations; `check-refs` checks bytes and
reachability without publishing a receiver. `verify-refs` additionally
rehearses restoring every selected ref into disposable scratch.
The editable receiver is explicitly requested with `--checkout`.
Without it, the restored refs can still be read without asserting that
the current filesystem can represent every possible historical entry.
To restore supported relative symbolic links on a fresh active branch,
pass `--checkout --checkout-safe-links` together. The checked targets must
resolve inside that checkout to ordinary files or directories. Unresolved
targets do not become working links, but a metadata-only restore can still
retain those historical entries. In the
[ripgrep holdout](../internal/development/planning/research/exchange/REPOSITORY_LINK_ARCHIVE_RIPGREP.json),
both loose and packed receivers reopened a complete 2,381-Commit
history and restored the same directory link with the original owner
offline. The independent Git exports matched the pinned tip.

Check the exact default and active branch roles and compare expected
branch and tag IDs. Both role names must name real archived branches.
When making a partial backup, choose `--branch` and `--tag`
explicitly and supply an archived replacement role if the original
default or active branch is omitted. An archive that contains one
requested tag is not proof that it contains every local branch.

Defaults for refs, objects, and decoded bytes are independent. If the
backup must exceed one of them, explicitly admit the measured
requirement at both writing and receiving stages. Check available space
for scratch and for the final receiver, and account for the distinction
between logical payload and physical packed storage. An interrupted
fresh restore must not replace an existing directory; inspect the
documented retry or cleanup path rather than adopting leftover scratch.

## Retain a complete Project or an exact increment

Use `project bundle` for a selected published Snapshot with its
portable ancestor closure. Use `project bundle-refs` when the
contract is the full set of published names or a reviewed subset.
For the latter, the named primary ref must be included:

```sh
ravel --at review project bundle-refs --primary main --include-ref main --into "$PWD/base.rvproject"
ravel project verify-bundle-refs "$PWD/base.rvproject"
ravel project restore-refs "$PWD/base.rvproject" --packed --into "$PWD/recovered"
ravel --at recovered project doctor main --deep
```

When exchanging with an older installation, write the explicit
single-frame compact form with `--compact`. In the
[cross-version recovery](../internal/development/planning/research/exchange/PROJECT_ARCHIVE_COMPAT_V010_V020.json),
the public v0.1.0 package restored a v0.2.0 compact archive and v0.2.0
restored the old archive. Both recovered the same Project Snapshot and
selected files with the owners offline. This does not make the new
family-framed encoding readable by older binaries.

An increment is tied to one exact base. Preserve that base offline
and test both independently before discarding a previously known-good
copy. When an exact later archive already exists, create a delta from
the base and target:

```sh
ravel project bundle-delta base.rvproject target.rvproject --into change.rvdelta
ravel project verify-bundle-refs change.rvdelta --base base.rvproject
ravel project restore-refs change.rvdelta --base base.rvproject --into next-project
```

A live delta can also be exported directly from a Project's published
refs. `expand-bundle` is useful when the recipient wants a fully
reconstructed standalone archive rather than immediately restoring it.
When larger budgets are needed, keep the exact base and target
admissions separate: the small increment size is not evidence that the
reconstructed target is small. For ordinary drills, compare exact refs
and component pin identities while the original repositories are offline.

If the request concerns one file rather than an entire owner, consider
`project recover-bundle-paths`. Its receipt is about the selected
bodies, not that the original archive would pass an exhaustive restore.
This separation is useful both when constraining cost and when the
complete archive is unavailable.

## Use the ordinary backup for selective recovery

For a routine `project bundle` or `project bundle-refs`, Ravel starts with
an exact native archive. Small backups keep the raw representation.
For larger backups with sufficient temporary space, Ravel compares a
single-frame compact representation with path-family framing. It keeps
family frames only when they are materially smaller than the compatible
alternative and a full comparison reproduces the canonical bytes.
The command reports the stored representation in its text output. For JSON,
use `project inspect-bundle` to inspect the layout without changing the
exchange receipt. Choose `--raw` or
`--compact` to write the original raw or single-frame representation
for older Ravel tools or when creating the smallest practical scratch
working set matters.

Save the independently observed Project and Snapshot IDs before moving
the archive offsite. This example works with any representation chosen
by the ordinary backup command:

```sh
ravel --at review project bundle-refs --into project.rvproject
ravel project inspect-bundle project.rvproject
ravel project recover-bundle-paths project.rvproject --into restored-files \
  --expect-project PROJECT_UUID --expect-snapshot SNAPSHOT_ID \
  --path engine/Cargo.toml --path image/qoi.h
```

Selected recovery verifies the Project and Snapshot selection, the
native Commit and Tree path, and each requested file body. It does
not verify the remaining backup. For an indexed archive, the JSON
`family_frame_work` receipt reports encoded and decoded work separately
from `verified_payload_bytes`. `--decode-byte-budget` limits total
framed decode, including directory and control data; `--byte-budget`
limits selected native body bytes. Larger frames can use bounded
private scratch instead of retaining a full Blob in memory.

Ordinary `check-bundle`, `verify-bundle-refs`, `restore-refs`, and
incremental backup operations accept indexed archives directly.
When a full reader needs canonical order, prepare enough private
scratch for its bounded reassembly. No full conversion is required
from the operator:

```sh
ravel project check-bundle project.rvproject
ravel project restore-refs project.rvproject --packed --into restored-project
```

Use `frame-bundle` only to deliberately reframe an existing **raw**
archive, or `unframe-bundle` to produce independently checked canonical
raw bytes for a legacy receiver. Neither replaces an existing output.
A narrower projection is not a substitute for rehearsing complete recovery.

### Recover mounted paths directly from an offsite archive

If a backup is already stored as one S3 object, you can recover selected
paths without downloading it to disk first. This requires a family-framed
backup. Check `project inspect-bundle` before uploading; ordinary backup
can select this representation automatically. Use whole-object recovery
for raw and single-frame backups.

For the following example, store the object at
`backups/team/archive-backups/december.ravel` and use the Project and
Snapshot IDs recorded independently when you made the backup:

```sh
ravel remote s3 --endpoint https://storage.example.test --bucket ravel-backups \
  --prefix backups/team project-archive-paths december.ravel \
  --expect-project PROJECT_UUID --expect-snapshot SNAPSHOT_ID \
  --path app/config.toml --path lib/README.md --into recovered-paths
```

The command needs object read permission, not a writable remote or an
initialized Ravel object bank. It checks that each range comes from the
same provider entity and verifies the selected native objects against the
pinned Snapshot. It does not verify omitted payloads or the native archive
footer. Set `--transfer-byte-budget` to cap retrieval before requesting
more data; `--decode-byte-budget` independently caps frame decoding.
The selected files appear together in a fresh destination after verification.

### Verify the entire offsite copy without restoring it

Use the same independently recorded Project and primary Snapshot IDs.
A whole check works with raw, compact, or family-framed Project archives:

```sh
ravel remote s3 --endpoint https://storage.example.test --bucket ravel-backups \
  --prefix backups/team project-archive-check december.ravel \
  --expect-project PROJECT_UUID --expect-snapshot SNAPSHOT_ID
```

The whole check reads and verifies every record and the native footer. Raw
and compact input stream without a temporary archive. Family-framed input
uses a private canonical spool in the system temporary directory or at
`--scratch DIR`. The recorded `canonical_scratch_bytes` is the logical
length of that spool; do not size scratch from the encoded object. The
transfer, typed payload, object and metadata budgets are independent.
This is verification, not a restore rehearsal. Keep a periodic independent
restore test for the exact workflows you count on during a real recovery.

### Publish a verified backup without publishing repository refs

Create an ordinary Project backup, then name its independently recorded
Project and primary Snapshot IDs at publication:

```sh
ravel project bundle-refs --into december.ravel
ravel remote s3 --endpoint https://storage.example.test --bucket ravel-backups \
  --prefix backups/team project-archive-push december.ravel \
  --expect-project PROJECT_UUID --expect-snapshot SNAPSHOT_ID
```

Record the returned `native:ID` selector. Pass it to
`project-archive-check` in place of a direct object name, or to
`project-archive-paths` when the backup is family-framed. Publication checks
a private capture of the encoded archive before uploading immutable
parts. The descriptor appears last, so interruption can leave reusable
parts but does not expose an incomplete archive through the selector.
An exact retry confirms existing bytes and does not upload them again.
This requires a provider that honors conditional writes; readers only
need object read access.

The receiver checks full 8 MiB body parts. A small selected output can
still need most or all parts, particularly when its frame and the
catalog are far apart. If the existing backup is already stored as one
direct S3 object, `project-archive-paths` can request smaller byte ranges.
The receipt separates descriptor bytes from fetched payload bytes.
Neither publication nor checking advances a Project or repository ref.

## Recover a historical release without trusting the old host

Choose the operation by the data you need, not by the size of the
archive or whether the original Runtime is reachable.

```mermaid
flowchart LR
    R["Exact release archive"] --> W["Whole verification"]
    R --> S["Source-only restore"]
    R --> O["Selected output export"]
    S --> B["Fresh offline rebuild"]
    O --> F["Verified requested output bytes"]
```


A static release archive ties its exact source composition to verified
Build Run and output identities. Use `project inspect-release-archive`
to learn the required budgets before reading the payload, then
`project verify-release-archive` to check the whole unit against your
expected release ID. The exporter can select family framing for a
large sealed source when it is materially smaller than the compatible
compact encoding and reassembles to the exact native archive. Request
`project rollout export-generation --compact-source` for the established
compact source format or to avoid seekable reassembly during full restore.
The choice changes the archive's physical identity, not its native
Snapshot or expected artifacts. If only the sources are needed,
`project restore-release-source` restores those pinned native
repositories without asserting all outputs are present. If only an
output is needed, export it into a new directory:

```sh
ravel project export-release-outputs release.rvstatic --expect RELEASE_ID \
  --artifact ARTIFACT_ID --select index.html --into historical-output
```

### Compare two release receipts without their payloads

Keep each expected archive ID independently of its archive. Compare
two releases from the same Project before choosing what to recover:

```sh
ravel project compare-release-archives older newer \
  --expect-before OLD_ARCHIVE_ID --expect-after NEW_ARCHIVE_ID --service site
```

The comparison checks both canonical manifests against those IDs. It
reports changes to source content, Pipeline identity, service artifacts,
and dependencies, including affected dependents. The optional service
selection compares its output paths by recorded content ID, byte count,
and file mode. A mode change can appear even when the file bytes match.
Neither `source.rvp` nor any output files need to be present.

For two releases already stored under one configured S3 remote, use
`ravel remote s3 ... release-compare OLD_ARCHIVE_ID NEW_ARCHIVE_ID --service site`.
Ravel reads the remote marker and the two release descriptors without
requesting source or output parts. The same metadata can therefore be
reviewed before committing to a large restore. This comparison does not
prove ancestry between the releases, recover bodies, or activate a
deployment. Run full verification when you need a recovery guarantee.

### Transfer only the part needed for offline recovery

The same split applies to `remote s3 release-fetch-source` and
`release-fetch-outputs`. The default source transfer restores a native
Project. Select `--capsule` instead to keep the original manifest and
sealed source for moving to an offline machine. The capsule does not
contain archived output bodies. From a configured S3 endpoint:

```sh
ravel remote s3 --endpoint "$S3_ENDPOINT" --region us-east-1 \
  --bucket "$S3_BUCKET" --prefix releases release-fetch-source RELEASE_ID \
  --capsule --into historical-source
ravel project rebuild-release-archive historical-source --expect RELEASE_ID \
  --source-only --service web --plan
ravel project rebuild-release-archive historical-source --expect RELEASE_ID \
  --source-only --service web --trusted-host
```

Replace `web` with a service in the archived release. Selecting one or
more services requires an isolated Pipeline; omit it to rebuild all
services. The selected dependency tasks run as well. With `--plan`,
add `--target-platform windows` (or `linux` or `macos`) to inspect
another host's selected command prerequisites. Planning does not run
a task or check whether its executable is installed on that host.

A source-only rebuild verifies the pin and the full source capsule,
then compares newly verified artifacts against the original output
manifests.
It does not assert that original output bodies are available or intact,
and neither mode authorizes publication. A source-only or output-only
success cannot replace full release verification. Manifest limits,
decoded source admission, aggregate logical artifact bytes, and transfer
budgets apply at their respective stages. For a failed rebuild, request `--failure-logs` to
include bounded tails from the failed tasks in the receipt. Logs can
contain sensitive output; the default leaves them out.

Use `project rebuild-release-archive` on a verified archive when
you also need to test reproducibility. Review and explicitly trust
the recorded build program before running it. A historical build can
run successfully but produce different bytes due to timestamps,
absolute paths, non-pinned tools, or an input outside its declared
closure. The comparison reports mismatched output instead of treating
a successful exit status as equality. A narrower `preview-release-archive`
serves verified static outputs without loading source or rebuilding.

For an isolated trusted-host build whose selected tasks all declare
projected inputs, Ravel can prepare just the union of those paths for
execution. The original source is still verified in full. Normal
rebuilds also verify original output bodies; only explicit
`--source-only` comparisons omit them. The receipt distinguishes the
bytes staged for execution from the archived source size, and the
resulting Run cannot approve a protected update. Tasks that need a
full checkout keep the ordinary capture behavior.

The [executable backup walkthrough](../../scripts/manual-backup-exchange.sh)
runs a native clone and a packed named-ref restore after moving the
source repository offline. It independently checks the output bytes
and the restored exact tag before deleting its disposable inputs.

A standalone artifact or artifact pin backup can supply immutable
payload bytes without its original Run store. Importing a recovered
content pin is not a way to manufacture the Run's provenance or
satisfy a protected update. Keep separate tested procedures for
reconstructing source, restoring output, and re-establishing authority.
