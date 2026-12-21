# Command-line conventions

The [complete command reference](commands/index.md) is generated from
Ravel's exact command grammar and help. Use the relevant subsystem guide
to decide what to do, then find the flags and accepted arguments in the
reference. A different packaged profile can expose fewer optional
commands or capabilities. Run `ravel build-info` and use the installed
executable's help when the difference matters:

```sh
ravel --help
ravel project --help
ravel project snapshot prepare --help
ravel pipeline run --help
```

## Select the context and the identity separately

`--at DIRECTORY` selects the directory from which Ravel resolves
repository or Project context. In a script, an explicit absolute
directory is preferable to relying on whichever directory the caller
happens to have selected. Commands that accept their own input files
or output directories describe those separately; do not assume every
host filesystem argument is relative to the repository root. Paths
within a repository or a Project composition are a separate kind of
argument and use the literal scope described by that command.

Distinguish references that can move from IDs that cannot. Arguments
accepting a native repository revision can generally use a branch,
`@`, `tag:NAME`, or `commit:FULL_ID`, subject to the particular
command. Snapshot selectors use Project refs and exact Snapshot IDs;
fetch exposes separate `tracking:NAME` refs. A Git object ID, native
Commit ID, Project Snapshot ID, prepared operation ID, Run ID, and
artifact ID each refer to different records. One cannot stand in for
another even when both are hex strings.

## Use a receipt as evidence, not permission

`--json` requests the structured receipt for a command exposing one.
Check the exit code, then parse the documented fields relevant to that
subcommand. A successful inspection of declared metadata is not the
same as opening and checking every payload. An exact historical Run
can be readable without being eligible to publish a different proposal.
A no-op or interrupted operation can leave a diagnosable intent without
having moved the expected ref.

A guard such as `--expect`, `--expect-commit`, or `--expect-patch` gives
the command an independently known input. If it refuses because the
world moved, inspect the latest exact state and re-plan. Passing the
observed replacement value without reviewing it defeats the point of
the assertion. For an interrupted write, inspect the pending state and
use the associated resume or pre-application abort command rather than
editing internal files.

## Update the reference from a full profile

The checked-in pages use the Linux x86-64 full command set. This captures
networking, signing, and optional runner command grammar in one place.
It does not imply that every task provider is installed, supported on
another host, or available in a core executable. Consult
[platform qualification](qualification.md) and the release manifest
before referring to a feature as available for a particular package.

From the source checkout on Linux x86-64, build the exact source and
compare its help against these files:

```sh
cargo +1.85.1 build --locked --no-default-features \
  --features backend,s3,signing,linux-static-policy
python3 scripts/generate-cli-reference.py target/debug/ravel \
  --output docs/reference/commands --check
```

Omit `--check` when deliberately refreshing the reference after a CLI
change. The generator uses the executable in a disposable empty working
directory and runs only help; it does not open an existing repository,
apply a manifest, or execute a pipeline. Check both grammar and
explanatory guides when changing an option's semantics.
