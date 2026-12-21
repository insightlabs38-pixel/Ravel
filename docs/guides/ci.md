# Local CI and artifacts

A pipeline is a strict versioned definition of task arguments,
dependencies, selected inputs, and outputs. Ravel resolves source before
execution and records the immutable input in a **Run**. An explicitly
trusted native task runs with the host permissions granted to Ravel. A
pinned optional container profile constrains the provider resources it
declares; it is not a general sandbox guarantee.

```sh
ravel --at checkout pipeline run pipeline.toml --trusted-host
ravel --at project pipeline run pipeline.toml --snapshot EXACT_ID --trusted-host
```

The first command is a repository run; the second uses an exact published
Project composition and not the assembled working files. Confirm the
configuration path and intended source, especially before trusting a
copied definition. Run status, task logs, and output manifests are kept
separate. Parallel independent tasks can exchange declared outputs only
after their dependencies finish.

A verified artifact identity describes its paths, content, sizes, and
modes. Identical output bytes can be selected or reused across Runs, but
they do not inherit another Run's source or approval. Protected review
requires the specific qualifying fresh evidence. A cache hit can make an
ordinary repeated build cheaper without authorizing a release.

Use an explicit artifact pin to retain important content independently of
its original Run. Named pin backups can restore content even after both
the producing Run store and repositories go offline. Selective restore
reads only its exact payloads; whole-set import verifies the full pack
before exposing any named pin. Neither route creates a Run or release
authorization.

The [artifact and pin guide](../internal/development/planning/subsystems/ci/ARTIFACT_EXPORT.md)
covers portable bytes, selective reads, and ordinary recovery. The
[development environment guide](../internal/development/planning/subsystems/development/DEV_ENVIRONMENT.md)
covers immutable per-service input mounts and aggregate resource admission.
