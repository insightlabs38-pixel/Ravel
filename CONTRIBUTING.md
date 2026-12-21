# Contributing to Ravel

Ravel is one Rust package with a native library and the `ravel` command.
Start with the [architecture](docs/reference/architecture.md), then pick
the narrowest subsystem that owns the behavior you are changing. Keeping
persistence and authority rules out of CLI presentation avoids having
different guarantees for commands that operate on the same state.

## Find the relevant code

| Area | Start in |
| --- | --- |
| CLI, options, and output presentation | `src/main.rs` and `src/cli_*.rs` |
| Native records, IDs, object reads, and integrity | `src/format.rs`, `src/object.rs`, `src/pool.rs`, `src/verify.rs` |
| Repository state, staging, history, and recovery | `src/repository.rs`, `src/index.rs`, `src/history.rs`, `src/operations.rs` |
| Projects and coordinated changes | `src/project.rs`, `src/project_manifest.rs`, `src/snapshots.rs`, `src/project_workspace.rs`, `src/change_sets/` |
| Git, native archives, and remotes | `src/git_exchange.rs`, `src/bundle.rs`, `src/project_exchange.rs`, `src/s3_remote/` |
| Execution, artifacts, and local delivery | `src/pipeline.rs`, `src/run_store.rs`, `src/artifacts.rs`, `src/project_rollout.rs`, `src/deployment_events.rs` |

Behavioral integration tests live in `tests/`; module-local tests cover
invariants and smaller units. `scripts/` contains actual workload
reproducers, manual-example checks, and package qualification.
`.github/workflows/` separates ordinary CI, portability and provider
lanes, immutable milestone qualification, and release publication.
Raw historical experiments are retained in
[the development archive](docs/internal/development/planning/).

The small `crates/windows-anchored-move` crate isolates two native
Windows interfaces: no-replace moves relative to open directory handles
and read-only inspection of a checked link's reparse data. The
application crate forbids unsafe code. Native Windows tests exercise
the handles and refusal cases used by the application itself.

## Build and test

Use Rust 1.85.1, a platform C toolchain, and a current Git. Some host
workflows require optional external tools; see
[platform support](docs/reference/platforms.md) before enabling them.

```sh
cargo build --locked
cargo fmt --all -- --check
cargo test --locked --test verify
cargo clippy --locked --all-features --all-targets -- -D warnings
```

Run the tests for the subsystem you changed, including meaningful cases
that should refuse to proceed. Cross-cutting changes should also run the
full locked gate:

```sh
bash scripts/qualify-local.sh --full
```

On native Windows, run `python scripts/qualify-windows.py` for the
listed Windows lanes. A successful cross-compile is not a substitute
for a native test. Actual Docker, enforcing-kernel, and real S3 provider
checks have their own prerequisites. [Qualification](docs/reference/qualification.md)
documents what each lane does and does not establish.

When touching formats or mutable publication, add checks for existing
inputs, stale expectations, loss of one component, and recovery after
an interrupted operation. Use disposable fixtures for reclamation or
process cuts. When changing a performance-sensitive path, compare both
sides with the same verification scope, and include a workload that
might not benefit. Keep the exact test input or enough information to
recreate it.

## Keep help, examples, and packages consistent

Edit command definitions where users get their help, then regenerate
the [CLI reference](docs/reference/cli.md) from the exact full Linux
build. Do not hand-edit generated pages. For the end-to-end example,
the following command runs the shell blocks directly from the
[tutorial](docs/guides/tutorial.md) with temporary repositories:

```sh
python3 scripts/manual-project-tutorial.py target/debug/ravel
```

When changing a package, also test the extracted binary and the files
shipped alongside it, not just the version compiled in your checkout.
Keep release verification tied to the expected source, profile, target,
version, and digests. A source archive, a package in a CI workspace, and
a downloadable verified release are separate outcomes.
