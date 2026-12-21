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

This is a trusted interactive development environment, not a preview, persistent deployment, or workload sandbox. Ravel generates the Compose document itself, does not build/pull images implicitly or mount the Docker socket or arbitrary host files, and uses a non-root identity, read-only image root, bounded temporary storage, and fixed CPU/memory/PID limits. Service networking uses a dedicated Compose bridge and is not an egress restriction. Environment values are literal and persisted locally; do not include secrets. Arbitrary Compose files, persistent service volumes, secret injection, host/remote providers and Docker Desktop are outside this profile.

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
identical; stop it before choosing a new pin. The definition itself provides no build or publication authority.
An optional per-service tracked source view is scoped below. Unpinned inputs keep their existing behavior.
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

## Give each service only its pinned source inputs

In a pinned development definition, a service may declare:

```toml
[services.web]
# Supply the ordinary image and argv fields too.
tracked_inputs = ["apps/web/public", "deps/theme/colors.css"]
```

Repository inputs are repository-relative. Project inputs use the
published component mount paths, regardless of which component holds
the development definition. Services without `tracked_inputs` see no
additional files; those with inputs get a fresh, private view mounted
read-only at `/ravel/source`. Directory picks include their tracked
descendants. Nothing reads an untracked file, follows a Gitlink URL,
or binds the original working directory. Use an exact `--revision` or
`--snapshot` with the same explicit Docker trust as before.
`--source-byte-budget` admits the aggregate logical views before any
source body is copied (512 MiB by default).

Ravel stages exact native bytes, records each service view's content
witness, and checks it before starting or restarting a service.
Stopping a healthy deployment does not require re-opening its source
Project. A changed staged view cannot silently authorize service
startup. A normal stop retires its own verified view; unknown or
changed local contents are left intact. The [Compose bind
policy](https://docs.docker.com/reference/compose-file/container-spec/#volumes)
uses a fixed target, `read_only: true`, and no implicit host path
creation. No arbitrary host path is admitted. This is an explicitly
trusted local provider workflow, not an isolation claim against the
container daemon or other processes running as the same host user.

### Size services for a larger workload

Services default to ceilings of one CPU core and 512 MiB RAM. Override
both fields together where the source actually needs more:

```toml
[services.web.resources]
cpu_millis = 1250
memory_mib = 640
```

The runner still applies the PID limit, non-root identity, read-only root,
bounded temporary space, and no additional swap. Managed CPU limits are
expressed in thousandths of one core. Any increase above a per-service
default requires an explicit aggregate budget on `dev up`; adoption of
that resource policy never comes from the checked-in file alone. The
budget covers all services, not just the one with custom limits. For a
second default service, use `--resource-budget 2250:1152` or greater.
Both dimensions are checked before any environment state is created.
Existing limits do not change under a running configuration. A restart of
an already admitted service uses its recorded resource settings.

`ravel --json dev validate FILE` reports exact per-service and total
requested limits without Docker or Runtime creation. Include
`--resource-budget CPU_MILLIS:MEMORY_MIB` to test admission. This is a
portable configuration check, not a guarantee that Docker or the host
can provide those resources.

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
