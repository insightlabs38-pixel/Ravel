# Pinned pipelines and Runs

A pipeline is a strict, versioned task definition read from committed
source. A Run records one execution attempt of a resolved definition
and input. Identical source can have multiple Runs; a failed Run remains
part of the record even if a retry later succeeds. The engine reads a
definition by its exact repository revision, published Project Snapshot,
or prepared proposal. It does not substitute a same-named dirty
configuration file or the current worktree.

## Write and run a pinned definition

Save this example as `pipeline.toml` in a native repository on a POSIX
host. It uses a trusted shell deliberately, not implicitly:

```toml
schema = 1
name = "readme-check"

[[tasks]]
name = "verify"
argv = ["/bin/sh", "-ec", "test -s README.md; cp README.md verified.txt"]
inputs = ["README.md"]
outputs = ["verified.txt"]
timeout_seconds = 30
```

Commit the definition and the input, validate the grammar, and run the
pinned input only when you trust the task program:

```sh
ravel add README.md pipeline.toml
ravel commit -m "Check the documentation source" \
  --author-name Demo --author-email demo@example.test
ravel pipeline validate pipeline.toml --from main
ravel pipeline run pipeline.toml --from main --trusted-host
```

Validation parses the definition and resolves the source without
executing it. Use an exact `--from commit:ID` for a reproducible
handoff. For a Project, choose both the Snapshot and the component
that owns the definition:

```sh
ravel --at review pipeline validate pipeline.toml --snapshot SNAPSHOT --component app
ravel --at review pipeline run pipeline.toml --snapshot SNAPSHOT \
  --component app --trusted-host
```

The configuration path is within the named component. Task paths for
a Project Run refer to the composed checkout and the task's declared
working directory, not the original filesystem location of that
component. In this example, if the application is mounted at
`apps/app`, either use `directory = "apps/app"` for app-only relative
paths or make paths in the task refer explicitly to that mount.
Component selection locates the definition; it does not by itself
narrow the pinned composition to the one selected component.

## Definition reference

| Field | Contract |
| --- | --- |
| `schema`, `name` | Use schema `1` and a valid pipeline name. Unknown keys are rejected. |
| `[[tasks]]`, `name` | A nonempty set, up to 256 tasks, with case-insensitively distinct names. |
| `argv` | Direct executable and arguments, not a shell command string. Use an explicit shell only if its behavior is intended. |
| `needs` | Names of dependencies. The graph must be acyclic; a task cannot use undeclared execution order as a dependency. |
| `directory` | Optional portable working directory within the task's prepared source. |
| `timeout_seconds` | Task timeout in seconds, between 1 and 3,600; defaults to 300. |
| `inputs` | Exact paths in the pinned source or mounted Project view, used for impact analysis and supported projections. |
| `inputs_only` | Give a fresh isolated native task only its declared source paths and verified dependency artifacts, without enabling cache reuse. |
| `outputs` | Exact paths relative to the task's working directory. A trailing slash declares an output tree. Invalid, case-aliased, and overlapping roots are refused. |
| `environment` | Explicit task environment strings with bounded admissible names and values. This is part of the definition, not a secret store. |
| `image` | A supported OCI image pinned by digest. OCI pipelines require an image for every task and cannot fall back to host execution. |
| `isolated_jobs` | Opt into parallel private checkouts for eligible providers with 2–8 workers. |
| `resource_capacity`, `resource_weight` | Optional admission tokens for an isolated DAG. A task defaults to one token; each weight must be positive and no larger than capacity. |
| `deterministic_cache`, `deterministic_host_cache` | Explicit opt-ins for the separately supported OCI or host cache conditions, not declarations that an arbitrary build is reproducible. |

Keep paths portable, declare complete outputs, and inspect the effective
Run when modifying task names or paths. Files left outside outputs do
not become an artifact merely because they were created during the
Run. Directory output can capture a useful output tree without listing
every member up front; its collected files and modes are then recorded
under a checked identity. See [artifact budgets and retention](artifacts.md).

## Choose a provider consciously

- **Trusted host:** `--trusted-host` grants the selected programs the
  host authority Ravel has. Private checkouts avoid accidentally
  building from stale working files; they are not a general program
  sandbox. The same distinction applies on Windows where the optional
  native trusted host feature is available.
- **OCI:** Use `--docker` with a supported local Docker installation and
  digest-pinned images for all tasks. Task input, network, resource, and
  output handling are specific to the qualified profile. The Docker
  daemon remains trusted. A task that actually requires the network,
  writable input tree, or another capability must be designed for the
  supported profile rather than silently falling back to host.
- **Restricted static Linux:** `--restricted-static` only works with
  the appropriate Linux x86-64 full build and a qualifying kernel.
  It is a narrower mode for serial local static programs referenced
  through `./`, with explicit policy and no task environment overrides.
  A missing enforcing capability fails the mode; it does not grant
  ordinary host execution.

The application you run is as trustworthy as its pinned binary and
definition. Do not grant host execution merely because an exchange
or signature independently verified the bytes. See
[architecture and trust](../reference/architecture.md).

On supported native isolated runners, set `inputs_only = true` and give
`inputs` the exact source paths a task needs. They are relative
to the pinned repository root or to the composed Project mount layout.
A task with a named working directory must declare a source path that
provides that directory. A task at the root can leave the input list
empty when it only consumes checked dependency outputs. The task still
runs fresh, and its Run records the exact projection. Do not treat this
as isolation from the rest of the host.

Supported Unix focused Project Runs can capture only the union of the
selected tasks' declared inputs when every selected task uses a supported
native projection. Omitted owners can remain offline. A focused Run
cannot approve a protected update. A full Run still performs its normal
Snapshot capture before narrowing each scoped task's private checkout.
The [Ravel and QOI holdout](../internal/development/planning/research/ci/SCOPED_FRESH_NATIVE_INPUTS_RAVEL_QOI.json)
records the exact selected bytes and independent fresh outputs. The combined
capture handles each task's declared paths without a small task-union limit,
subject to aggregate source and path budgets. A
[Ravel and ripgrep run](../internal/development/planning/research/ci/WIDE_FOCUSED_PROJECT_RAVEL_RIPGREP.json)
captured 1,063 exact paths and reproduced nine artifact identities with the
unselected QOI owner offline.

For native Windows trusted-host Runs, a complete source checkout can
include a checked relative link within its own component. Windows must
permit creating the links, and a pinned Task still receives its exact
committed source rather than the owner's current checkout. A declared task
may preserve a checked relative link when it also declares the exact file
target or an entire directory containing the target. A directory link
requires the whole target directory; declaring just one of its children
does not suffice. No selector traverses a link ancestor. Ravel does not
silently add undeclared paths. The
[offline ripgrep run](../internal/development/planning/research/ci/PROJECT_FOCUSED_RIPGREP_CHECKED_LINK.json)
used the genuine `HomebrewFormula` link and its full target directory
while an unrelated Project owner was offline.
The [native fixture](../internal/development/planning/qualification/WINDOWS_CHECKED_RUN_LINKS.json)
compared exact outputs for serial, full isolated, and ordinary declared
Project tasks; none granted protected Project release authority.

## Schedule independent tasks and charge real constraints separately

Without isolated jobs, start from the provider's ordinary serial behavior.
An isolated DAG lets independent task checkouts run concurrently; a
consumer admits declared dependency output only after the prerequisite
completes with verified bytes. Two jobs accidentally producing the
same conflicting path do not acquire a well-defined order by being
listed consecutively in TOML.

The two producer tasks have no dependency edge between them. The
consumer waits for **both** verified outputs. Resource admission can
still serialize the producers even though the DAG allows them to overlap.

```mermaid
flowchart LR
    L["compile-left"] -->|left.txt| A["assemble"]
    R["compile-right"] -->|right.txt| A
    A --> O["result.txt"]
```

The complete definition also shows independent admission for each task's checkout:

```toml
schema = 1
name = "assembly"
isolated_jobs = 3
resource_capacity = 3

[isolated_checkout]
entries = 10000
bytes = 67108864

[[tasks]]
name = "compile-left"
resource_weight = 2
argv = ["/bin/sh", "-ec", "printf 'left\\n' > left.txt"]
outputs = ["left.txt"]

[[tasks]]
name = "compile-right"
resource_weight = 2
argv = ["/bin/sh", "-ec", "printf 'right\\n' > right.txt"]
outputs = ["right.txt"]

[[tasks]]
name = "assemble"
needs = ["compile-left", "compile-right"]
argv = ["/bin/sh", "-ec", "cat left.txt right.txt > result.txt"]
outputs = ["result.txt"]
```

The default per-task checkout allowance is 100,000 entries and 2 GiB.
The optional `[isolated_checkout]` table replaces those two limits for
this exact pipeline. It charges the private source copy and the dependency
files and directories added to it. A task stopped by checkout admission
does not launch its program. Use declared source projections when a task
only needs part of a large tree; raise the allowance when the full input
is genuinely required. This is not a disk quota for the program, a cap
on all concurrent checkouts combined, or the separate output-artifact
budget. The scheduler's `resource_capacity` is independent of this table.

On Linux and macOS, supported full-source isolated tasks preserve
checked file and directory links from the exact pinned checkout. Each
link is independently checked against the private copied ordinary tree
before dispatch or dependency overlay. A missing target, unsupported
chain, or incomplete projection is not repaired by borrowing a path
from the original working copy. This does not add link support to
deterministic cache projections or native Windows task copies.

Worker count bounds admitted concurrent task slots and capacity bounds
the sum of live weights. With capacity three, the two producers cannot
run at the same time because their weights sum to four. Changing both
weights to one would admit both when slots are free. A light independent
task of weight one may overlap with a producer in the original setup.
Tokens are workload reservations, not OS enforcement of memory, core
count, or I/O. Configure actual provider limits separately when those
limits are part of the system's operational requirements.

Treat weighted scheduling as an opt-in workload tradeoff. It can reduce
peak compiler overlap while increasing elapsed time. The
[compiler rehearsal](../../scripts/weighted-build-holdout.py) records
overlap windows and checks the verified output IDs for weighted and
unweighted graphs. It is more informative than timing an isolated
sleep or assuming a nominal worker count controls memory use.

### Select the native program by host

A task can declare a different direct argument vector on Linux, macOS,
or Windows. Ravel uses the matching entry from `argv_by_platform`.
When there is no matching entry, it uses `argv`. This example writes
the same CRLF-terminated bytes with the native tools of each host.

```toml
schema = 1
name = "portable-example"

[[tasks]]
name = "write"
argv = ["/bin/sh", "-ec", "printf 'portable\\r\\n' > result.txt"]
argv_by_platform.windows = ['powershell', '-NoLogo', '-NoProfile', '-NonInteractive', '-Command', "[IO.File]::WriteAllText((Join-Path (Get-Location) 'result.txt'), ('portable' + [Environment]::NewLine))"]
outputs = ["result.txt"]
```

The committed definition identifies all declared alternatives, and the
Run receipt records the selected host and command set. This records the
arguments chosen for native work, not a fingerprint of every host tool.
An override is for ordinary trusted-host execution. It does not enable
cache reuse, OCI execution, or the restricted Linux provider.

## Inspect, stop, and qualify the right Run

Look up the exact Run ID from the terminal receipt. Use `--project`
when reading a Run from the Project Runtime rather than a component:

```sh
ravel pipeline status RUN_ID
ravel pipeline logs RUN_ID verify --stderr --tail 40
ravel pipeline artifacts RUN_ID
```

Log streams are capped, and a tail of a retained stream does not prove
nothing else was written. A cancellation request is a request for the
active runner to stop; inspect the final attempt state. `pipeline
recover` records an interrupted owner without silently replaying the
old commands. For a supported failed, cancelled, or interrupted
attempt, `pipeline run --retry-of RUN_ID` creates a fresh Run from
the same pinned inputs rather than rewriting the old one.

Focused Runs (`--focus-from`), compiler observations, deterministic
artifact reuse, and exact cache replays can improve the feedback loop.
They are not a substitute for full qualification. A scoped cache key
can include declared inputs and a trusted toolchain scope; it cannot
prove that a host command did not read an undeclared dependency.
An ordinary cache hit may give you the correct output bytes and still
be ineligible as protected evidence.

For a protected update, prepare the exact Project intent, run the
required pipeline on the exact proposal, and attach the fresh qualifying
Run before resuming the proposal. Keep the owning component and
definition path explicit:

```sh
ravel --at review pipeline run pipeline.toml --proposal OPERATION \
  --component app --trusted-host
ravel --at review project snapshot attest OPERATION --run RUN_ID
ravel --at review project snapshot resume OPERATION
```

A passing preview, cached Run, or independently rehearsed queue prefix
does not confer this authority. `pipeline watch` can run full CI for
newly observed **published** Project tips under an explicitly trusted
provider. Its configuration applies to future observed versions of
that pipeline, so do not point a host-authorized watcher at code
whose future authors you do not trust. Use `--once` for a deliberate
foreground check. See the
[protected two-owner rehearsal](../../scripts/dogfood.sh) for a full
test from preparation through exact policy and final publication.


The [CI manual walkthrough](../../scripts/manual-ci-artifacts.sh) executes
both TOML examples directly from this page, exports the exact results, and
verifies a separate retained pin backup.
