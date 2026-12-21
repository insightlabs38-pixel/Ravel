# Coherent local Project static rollout

A static rollout serves all selected service artifacts from one published Snapshot and one successful full Run. Each selected artifact needs a root `index.html` and is served at `/SERVICE/index.html` through one loopback listener. Direct GET/HEAD and artifact-relative paths are supported; no external hosting or dynamic backend is implied.

```sh
ravel project rollout init site --port 8910
ravel project rollout promote site release.toml --snapshot SNAPSHOT --run RUN
ravel project rollout serve site
ravel project rollout status site
ravel project rollout retry site --expect FAILED_GENERATION
ravel project rollout rollback site --expect CURRENT_GENERATION --to PRIOR_GENERATION
```

Use the same strict release-service definition documented in PROJECT_RELEASE_PLAN.md. Follow-up promotion requires `--expect CURRENT_GENERATION`. Only `migration = "none"` is eligible; manual or irreversible migration is not executed or rolled back.

The supervisor independently verifies and bounds all artifacts before switching the single in-memory route map. A corrupt candidate changes neither old service's route, and restart reloads only verified complete generations. The desired pointer is a compare-and-swap transaction. Serving status is the last observed generation, not a heartbeat or a guarantee the foreground supervisor is running. During warmup the listener may wait while reading a candidate; the bounded static profile is intentionally not a high-throughput gateway. If a temporary verification problem has been repaired, explicit retry rechecks that exact desired generation and keeps the previous complete map until it verifies. It cannot retry a stale or healthy generation and creates no new generation. Rollback verifies the old immutable artifacts again and cannot undo mutable state. The separately qualified backend mode is documented in PROJECT_BACKEND_ROLLOUT.md; this static path never opens a Docker provider.

### Foreground lifecycle

The Project static supervisor shares the standalone blocking HTTP path and independent event reconciler. New desired generations, explicit retry/rearm, and matching successful Runs advance durable runtime epochs; a local Project ref publication also hints to listeners of that exact ref. Ref observations and runtime admission are re-checked at startup and across lost hints. This is a same-binary foreground process, not a required daemon or a Docker backend claim.

Follow validation is expensive outside the transaction. At final admission it takes a short Project authority reservation and rechecks the exact followed ref before committing the runtime desired CAS. A stale candidate cannot claim the desired slot or be recorded as a failed attempt for a different ref. HTTP serves complete immutable sets of mounts; a stalled request holds its original generation, and corrupt new content preserves all healthy mounts. Tests exercise a live full Run after supervisor startup, unrelated ref filtering, a stale exact Snapshot with equivalent content, rollback, and interrupted serving recovery.

### Shared bytes within one verified generation

Pure static Project composition stores one checked body for repeated
Blobs of at least 64 KiB in the same generation. Every route retains its
own path and declared length, and the existing 32 MiB aggregate limit
still charges each logical path. Equality is by exact native identity,
not filename. An invalid cached length refuses; a later generation or
restart starts with an empty memo and independently verifies from disk.
A damaged new source cannot replace previously verified routes. Standalone
preview and the mixed backend/static path do not share bodies this way.

Three service routes using the same actual **9,797,564-byte** earlier
Ravel archive as a download retained **29,392,809 → 9,797,681 bytes** of
payload, with every output digest and media type equal. An independent
quiet sequence of eight alternating optimized pairs took **20.00 → 6.51 ms**
median for composition (8/8 faster). Disjoint real-size and 8 KiB shared
controls were effectively flat in the repeat. The initial cohort overlapped
a package build and remains in the raw data rather than being silently
dropped. These are retained body bytes and construction time, not
whole-process RSS or serving latency.

[Raw paired measurements](../../research/deployment/STATIC_ASSET_SHARING.csv).
Reproduce with the exact `62cf38e` full archive
(SHA-256 `635dd4916d2a769a0bde6fe03e76e51010af04186e8215a91b524a2b1cb61131`),
`RAVEL_STATIC_CORPUS` and `RAVEL_STATIC_BENCH_DIR` set:
`cargo test --locked --release --all-features --lib real_static_asset_composition_holdout -- --ignored --nocapture`.

### Several routes from the same verified Artifact

A composition verifies and decodes an identical immutable manifest once.
Each route still has its own path checks and counts in full against the
existing logical budget. A new load rechecks the stored manifest. With 32
routes from the same small Artifact, actual protected promotion used
14.03 → 9.10 ms process CPU in all eight pairs; all served bytes and release
identities matched. See [holdout and limits](../../research/deployment/PREVIEW_MANIFEST_REUSE.md).

## A single foreground static Project session

Configure a Project rollout follow rule for an exact published ref and
pipeline. Then start the matching CI watch and loopback listener together:

```sh
ravel --at PROJECT project rollout supervise RELEASE pipeline.toml \
  --component app --trusted-host
```

Use `--docker` instead for an explicitly trusted digest-pinned Docker
pipeline. This runs the existing native watch and static reconciler in one
foreground Ravel process. It reserves the listener before starting a Run
and requires an armed, already registered follow rule. An existing watch
of the same rule or a listener on the same port prevents a competing
session. It does not add a daemon or grant new publication authority.

Only exact successful watched Runs become eligible for the existing
rollout policy. Failed Runs do not replace the last healthy bytes.
`--requests N` is useful for foreground demonstrations: the listener
stops after the requested count and drains the current CI step without
starting another. For programmatic launchers, `--drain-on-stdin` provides
an explicit local control pipe. Keep its writable end open while active;
write a byte or close the writer to stop accepting requests, finish
already-admitted HTTP/CI work, and release the listening port. A request
limit can end the session even when the launcher's pipe remains open.
The option does not signal other processes or remove existing Runs or
rollout records. Abrupt termination still relies on durable recovery.

## Why these bytes are recorded as serving

`ravel project rollout trace local [--generation UUID] [--deep]` follows
the recorded generation through its release, exact Project Snapshot and
component Commit pins, successful full Run, and each service's task attempt
and artifact manifest. With no UUID it lists desired and last-recorded
serving generations, deduplicating when the IDs are equal. The independently
read followed Snapshot is an observation, not a guarantee that the process
has activated it. An explicitly selected historical generation is not
promoted. The same command can inspect recorded backend generations.

The default reads no artifact payload bodies. `--deep` can report verified,
missing, or unreadable/invalid bodies while retaining the provenance lines;
a mismatched Run, release or artifact manifest instead fails. The result
does not launch a provider, check live routes, or grant deployment authority.

## Reproduce a historical static release offline

Use `ravel project rollout export-generation NAME --generation EXACT_UUID
--into NEW_ARCHIVE`. The package retains that generation's exact published
native source closure, semantic pipeline definition, recorded release and
Run identities, and independently verified output trees. A shared artifact
is exported once. It is a private archive by default, not a live deployment
or a signature, and does not include ambient credentials, runtime databases,
or backend environment settings. Its tracked source history and outputs
can themselves contain sensitive project material.

`ravel project verify-release-archive ARCHIVE --expect ARCHIVE_ID
[--restore-project NEW_PROJECT]` works without the sender. It checks the
expected package ID (when provided separately), release identity, artifact
membership, every output's bytes and mode, and the native source history.
The optional restore creates a separately owned source Project with no CI
or deployment authority. This restores neither the external machine state
nor a serving route. The output files are already available in the archive.

Use `ravel project inspect-release-archive ARCHIVE --expect ARCHIVE_ID`
to read only the bounded canonical manifest. It reports sealed source wire
bytes and total logical output bytes (including repeated service routes),
and flags when the default budgets need explicit overrides. It works from
the manifest alone, but does not verify payloads, estimate decoded source
objects, or authorize publication. [Real admission receipt](../../research/deployment/RELEASE_ADMISSION_RAVEL_QOI.json).

When only source is needed, `ravel project restore-release-source ARCHIVE
--expect ARCHIVE_ID --into NEW_PROJECT` requires the exact manifest and
sealed source file, but not the output bodies. It independently verifies the
source hash, Snapshot, recorded pipeline configuration and every retained
native object before exposing the Project. Add `--packed-source` to write
fresh independent packed pools. This is source recovery, not full release
verification or rollout approval.

Full source recovery reads the encoded capsule once and stages a single
native Project beside the destination. The encoded seal, original Project
and Snapshot, configuration, and every native object's identity are checked
before the destination becomes visible. No second recovered Project or
copy of the encoded capsule is kept. The verify-only command uses a disposable
native Project and leaves no recovered source behind.

Use `--packed-source` on offline verification or historical rebuild to
stream the same sealed source directly into independent packed repository
pools. It retains the release ID, archive bytes and exact admission rules;
only the physical receiver changes. The optional receipt records that
placement. Planning still does not execute tasks; a rebuild still needs
an explicitly chosen provider and grants no publication authority.
A [real Ravel/QOI release](../../research/deployment/PACKED_RELEASE_SOURCE_RAVEL_QOI.json)
restored 10,525 exact objects, matched a retained 72 MiB historical input
byte for byte, and rebuilt the original output with the sender offline.

The [two-repository holdout](../../../../../../scripts/release-source-restore-holdout.sh)
used exact Ravel and QOI source plus an existing 11 MiB package. Across
three interleaved runs per arm, median local restore fell from 199 to
102 ms and the extra 11,913,660-byte capsule copy disappeared. All six
restored trees and receipts matched. These are fixture results on one
host, not universal throughput or disk claims.

For the reverse question, `ravel project rollout trace-pin --repository UUID
--commit COMMIT` shows recorded desired or serving generations whose
verified Snapshot pins that exact independent repository Commit. Add
`--retained` for inactive generations and use the reported `--after` cursor
with the same query to continue, including past an empty page. The output
reports recorded state, not live endpoint health, and does not open the
source repositories or read artifact bodies. Each page is a local metadata
observation; newly concurrent generations can appear on a fresh query.

## Preview an exact historical release offline

`ravel project preview-release-archive ARCHIVE --expect ARCHIVE_ID
[--service SERVICE] [--artifact-budget BYTES]` serves archived files on
loopback, mounted under their service names. Repeat `--service` to select
several routes; omit it to preview all archived routes. For a finite
rehearsal use `--requests N`. It works for ordinary and compact archives.

Ravel checks the exact manifest and budgets the selected logical output
before verifying and sealing the bytes into an anonymous local spool.
Selected output can be previewed without the source capsule, original
Project or CI Runtime. This is a historical output view, not a recovered
source proof, a rerun, or an active deployment.

## Private Changeset preview

Prepare the Change Set to obtain its immutable proposal ID. Run
`ravel project preview-proposal OP --pipeline pipeline.toml --component APP
--task BUILD --trusted-host` (or explicitly select the matching `--docker`
provider). It builds the exact proposed pins and announces a loopback URL
only after verifying the selected static artifact. The candidate is fixed
for that session; neither dirty worktrees nor later ref changes supply
inputs. A failed Run opens no site.

The preview never provides protected CI evidence or moves a Project ref.
With an isolated-task Pipeline, add `--focused` to run only the selected
output task and its declared transitive inputs. The retained preview ledger
records the selected tasks and any skipped attempts; a failed required task
still prevents serving. Ordinary preview continues to run the whole graph.
Windows trusted host can use isolated task checkouts without cache reuse;
this separates working copies, not host security privileges. Windows does
not run Docker tasks.

In a [Ravel/QOI preview](../../research/deployment/FOCUSED_PROPOSAL_PREVIEW_QOI.json),
the focused build compiled actual QOI and served the same verified artifact
as the full preview. Removing an unrelated tool blocked the full preview,
not the codec site. A dirty source edit was excluded and no ref moved.

On supported hosts add `--spool-budget BYTES` to verify and serve from a
private file instead of retaining asset bodies in memory. Use
`--output-budget BYTES` separately for task artifact capture.
Its Runtime is disposable on normal exit; use `--evidence NEW_DIR`
for an independent retained preview ledger or `--requests N` for a finite
rehearsal. Abrupt process exits can leave private scratch. Leave public or
protected promotion to the separate exact fresh validation workflow.

### Bounded standalone previews of larger artifacts

`ravel pipeline preview ARTIFACT --spool-budget BYTES` checks the logical
size of the entire artifact before opening its payloads, then verifies them
into one private temporary file. It serves exact ranges from that spool;
duplicate paths share the same physical bytes and keep independent logical
charges. GET streams and HEAD returns the exact length without reading a
body. Local Host validation is identical to the in-memory preview.
This explicit mode does not raise the default runtime or release archive
budget, publish a rollout, or serve from mutable original output paths.

The real holdout used a 26,814,736-byte Ravel executable as inert
payload at two paths (53,629,472 declared bytes). Default preview and a
budget one byte too small both refused. With the exact budget, GET
returned independently matched bytes and HEAD reported the exact length.
Linux reported 26,841,088 resident bytes when the listener was ready;
that is an observation at readiness, not a peak memory result.
[Receipt](../../research/deployment/SPOOLED_STATIC_ASSET.json)
and [reproducer](../../../../../../scripts/spooled-preview-holdout.py).

For a private multi-site rehearsal, use `ravel pipeline preview-composed
--mount app=APP_ARTIFACT --mount docs=DOCS_ARTIFACT --spool-budget BYTES`.
The verified artifacts are mounted at disjoint `/app/` and `/docs/`
routes. The caller's aggregate logical budget charges each route; shared
verified payloads occupy one physical spool range. This does not publish
a release, change the persistent serving budget, or confer Run authority.
[Receipt](../../research/deployment/COMPOSED_STATIC_PREVIEW.json) and
[reproducer](../../../../../../scripts/composed-preview-holdout.py).

### Serve larger followed static generations

Register a separate local rollout with
`ravel project rollout init NAME --port PORT --spool-budget BYTES`.
This operator-approved byte budget is persisted with the rollout, not read
from the release spec. Each generation charges all its logical route bytes
before opening the spool and verifies repeated Blob bodies once. The
authorization to promote still requires the exact successful full Run.
The default rollout remains in-memory at its original bound.

The supervisor seals a candidate before switching, preserves the previously
served generation on failure, and keeps the old spool for an in-flight
response. Allow disk space for both generations during a switch. A restart
rebuilds a private spool from the retained verified outputs rather than
trusting a stale temporary file. This profile is for static-only rollouts;
it does not change backend proxy limits or archive admission.

For a large recorded generation, pass `--artifact-budget BYTES` on
`export-generation` and independently on `verify-release-archive`.
Larger archives record their exact logical bytes in a versioned manifest;
each route still counts, including routes that share payloads. The archive
cannot choose the reader's budget. By default the original limit and archive
format remain unchanged. An explicit larger budget does not change small
archives. Older readers refuse the wide format.

### Compact output bank and selective recovery

Export with `--body-bank` to store each verified output Blob once, separate
from its paths and modes. This is a versioned archive layout; older readers
refuse it, and ordinary directory archives stay unchanged. Local verification
and S3 transport still enforce the independent logical byte budget.

To recover selected output paths, run
`ravel project export-release-outputs ARCHIVE --expect ARCHIVE_ID
--artifact ARTIFACT_ID --select PATH --into NEW_DIR`. With no selection,
it recovers the whole artifact. It verifies the chosen output bytes and
modes without needing the native source capsule or unrelated bodies.
This is not a full archive verification, Project restore or CI receipt.

In the real Ravel package fixture, repeated output layouts occupied
21,851,114 body file bytes versus 10,925,565 in the bank, excluding the
unchanged source bundle. Local and isolated ZeroS3 recoveries preserved
the selected executable and refused modified output; an unrelated valid
output remained recoverable without the sender.

## Serving larger exact Project outputs

A disk-backed rollout's configured `--spool-budget` governs the whole
logical release, independently of the build's `--output-budget`.
Promotion checks the exact successful full Run and its immutable output
IDs, then admits and verifies the entire selected provider payload
before moving the desired generation. It does not make a second pass
through an unrelated per-artifact ceiling. The in-memory and backend
provider limits remain unchanged.

A separate `project release-plan --artifact-budget BYTES` verifies
without promotion and charges every logical route before reading
payloads. Shared exact Blobs are checked once per artifact. A real
Project fixture activated a 528 MiB logical site from 8.25 MiB of
distinct assets, served the exact index, refused a one-byte-short
rollout budget, then restored verified source from a compact release archive with both
original repositories offline.

### Rebuild an offline static release

`ravel --json project rebuild-release-archive ARCHIVE --expect ARCHIVE_ID
--component APP --pipeline pipeline.toml --trusted-host` restores exact
historical source and verifies the archived static outputs before running
anything. The selected component and config path must resolve to the
same pipeline/config identities as the archived Run. Use `--docker`
instead only for a matching trusted local OCI provider. Choose the
provider explicitly: an archive ID, by itself, does not authorize
executing someone else's source.

The command uses a fresh private workspace and Run ledger. It reports
expected and observed artifact IDs per service, including a missing or
different output; check the JSON `matches` result. It does not start a
rollout, install an artifact in another Runtime, or authorize protected
publication. The fresh Run does not replace the recorded archived Run.
Use separate `--artifact-budget` and `--output-budget` values when the
archived payloads and newly captured task outputs require them.

[Real rebuild evidence](../../research/deployment/HISTORICAL_ARCHIVE_REBUILD_QOI.jsonl):
a two-repository Project compiled and exercised the actual QOI codec.
With both source repositories and the old Runtime offline, a fresh
build matched both service artifacts. A second archive deliberately
captured its ephemeral build directory in one service. The rebuilt codec
still matched and only that environment-dependent service differed.
Reproduce with `scripts/release-rebuild-holdout.sh`.

### Wide historical source in a release archive

Full export, verification, rebuild, S3 upload and S3 fetch each accept
`--source-byte-budget` for decoded native Project data,
`--source-wire-budget` for the sealed source file, and
`--source-object-budget` for the typed object count. Defaults remain
2 GiB, 3 GiB and one million objects. The object budget is enforced when
verifying the source rather than inferred from the compressed wire size.
These flags do not change artifact budgets, output-only export or preview,
or the S3 aggregate transport cap.

The [typed-budget RustFS check](../../research/deployment/WIDE_RELEASE_SOURCE_OBJECT_LIMITS_RUSTFS.json)
admitted exactly 10,525 objects from two actual histories. A lower
admission refused local publication, upload verification and fetched
archive publication. The exact recovery returned the retained historical
Blob bytes without including that Blob in the active checkout.

A [real Ravel/QOI release](../../research/exchange/WIDE_RELEASE_SOURCE_RAVEL_QOI.json)
recovered through RustFS after both imported source repositories, the
original Project, and the sender archive path were unavailable. The
recovered historical 2,164,260,864-byte Blob matched exactly, while the
successful release's checkout did not contain it. The 8.85 MB source
wire size reflects deliberately repeated test data, not a compression
claim. Undersized wire and decoded budgets left no published destination.

Rebuild reports exact changed output paths and distinguishes content from
mode changes. It compares checked manifests; it does not read output
bodies a second time. `--max-output-differences` limits detailed rows
across the report while retaining exact totals, including omissions.
A task without a verified output is reported as missing, not as a
generation that deleted every file.

In the [QOI rebuild control](../../research/exchange/RELEASE_REBUILD_OUTPUT_DIFFERENCES.jsonl),
the codec and its outputs matched after both repositories went offline.
The environment-sensitive service differed only in the content of
`index.html`; its mode was unchanged. Both builds were fresh,
non-authoritative Runs and could not promote a release.

### Conditional byte ranges for static assets

Pure static previews, static deployments and archived static previews
serve one HTTP byte range per GET over the currently verified asset.
Open-ended and suffix ranges are supported. A 206 identifies the
interval and complete length; a valid unsatisfiable request gets an
empty 416 and the complete length. HEAD describes the whole asset.
Unknown units, multipart and ambiguous repeated ranges fall back to a
normal whole response.

The strong ETag binds the verified body. A matching strong `If-Range`
resumes the same representation; a different or weak validator falls
back to the full current body. `If-None-Match` can avoid a redundant
read, and `If-Match` can require the expected representation.
The disk spool seeks and streams only the selected bytes. These headers
do not change admission of loopback host, port, headers or origin path
and do not alter archive/rollout trust. Backend-backed routes retain
their existing protocol.

The [HTTP semantics specification](https://www.rfc-editor.org/rfc/rfc9110.html#section-14)
defines these ranges. Reproduce exact full and conditional partial
replies against an actual immutable binary with
`python3 scripts/spooled-preview-holdout.py RAVEL REAL_BINARY`.

The large-asset run served a real 76,886,112-byte binary from a checked
two-route spool. Two partial responses delivered exactly 12,288 bytes;
a stale validator fell back to the exact full binary, HEAD stayed
bodyless, and 304/416 returned no payload. The body-bank archive test
also checks conditional partial reads with the original source offline.


Prepared and previously tested queue previews accept `--serve-for SECONDS`.
The lease starts after the verified site is ready, not during the build.
The process stops admitting requests at expiry; a request already admitted
uses the ordinary HTTP timeouts. An earlier `--requests` limit wins.
Temporary previews retire with the process. An explicit evidence directory
retains its original non-authoritative Run and artifact receipts.


### Recover service outputs without archiving source

```sh
ravel project rollout backup-artifacts NAME --generation UUID --into NEW_DIR
ravel pipeline verify-artifact-pin-backup NEW_DIR --expect-backup BACKUP_ID
ravel pipeline recover-artifact-pin NEW_DIR --pin SERVICE \
  --expect-artifact ARTIFACT_ID --expect-backup BACKUP_ID --into RECOVERED
```

The first command checks the exact Project, named historical generation,
Snapshot, successful Run and service output attempts. It writes only
verified artifacts and their recorded origin, not source trees, live
state, Runtime rows or deployable configuration. Save the reported
backup ID separately to bind later recovery to that recorded origin.
Distinct payloads are charged before copying and shared across service
names; use `--artifact-budget BYTES` for a larger archive. The release
archive remains the separate path for a rebuild or historical preview.

The [integrated static-session holdout](../../research/deployment/ROLLOUT_ARTIFACT_BACKUP.json) backed up an older healthy
generation after a newer deployment. Two service names shared one
manifest and one verified payload. The wrong artifact and a short
budget published nothing. Both services recovered byte-for-byte after
hiding the original Project and repository, without changing rollout
status.

With an independently saved backup ID, `ravel project preview-rollout-backup
BACKUP_DIR --expect BACKUP_ID --service NAME` checks selected service
outputs and serves them as static files on loopback. Repeat `--service`
to mount several outputs and use `--artifact-budget` to admit larger
logical sizes. It never starts archived programs or changes deployment
state. The approved bytes are copied into a private spool before the
listener opens, so a running preview no longer needs the archive path.

A [real executable holdout](../../research/deployment/ROLLOUT_PIN_PREVIEW_RAVEL.json)
served two verified byte ranges after the Project, source and backup
paths were removed from service. Two logical routes charged 69.81 MB
but used 34.90 MB of distinct spooled bytes. A one-byte-short budget
refused without opening a listener.

The [composed RustFS holdout](../../research/deployment/ROLLOUT_PIN_PREVIEW_RUSTFS.json)
published the portable backup, hid the local Project, source and backup,
fetched the five-part archive, then served the same exact ranges from
its private spool after hiding the fetched directory too.
