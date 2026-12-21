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

## Reframe an archive for selective retrieval

The family-framed representation is opt-in. It does not change Snapshot
or object identities, the normal raw format, or the behavior of
`--compact`. It puts records from related source paths near one another
and stores an owner-and-object catalog in independently readable pages.
This can make a source-heavy history both smaller and less costly to
read when you need a few files. A history dominated by large binaries
may have less to gain.

Start with a **raw** native archive. Omit `--compact` when you generate
the source; a compact file is not the input to `frame-bundle`. Save the
independently observed Project and Snapshot IDs before moving the
archive offsite:

```sh
ravel --at review project bundle-refs --into "$PWD/project.rvproject"
ravel project frame-bundle project.rvproject --into project.rvfamily
ravel project recover-bundle-paths project.rvfamily --into restored-files \
  --expect-project PROJECT_UUID --expect-snapshot SNAPSHOT_ID \
  --path engine/Cargo.toml --path image/qoi.h
```

A selected recovery verifies its exact Project and Snapshot selection,
the native Commit and Tree path, and each requested file body. It does
not verify the remaining backup. In JSON, `family_frame_work` records
encoded and decoded work, while `verified_payload_bytes` counts selected
native bodies. `--decode-byte-budget` limits total framed decode,
including directory and control data; `--byte-budget` limits selected
body bytes. The two numbers answer different questions. Objects larger
than the normal frame target can use a private scratch file beneath the
destination's parent, whose free space still matters.

For complete recovery, expand and deep-check the native bytes, then
use the ordinary restore flow:

```sh
ravel project unframe-bundle project.rvfamily --into project-rebuilt.rvproject
ravel project check-bundle project-rebuilt.rvproject
ravel project restore-refs project-rebuilt.rvproject --packed --into restored-project
```

Neither conversion replaces an existing output. Framing uses temporary
space to reconstruct and independently verify the full native archive
before exposing the framed output. Unframing streams each data frame
once into an unpublished native destination and verifies the exact
closure before renaming. Keep the canonical backup if older tools need
to read it, and do not assume a smaller framed file implies that full
verification uses less disk space or completes more quickly.

## Recover a historical release without trusting the old host

A static release archive ties its exact source composition to verified
Build Run and output identities. Use `project inspect-release-archive`
to learn the required budgets before reading the payload, then
`project verify-release-archive` to check the whole unit against your
expected release ID. If only the sources are needed,
`project restore-release-source` restores those pinned native
repositories without asserting all outputs are present. If only an
output is needed, export it into a new directory:

```sh
ravel project export-release-outputs release.rvstatic --expect RELEASE_ID \
  --artifact ARTIFACT_ID --select index.html --into historical-output
```

The same split applies to `remote s3 release-fetch-source` and
`release-fetch-outputs`. A source-only or output-only success cannot
replace full release verification. Manifest limits, decoded source
admission, aggregate logical artifact bytes, and transfer budgets
apply at their respective stages. The operator must authorize a
larger workload expressly rather than inferring an unlimited budget
from one selected successful restore.

Use `project rebuild-release-archive` on a verified archive when
you also need to test reproducibility. Review and explicitly trust
the recorded build program before running it. A historical build can
run successfully but produce different bytes due to timestamps,
absolute paths, non-pinned tools, or an input outside its declared
closure. The comparison reports mismatched output instead of treating
a successful exit status as equality. A narrower `preview-release-archive`
serves verified static outputs without loading source or rebuilding.

The [executable backup walkthrough](../../scripts/manual-backup-exchange.sh)
runs a native clone and a packed named-ref restore after moving the
source repository offline. It independently checks the output bytes
and the restored exact tag before deleting its disposable inputs.

A standalone artifact or artifact pin backup can supply immutable
payload bytes without its original Run store. Importing a recovered
content pin is not a way to manufacture the Run's provenance or
satisfy a protected update. Keep separate tested procedures for
reconstructing source, restoring output, and re-establishing authority.
