# Bounded isolated host DAGs

A trusted-host Pipeline can set `isolated_jobs = 2` through `8` to run up to that many dependency-ready tasks in independent mutable checkouts. The setting is part of the normalized pipeline identity. Existing pipelines still execute in serial against their shared checkout. Independent host checkouts are a workspace contract, not a sandbox. Pinned OCI tasks use their separate provider.

Each task starts from the pinned materialized source and receives only its immediate dependencies' verified output artifacts. Artifacts are restored at the producing task's relative output locations. A collision with differing bytes or an incompatible file/directory fails before a command runs; identical records can be shared without ambiguity. Parallel sibling writes are not visible to each other. A failed task blocks its dependants, not independent work. Cancellation stops active process groups through the existing executor and prevents queued dependants from launching. Logs and original fresh-execution receipts remain intact for protected CI and deployment.

Tests use real simultaneous commands, immutable staged inputs, a fan-in artifact, a failing branch, disagreeing outputs, and cancellation with two active children. The standard dogfood also executes the CLI path and verifies the exported combined artifact.

`python3 scripts/parallel-dag-holdout.py RAVEL EXT4_SCRATCH` ran four alternating optimized CLI pairs per family with four compiler tasks and one deterministic GNU archive task. The four-job median was **11.59→3.15 s** for native C compilation and **525→233 ms** for the 24 MiB checkout-control fixture. All eight pairs were faster and produced the same verified per-task and joined artifact IDs. These are local ext4 and compiler receipts, not a universal speed claim. [Raw runs](../../research/ci/ISOLATED_DAG_RESULTS.csv) include both families.

## Optional task-level reuse

On isolated DAGs, mark individual tasks `deterministic_host_cache = true` with nonempty exact `inputs`, nonempty `outputs`, and an absolute executable. Marked tasks receive only the declared source files and their direct dependency artifacts, even on fresh Runs. Unmarked tasks see the ordinary source checkout and execute on every Run. To reuse, explicitly pass `--trusted-host --host-cache-scope LABEL`; change the label for changes to libraries, subordinate tools, and other host dependencies. This still materializes the immutable full source once. It is not a sandbox.

The cache binds file content and modes, typed task and policy, verified mounted dependency artifact IDs, platform and effective identity, executable bytes, and the caller's scope. Hits link to original fresh producers, never other hits. Corrupt artifacts cannot be reused; conflicting fresh results disable reuse for that action. Any hit makes the entire Run non-full-coverage, even when other tasks ran fresh. Replay does not qualify a protected Snapshot proposal or deployment. Existing single-task [trusted-host cache behavior](HOST_CACHE.md) is unchanged.

On the four-compiler fixture plus archive, one unchanged Run reused all five tasks in **33 ms versus 1.36 s** fresh. Four alternating single-file edit comparisons reused three tasks and reran the changed compiler and archive; median process CPU was **5.20→1.25 s**, median wall **1.37→1.25 s** (one cached round slower). Every per-task and joined artifact ID matched fresh execution. [Raw receipts](../../research/ci/ISOLATED_TASK_CACHE_RESULTS.csv); reproduce with `parallel-dag-holdout.py RAVEL EXT4_SCRATCH --cache --rounds 4`.

## Explicit local Project donor

A published Project Snapshot with an isolated trusted-host DAG can consult another local Project via `--host-cache-scope LABEL --host-cache-from-project PATH`. Select only a Project you already trust. The donor has a different Project UUID and both its Project identity database and runtime index open read-only. No donor task runs, ref moves, or artifact writes. The option does not apply to standalone, single-task serial, focused, proposal, OCI, automatic-watch, or deployment execution.

The same exact local action key applies across the two Projects. Retained evidence must identify a fresh successful donor attempt, not a cache hit. The recipient verifies and durably installs the exact artifact into its own pool before recording a replay; receipts keep both the source Project UUID and Run UUID. Removing the donor cannot invalidate the recipient's existing outputs. Missing evidence, a missing runtime, changed toolchain scope, corrupted payload, or conflicting known fresh results cannot authorize a replay. In a conflicting action the task executes afresh rather than choosing an output; unsupported metadata is refused. Anything replayed makes the Run non-full-coverage. This is not a host sandbox and no action identity can compensate for an operator's undeclared external dependencies.

The separation of an exact action result from the immutable output data follows the design boundary used in the [Remote Execution v2 protocol](https://github.com/bazelbuild/remote-apis/blob/main/build/bazel/remote/execution/v2/remote_execution.proto). Ravel uses a local explicit trust boundary and its existing native artifact identities, not that wire protocol.

On Linux ext4 with GCC 14.2 and GNU ar 2.44, six alternating fresh-recipient pairs used four 700-function C compile tasks across two component repositories plus a deterministic archive. Equivalent but separately committed compositions replayed all five tasks in **95 ms versus 922 ms** fresh (median, 6/6 faster). A one-file change replayed three tasks, with **3,028→744 ms** process CPU and **863→757 ms** wall (4/6 faster). Fully disjoint inputs replayed nothing and were mixed (3/6 faster), not a speedup claim. All five artifact IDs matched fresh execution for every pair. Each timed recipient started without a runtime or an artifact pool; donor population is excluded. [Raw rows](../../research/ci/PROJECT_CACHE_DONOR_RESULTS.csv); rerun `python3 scripts/project-cache-holdout.py RAVEL EXT4_SCRATCH`.

### Focused isolated execution

Select a pinned baseline with `--focus-from` to run a dependency-closed
subset of the same isolated graph. Verified compiler observations can widen
that subset before launch. Excluded tasks are skipped, never treated as
producing dependency artifacts. Selected workers use the ordinary independent
checkouts, artifact checks and cancellation logic. A completely empty plan
creates no source checkout. Partial executions neither train full-graph
timings nor qualify publication, deployment, cache reuse or a fresh baseline
observation.

In six alternating optimized ext4 pairs using GCC 14.2, a four-worker
12-module graph ran eight selected tasks/checks after four observed
header edits. Median was **0.235 s** versus **0.582 s** for all 24 tasks,
with all four selected compiler artifacts identical to the full run in
every pair and independently materialized on the first pair. This is a
subset comparison, not faster full validation. The host cut and
cancellation paths retain their separate tests. Reproduce:
`python3 scripts/compiler-focus-holdout.py RAVEL SCRATCH --isolated 4 --edit 1 --edit 4 --edit 7 --edit 10`.
[Raw rows](../../research/ci/ISOLATED_FOCUSED_RESULTS.csv).
Optimized full-feature candidate SHA-256:
`828cc0759e6d2e2e7f3a7bfac340021f047ab853529f00ef8282a250238f3329`.

## Portable signed action reuse

With the signing build on Unix, export one successful task from a fully
executed isolated Project Run using
`signature pack-output --project --cache-action --run RUN --task TASK
--private SEED --into ACTION_FILE`. The ordinary artifact capsule remains
unchanged when the option is absent. The extra detached typed statement
binds the exact action key to the producing Run, Project, task and artifact.
A partially reused Run, unattached action, or disagreeing local producer
evidence cannot be exported through this option.

A different published Project may explicitly select one or more capsules,
one independently trusted key and the exact producing Project UUID:

```sh
ravel pipeline run pipeline.toml --snapshot EXACT --component app \
  --trusted-host --host-cache-scope local-tools-v1 \
  --host-cache-capsule FIRST_ACTION --host-cache-capsule SECOND_ACTION \
  --host-cache-capsule-key SIGNER.pub \
  --host-cache-capsule-project PRODUCER_PROJECT_UUID
```

The option is repeatable up to 16 capsules and 2 GiB in aggregate declared
artifact output. Each selected header must verify against that same
explicit signer and Project. If valid capsules for one action disagree
on the artifact, Ravel runs the task fresh regardless of selection
order. Equivalent evidence resolves deterministically. The recipient
computes its own current isolated action key. A changed
input, executable, dependency artifact or operator toolchain scope cannot
reuse the signed output. A wrong signer, altered action statement or
ordinary unsigned-action capsule is refused at selection. On a matched
action, bytes enter private scratch and are fully checked before the
verified artifact can join a local Run. Late damage or a disagreement with
fresh local evidence causes a fresh task instead of replay. Subsequent
tasks can consume the exact artifact through their normal declared
dependency route. The signer and action statement appear in the replay
receipt, including when the producer repository is gone. No external
signer is enrolled permanently. The Run remains non-full-coverage when
any task replays; this option cannot be used for a proposal, focused Run,
retry, OCI mode, or protected deployment validation.

The exact ext4 holdout exported a 99,736-byte capsule (7.6 ms to pack)
for one 900-function GCC task, removed the donor and seed, then ran
fresh recipients using a four-compiler DAG and its downstream archive.
Across six rotated pairs per case, equivalent inputs replayed one task
and cut median process CPU from 6.12 to 3.37 s (5/6); changes to another
lane retained that hit and cut CPU from 4.86 to 3.68 s (6/6). Wall was
mixed (4/6 faster in each). Changing the certified task's own input
produced no hits, and both time distributions were mixed. Every final
and intermediate artifact ID matched between fresh and portable Runs.
Fresh producer execution and export are outside replay timings.
[Raw receipts](../../research/ci/PORTABLE_ACTION_CAPSULE_EXT4.csv) and
[reproducer](../../../../../../scripts/project-capsule-holdout.py).


### Full portable compiler DAG

A separate run with five signed capsules (836,020 bytes total, 294 ms
observed to export) covered all four real GCC lanes and their GNU ar
join. The donor and its signing seed were removed before all recipient
runs. Six rotated ext4 pairs in each family produced identical
intermediate and final artifact IDs:

| Recipient input | Replay hits | Fresh → portable CPU | Fresh → portable wall |
| --- | ---: | ---: | ---: |
| Equivalent | 5 | 3.99 s → 38 ms (6/6) | 1.13 s → 86 ms (6/6) |
| One lane edited | 3 | 4.78 s → 1.07 s (6/6) | 1.28 s → 1.09 s (5/6) |
| All four lanes edited | 0 | 4.16 s → 4.18 s (4/6) | 1.16 s → 1.15 s (5/6) |

Medians are within each case and exclude producer execution and export.
The joined artifact replays only while its exact dependency artifacts
match. Separate fixtures asserted fresh execution on two valid but
disagreeing producer artifacts and refusal beyond 16 selected capsules.
[Rotated receipts](../../research/ci/PORTABLE_ACTION_SET_EXT4.csv),
[build pin](../../research/ci/PORTABLE_ACTION_SET_EXT4.meta) and
[reproducer](../../../../../../scripts/project-capsule-holdout.py) (`--all-actions`).

## Inspecting reuse decisions

Add `--host-cache-observe` to an isolated trusted-host Run using
`--host-cache-scope`, then read its observations with
`ravel pipeline cache-report RUN --project --json` (omit `--project` for
a standalone repository). Replays use the Run's existing provenance.
Fresh attempts can report no matching evidence, conflicting evidence,
unverified output, an unavailable donor/action, or an action/evidence change
between checks. A task that did not opt into deterministic reuse is
reported separately. Blocked, never-started or unrecorded tasks are not
guessed.

Miss recording is opt-in. It writes one separate batch if there are misses
and does not wait for an unrelated SQLite writer. A lost observation or
empty report is not proof the task ran, qualified or hit the cache; use the
original Run and artifact receipts for those decisions. Viewing the report
opens the runtime database read-only. This does not change any cache key,
trusted signer, fresh-validation requirement or replay eligibility.

The final three-arm holdout used the incumbent plus one optimized candidate
with observation off/on, six rotated groups each for unchanged inputs, one
changed compiler lane, and all four changed lanes. After the original
producer was removed, all three arms had exactly 5/3/0 replays and identical
intermediate/archive artifact IDs. Opt-in reports correctly had 0/2/5 miss
rows; disabled reports had none. Timing varied considerably with order and
host load; there is no speed claim. [Raw rows](../../research/ci/ISOLATED_CACHE_REPORT_EXT4.csv)
and [binary/host record](../../research/ci/ISOLATED_CACHE_REPORT_EXT4.meta);
rerun `python3 scripts/cache-report-holdout.py OLD_RAVEL NEW_RAVEL EXT4_ROOT`.

### Replay without a second writable source checkout

On the existing opt-in trusted-host cache path, a task with no dependency
artifact overlay can verify its declared projection directly in the captured
source. This saves the private task checkout only for a verified hit. An
unavailable proof, missing or conflicting action, or a changed witness falls
back to ordinary preparation and execution. A store with no candidate
evidence skips direct probing. The source, action, executable, and output
identities remain identical. A replay cannot satisfy full qualification.

When every task in a successful isolated Run replays, its private captured
source is disposable. Ravel removes that new capture only after recording
the Run and artifact links. It keeps the exact source identity and receipts,
all recorded artifacts, and the original native source. It does not sweep
old, interrupted, failed, or partly executed Runs.

The [ccache manual](https://ccache.dev/manual/latest.html) describes direct
input validation; [Bazel's cache documentation](https://bazel.build/remote/caching)
separates action results from output bodies. Ravel applies the same
separation to verified Project inputs and local Run receipts without
weakening their authority gates.

### Windows trusted native profile

Windows can dispatch pinned standalone and Project development tasks in
independent writable checkouts with the same verified dependency handoff.
Choose `isolated_jobs` in the committed pipeline; the default remains
serial. Each task gets its own Job, temporary directory and bounded
logs. Dependencies only see declared verified artifacts. A failed task
blocks its dependants, while independent work can finish.

This is not a security sandbox. Windows Project development Runs still
grant neither protected validation nor release authority. OCI and task
cache claims remain outside this Windows profile; previews and archive
rebuilds on Windows retain their explicitly qualified serial behavior.

At exact `a654a9f`, the [native Windows 2022 job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50642073181/job/156264275882)
passed eight pipeline tests, including workers that could finish only
after overlapping, conflicting private/temp filenames that stayed
independent, only declared artifacts crossing into the join, and
parallel cancellation and abrupt-owner recovery. An exact isolated
Project Run remained non-authoritative. Linux controls also passed.
The process-tree contract uses
[Windows Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects),
not input or network isolation. No Windows speedup is claimed.

### Optional resource reservations

For one isolated Pipeline, set `resource_capacity = 3` alongside
`isolated_jobs = 3`. Give heavier tasks `resource_weight = 2`; an
unspecified task reserves one unit. Two heavy workers cannot then run
together, but a ready light task can use the remaining unit. A worker
must fit both the worker count and the capacity; a task heavier than
the whole budget is rejected during validation. This only controls
actual scheduling in the named Run. It does not enforce RAM/CPU use,
limit a task's children, or coordinate other concurrent Runs.

The normalized Pipeline binds the opt-in policy. Older definitions
retain their existing identity and unweighted scheduling. The Unix and
Windows isolated schedulers share the admission rule, without changing
dependency artifacts or protected validation. Similar to [Ninja job
pools](https://ninja-build.org/manual.html#_pools), this controls which
costly build actions can overlap; one weighted shared pool also lets
cheap tasks fit alongside heavy ones.

[Real compiler holdout](../../../../../../scripts/weighted-build-holdout.py):
in four rotated pairs, two larger C compilation lanes overlapped in all
ordinary Runs and none of the weighted Runs. A smaller compiler lane
overlapped heavier work in every weighted Run. All four content IDs
matched, including the GNU ar join. Median wall time rose from roughly
3.30 s to 5.80 s on this unconstrained machine. This is explicit
admission control, not an unconditional speedup or OS resource limit.

`--host-cache-observe` can retain best-effort action input groups for an
exact stable miss. Compare two explicitly selected Runs with
`ravel pipeline cache-report RUN --against EARLIER_RUN`. It distinguishes
declared inputs, pipeline policy, executable, task definition, dependency
outputs and host scope. Missing observations are not differences. The
action key, artifact verification and fresh protected-validation rules
are unchanged; [an older producer still replays](../../qualification/ISOLATED_ACTION_BASIS_OLDER_REPLAY.json).
