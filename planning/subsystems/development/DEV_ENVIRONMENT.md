# Local multi-service development

`ravel dev validate dev.toml` checks a strict service definition without contacting Docker. A small two-service example is in `examples/dev/dev.toml`.

With local Linux Docker Compose and trusted digest-pinned images already loaded, run:

```sh
ravel dev up demo examples/dev/dev.toml --trusted-docker
ravel dev status demo
ravel dev port demo web 8080
ravel dev logs demo web
ravel dev shell demo web
ravel dev restart demo web
ravel dev down demo
```

Pass `--project` to scope the environment to a Project rather than the current repository. Each environment records the exact validated configuration and has its own stable Compose project identity. Once healthy, repeating `up` with the same configuration does not recreate services. Stop it before replacing the configuration. Dependencies with health checks become ready before dependent services start. Ports publish only on loopback; an omitted host port is allocated by Docker and may be reassigned on explicit restart. Re-read it with `dev port`. A successful `up` confirms the published endpoints are reachable from the host. An initial failure attempts to remove the partial environment. Stopping retains the last bounded combined logs.

This is a trusted interactive development environment, not a preview, persistent deployment, or workload sandbox. Ravel generates the Compose document itself, does not build/pull images implicitly or mount the Docker socket/host files, and uses a non-root identity, read-only image root, bounded temporary storage, and fixed CPU/memory/PID limits. Service networking uses a dedicated Compose bridge and is not an egress restriction. Environment values are literal and persisted locally; do not include secrets. Arbitrary Compose files, persistent service volumes, secret injection, host/remote providers and Docker Desktop are outside this profile.

## Reopen an immutable development definition

For a tracked definition use `--revision COMMIT`, or for one from a
published Project Snapshot use `--snapshot SNAPSHOT --component NAME`.
The path is relative to the selected repository or component, not to
the caller's working directory.

```sh
ravel --json dev validate dev.toml --snapshot SNAPSHOT --component app
ravel dev up demo dev.toml --snapshot SNAPSHOT --component app --trusted-docker
ravel dev status demo --project
ravel dev down demo --project
```

Validation does not contact Docker. Dirty bytes, current component heads
and other components are not substitutes for the pinned definition. The
durable environment records its exact source, including the component
Commit and definition Blob. A running or interrupted startup cannot
silently adopt a different pin even when its normalized configuration is
identical; stop it before choosing a new pin. Only the definition is
replayed: nothing mounts the historical source tree or supplies build or
publication authority. Unpinned inputs keep their existing behavior.
Older binaries cannot manage the new source-bound durable state.

The real Ravel holdout imported the exact Git history at
`1f3a32300b07119c59c81e682b13c66c4eeaef1448a0b2912f57324e43f22803`
using `git import --from-commit HASH --compact-blobs --group-metadata
--preserve-signed --into NEW SOURCE`. After placing invalid dirty bytes
at `NEW/examples/dev/dev.toml`, `dev validate examples/dev/dev.toml
--revision main` selected the same normalized definition and `seed` and
`web` services as independent Git extraction of that file. Native deep
verification checked 825 Commits, 5,536 Trees and 5,321 Blobs. No
containers started in this holdout; the dedicated Docker test checks
that a running Project environment refuses a new pin until stopped.

### Logs after a failed start
Before cleaning a failed inactive start, Ravel attempts to save the
bounded combined Compose output from that startup attempt. Stopped
`dev logs` reports the exact current saved attempt, or says none was
captured; it doesn't substitute output from an older configuration or
a previous start of the same configuration. A retry of an interrupted
starting attempt keeps its identity. A failed repeated `up` on an
already-active environment still does not trigger cleanup. When
upgrading an older environment with no attempt record, its existing
plain saved log is still readable.

The attempt record is separate from the existing environment state
format. The provider behavior is the same [Compose readiness
wait](https://docs.docker.com/reference/cli/docker/compose/up/) and
bounded [Compose logs](https://docs.docker.com/reference/cli/docker/compose/logs/)
under the same exact local environment. The native log-receipt tests
cover the bounded tail and same-configuration stale-output refusal.
The real Compose lane qualifies failed first starts and failed
replacements after an earlier successful shutdown.

The native recovery fixture exits the owning process both after replacing
the log marker and after persisting the Starting intent. In either case
reopening refuses the old capture. The hosted interruption fixture holds
readiness inside an owned test container, kills the Ravel starter, then
checks the resumed attempt, original container, loopback output and cleanup.
