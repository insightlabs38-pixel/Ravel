# Artifacts, pins, and exact outputs

An artifact identifies a set of output paths, recorded modes and file
contents. A Run says which attempt produced or reused it, from what
input, under which provider. Two Runs can refer to the same artifact
content while having different source, authorization, or outcomes.
The existence of a verified artifact is therefore not evidence that a
different proposal has a fresh passing Run.

## Select verified files

First inspect the artifacts of a particular Run and select an exact
artifact ID. Export writes to a new destination without replacing
existing files:

```sh
ravel pipeline artifacts RUN_ID
ravel pipeline export-artifact ARTIFACT_ID --into "$PWD/result"
ravel pipeline export-artifact ARTIFACT_ID --select report.json --into "$PWD/report-only"
```

Add `--project` for records owned by a Project Runtime. Use
`pipeline artifact-file` when you need exact bytes at one ordinary
file destination rather than an export that applies its recorded
mode. Repeating `--select` can avoid reading or writing other files.
A successful selective export verifies what it exported, not what it
did not read. Keep the artifact ID attached to a published report or
test result; a renamed output directory is not an identity.

Use `pipeline preview` to serve verified static content on loopback
and `pipeline preview-composed` when you deliberately want to serve
disjoint checked artifacts together. The composition refuses conflicting
target paths instead of allowing one output to replace another.
Preview has no release authority. It does not create a build when the
requested artifact is absent.

## Pin content independently of production history

A named pin retains an exact artifact independently of an ordinary
Run record or an active deployment. Use pins for important deliverables
and transfer a verified backup to another location:

```sh
ravel pipeline artifact-pin release-report ARTIFACT_ID
ravel pipeline artifact-pins
ravel pipeline backup-artifact-pins --pin release-report --into "$PWD/report-backup"
ravel pipeline verify-artifact-pin-backup "$PWD/report-backup"
```

Keep the expected artifact identity and the backup identity separately
from the directory. `recover-artifact-pin` can recover an exact pin's
output with the producing Runtime and repositories offline.
`import-artifact-pin` installs a checked payload as retained content in
a different local Runtime. `import-artifact-pins` admits the whole set
only after verifying it; it does not import Runs or deployment authority.
Use the respective S3 `pin-backup-*` commands for a separately stored
portable backup over an appropriately qualified provider. A content-only
import does not let the receiver attest for a producer Run it doesn't own.

`artifact-unpin` removes the named matching retention record, not the
physical bytes. Other Runs, deployments, or pins may still refer to
the artifact. `artifact-census` observes physical usage and recorded
relationships without reclaiming anything. The Runtime does not promise
a general-purpose background collector. Do not treat removing an
ordinary name as a safe signal to delete content files manually.

## Separate the budgets

The normal logical admission for many artifact operations is 512 MiB.
It is a default, not a claim that every operation must refuse larger
content forever. For an intentionally large output, use the run's
supported `--output-budget` and the recipient's separate
`--artifact-budget` where documented. A failed admission cannot be
fixed by reporting compressed bytes when the option measures decoded
logical bytes.

Several accounting units can differ in the same operation:

| Measure | Example reason it differs |
| --- | --- |
| Logical output bytes | Two artifact paths can contain the same bytes and still occupy two logical files. |
| Distinct stored body bytes | Reused verified payloads need not be transmitted or stored twice. |
| Transferred bytes | A selected file may require one enclosing part and manifest rather than a full shared content pack. |
| Installed filesystem bytes | Allocation units, sparse representation, and storage layout change the physical result. |

Inspect manifests before large restores and set your own transfer
limit where supported. Keep enough space for verified staging and the
published outputs. The [store and recovery guides](recovery.md)
describe why partial recovery can succeed when an unrelated archived
body is missing, while a whole archive must still refuse.

## Trace output to evidence

Operators should keep the Run ID, exact source revision or Snapshot,
task name, and artifact ID together. `pipeline artifact-lineage`
follows retained local references back into native Runs, pins, or
standalone deployments; `project artifact-lineage` covers the
Project record. A lineage query reports recorded evidence, not a
new Run or release. When comparing two releases, use the release's
expected ID and inspect both source pins and output identities.

A release-specific backup can combine source and outputs and preserve
their relationship. Use [local delivery](deployment.md) for
preflight, rollout evidence, and verified historical preview rather
than serving whatever path happens to exist in a build directory.
