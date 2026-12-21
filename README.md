# Ravel

Ravel is a native version control and delivery system for software that
spans independently owned repositories.

**[Code Olympics Winter 2026](https://codeolympics.com/winter-2026/) · Endurance**

Two repositories can each be clean and still deliver the wrong combination.
Ravel records the exact combination in a **Project Snapshot**, then carries it
through builds, release approval, deployment, and offline recovery. A Project
does not merge the component repositories or take over their branch histories.

**[Download a build](https://github.com/insightlabs38-pixel/Ravel/releases) ·
[Install and start](docs/guides/getting-started.md) · [Integrated tutorial](docs/guides/tutorial.md) ·
[Documentation](docs/README.md)**

Each published build lists its exact source, platform, compiled features,
and checksum. Core packages cover native history and local Projects.
Full builds include the optional features recorded in their release manifest;
provider installation and platform permissions are separate.

## Capabilities

| Area | What Ravel provides |
| --- | --- |
| Native version control | Independent commits, branches, tags, merges, replay, exact edits, and recoverable checkout changes. |
| Multi-repository coordination | Exact Snapshot pins, dependency-aware Manifests, writable Workspaces, and protected Change Sets without shared Commit ancestry. |
| Git interoperability | Local SHA-1 and SHA-256 import and export, exact selected histories, and explicit handling of links, metadata, and disconnected donors. |
| Storage and exchange | Content-addressed loose and packed pools, verified local and S3 transfer, selective reads, and explicit guarded retention. |
| Local CI and delivery | Pinned task inputs, dependency-aware execution, verified cached outputs, and loopback rollout with last-healthy recovery. |
| Provenance and offline recovery | Trace a Snapshot through Runs, artifacts, and releases; restore independently verified source or output without the original owners. |

## Try it locally

Build with Rust 1.85.1 and a C toolchain. The default build is sufficient for
this demonstration. The scripts use Bash, Python 3, curl, and Git, and create
only disposable local fixtures.

```sh
cargo build --locked --release
RAVEL="$PWD/target/release/ravel"
"$RAVEL" --version
bash scripts/dogfood.sh "$RAVEL"
bash scripts/project-static-session-dogfood.sh "$RAVEL"
```

The first script publishes a Snapshot across two repositories, demonstrates
that dirty worktree bytes do not enter the pinned build, and restores an
independent copy. The second serves two checked versions, rejects a failed
update, restarts on the last healthy bytes, and serves the archived first
release offline. No Docker, cloud account, or public listener is needed.
The v0.2.0 packages include an offline demonstration and platform-specific
commands in `QUICKSTART.md`. For an older installed executable, run
`python scripts/portable_demo.py PATH_TO_RAVEL` from this repository.
The demonstration covers native history and exact two-repository
recovery without a source checkout for the packaged version.

### Use it on an ordinary repository

From an empty demo directory, reuse the absolute `RAVEL` path above:

```sh
"$RAVEL" init
printf '# Notes\n' > README.md
"$RAVEL" add README.md
"$RAVEL" commit -m "Start notes" --author-name "Demo" --author-email "demo@example.test"
"$RAVEL" status
"$RAVEL" git export --into demo.git
git -C demo.git fsck --strict
```

The [Git migration guide](docs/guides/git.md)
covers local import, exact reviewed refs, and preserved metadata.

## Technical decisions

- **Keep ownership independent.** A Snapshot records each component's
  repository, exact Commit, Tree, and mount. A coordinated Change Set can
  publish a composition without silently committing unrelated worktrees.
- **Bind authority to evidence.** The same Snapshot identifies build
  inputs, Run, verified outputs, and desired deployment. Cache hits can
  save work but cannot substitute for a fresh protected validation.
- **Separate content identity from storage layout.** Loose, packed, and
  grouped data preserve native IDs. A fresh receiver can independently
  verify content before exposing a checkout, ref, or publication.
- **Make recovery testable.** Historical release capsules can restore
  selected verified artifacts or run a fresh offline rebuild and report
  differences. Restored artifacts alone do not supply approval authority.

The [architecture](docs/reference/architecture.md) explains storage, publication, and recovery
boundaries. [Qualification](docs/reference/qualification.md) distinguishes native tests
from cross builds. See [Contributing](CONTRIBUTING.md) for source layout and checks.

### Evidence on real workloads

- [Self-hosted build](docs/internal/development/planning/research/ci/SELF_HOST_RAVEL_QOI.md): the engine
  built itself alongside QOI twice. A QOI-only edit reused the engine output,
  without passing it off as fresh validation.
- [Release-queue diagnosis](docs/internal/development/planning/research/project/QUEUE_TRIAGE_QOI.json):
  real C builds tested eight exact combinations. Two changes failed on their
  own and passed together. The experiments did not move Project refs.
- [Large offline recovery](docs/internal/development/planning/research/exchange/S3_PACKED_QEMU_QOI_WHOLE.json):
  a real RustFS transfer restored 328,390 objects and both component pins with
  the original Project offline.
- [Warm Project recovery](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50710504737/job/156479692217):
  a real Docker qualification stopped the desired backend twice. Both
  routes returned to the previously pinned generation, reusing its already
  healthy backend process rather than starting it again. This does not
  roll back database state.
- [Generated documentation deployment](docs/internal/development/planning/research/deployment/STANDALONE_SPOOL_RUSTDOC.json):
  a pinned Ravel build produced 3,158 Rustdoc files (49.73 MB). A
  disk-backed standalone deployment served an exact range; the default
  memory profile refused the same artifact and retained its bound.
  [Independent transfer](docs/internal/development/planning/research/exchange/S3_WIDE_RUSTDOC_ARTIFACT.md)
  restored all 3,160 packaged paths. Median cold push on local RustFS fell
  from 30.3 to 5.8 seconds with identical content and bytes transferred.
- [Selective offline restore](docs/internal/development/planning/research/exchange/PROJECT_ARCHIVE_WORKSPACE_PATHS_RAVEL_QOI.json):
  raw and compact backups recovered four files across two independently
  pinned Git histories after both original repositories went offline.
  An [offsite artifact projection](docs/internal/development/planning/research/exchange/S3_PIN_BACKUP_PROJECTION_RAVEL.json)
  recovered an exact file from 15.58 MB of verified parts instead of
  fetching the entire 74.30 MB compact archive.
- [Wide Git bridge](docs/internal/development/planning/research/exchange/GIT_WIDE_INBOUND_BRIDGE_QOI.json):
  an explicitly budgeted QOI-derived fixture verified 1,002,915 objects,
  matching the exact native tip and preserving 219 signed Commit witnesses.
  The [packed importer](docs/internal/development/planning/research/exchange/GIT_COMPACT_INBOUND_BRIDGE_QOI.json)
  represented the same history in about 202 MB instead of 4.25 GB of
  allocated loose storage. An [offline ripgrep round trip](docs/internal/development/planning/research/exchange/GIT_OFFLINE_BRIDGE_RIPGREP.json)
  filled missing shallow and partial objects from an explicit local donor.

These are measured scenarios, not general provider or performance claims.

For a closer look, two commands separate execution from evidence:
`ravel pipeline compare BEFORE AFTER` compares recorded inputs, attempts,
and output identities without running code or claiming the output bytes
are available. `ravel pipeline cache-report RUN --against EARLIER_RUN`
explains recorded changes to an observed isolated cache action while
leaving artifact verification and release permission unchanged.

## One-command qualification

```sh
bash scripts/qualify-local.sh --full
```

This executes the locked native suite, the 1 MiB CLI stack check, and the
local two-repository build, protected-reconciliation, and deployment
workflows. Docker and real S3-compatible provider tests are separate. On native Windows,
run `python scripts/qualify-windows.py` for its explicitly supported lanes.
Trusted-host jobs on Windows require a build with
`cargo build --locked --features windows-host`; the normal repository
commands are available without that feature.
For a checksummed Linux archive of an exact checkout, use
`bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz full`. On Linux
x86-64 with the musl toolchain, append `--static-musl` for an executable
without a glibc requirement. See the [package instructions](docs/reference/qualification.md).

## Scope

Local services bind to loopback. Trusted execution is not a sandbox. Git
exchange is local and does not implicitly fetch missing objects or submodule
URLs. Native Windows support has separate worktree and provider boundaries;
see [platform support](docs/reference/platforms.md) before assuming parity. Windows
can prepare and reuse a verified read-only S3 seed; that is not a
writable resume cache. Advisory storage scans
do not authorize removing objects. An explicitly guarded pool can compact
exact duplicate loose copies after checking the surviving pack and root set.
A guarded pool can also quarantine explicitly selected unreachable loose
Blobs and restore them from the verified archive. It can release the
archived local names only after verifying an independent backup pack.
Ravel does not automatically purge packed unreachable objects or Runtime data.

## License

Ravel is licensed under the [Apache License 2.0](LICENSE). Binary
distributions include applicable third-party licenses and attributions.

## AI assistance

Ravel was conceived, architecturally directed, and supervised by its author, who established the project requirements, technical direction, research priorities, and engineering standards.

ChatGPT Dot served as the primary development agent, carrying out substantial implementation, research, experimentation, testing, and documentation under the author's direction. Mistral and Duet provided separate technical reviews, correctness and performance audits, and proposed patches. Selected findings and patches were independently validated before integration.

The repository's commit history, qualification results, and research records document the development process, including experimental findings, rejected approaches, and known limitations.
