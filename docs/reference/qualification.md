# Build, qualify, and troubleshoot

The one-command Linux gate for the full feature build is:

```sh
bash scripts/qualify-local.sh --full
```

Use the pinned Rust toolchain, a C toolchain, Bash, Python 3, Git, and
curl. This tests the native workspace, constrained CLI stack, protected
Project workflow, and local static service/recovery. Running the selector
alone is not evidence of a real external provider. Dedicated Docker,
RustFS, Windows trusted-host, signing, and enforcing-kernel lanes exercise
their specific preconditions separately. Ignored specialist fixtures do
not become passing tests in the general run.

The exact Linux milestone uses the pinned full executable to regenerate
the command tree in check mode, resolve public documentation links,
and execute the tutorial and three worked fixtures. The
[manual qualification script](../../scripts/qualify-public-manual.sh)
can also be run locally against an already built full Linux x86-64
executable. The release workflow independently exercises the offline
binary demo from each extracted platform archive. Use the final
release's qualification record to distinguish the Linux milestone
from the six package checks and earlier unsuccessful attempts.

The [mixed-format offline workflow](../internal/development/planning/research/project/OFFLINE_CHECKED_WORKFLOW_RIPGREP_RAVEL.json)
imported reviewed local bundles from ripgrep and Ravel, edited a real
checked-link target in an independent writable Project Workspace, and
published only after a fresh successful Run. The artifact resolves
back to that exact Run and both source pins. The test then took the
original owners and Runtime offline and independently recovered the
published source and output. The [reproducer](../../scripts/offline-checked-project-workflow.py)
takes separate pinned local Git donors.

On native Windows, install Git for Windows and Rustup, then run
`python scripts/qualify-windows.py` to execute the documented native
lanes. The trusted host feature is optional. Linux or Windows GNU
cross-compilation does not replace native Windows process and filesystem
qualification. On macOS, the native package proof checks the supported
archives and installed demo; consult the exact matrix before assuming
all features are available on both architectures.

Build a local archive from the exact checkout with:

```sh
bash scripts/package-local.sh HEAD ./ravel-local.tar.gz full
```

On x86-64 Linux with the musl linker and Rust target installed, append
`--static-musl`. The script packages exact committed source, verifies the
unpacked stamp and files, and runs the protected demo. The command creates
a local candidate, not an uploaded release. See
[package details](../internal/development/planning/qualification/LOCAL_PACKAGE.md).

## Troubleshooting an actual failure

- If a command says a source path or binding is missing, distinguish a
  repository root, a native Project root, and a mount inside a Snapshot.
  Use `ravel root`, `ravel project show`, and `--at` as appropriate.
- If a large object is refused, inspect the command's explicit budget
  and whether it applies to decoded bytes, distinct payload, or transfer.
  Do not introduce a larger budget to conceal a bad content identity.
- If a provider is unavailable, the command must refuse or use only an
  explicitly selected supported fallback. Do not label a local test a
  container or cloud qualification.
- An occupied destination or stale expected ID is not repaired by
  overwriting. Read the current state and choose a new directory or a
  newly reviewed exact pin.

[Exact qualification records](../internal/development/planning/qualification/QUALIFICATION_MAP.md)
tie each platform result to its source rather than presenting all earlier
passes as evidence for every later revision.

The [native Windows contention check](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50728525295/job/156536815271)
repeated concurrent membership, ref compare-and-set, and supervisor
lease/process-exit cases 40 times each at the recorded revision without
failures. That is evidence about those runs, not proof that the earlier
intermittent SQLite error can never recur. The extended check also
exercises simultaneous independent CLI processes against a cold Project.
On [Windows Server 2022](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50729513934/job/156539916483),
all 20 cold-Project rounds passed with four membership writers and two
concurrent readers per round, in addition to the repeated cases above.
No new database lock or retry policy was introduced on the strength of
a failure that did not reproduce.
