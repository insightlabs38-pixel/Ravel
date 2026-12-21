# Local development environments

A development environment is a named, explicitly trusted Compose
session on a local Docker provider. It is for running a handful of
cooperating services while investigating or developing software. It is
not a checked-out Project, a protected CI Run, or a production rollout:
starting a development service has no authority to publish any of them.
The CLI generates its own bounded Compose declaration from the Ravel
schema instead of running an arbitrary Compose file from the repository.

## Describe the session

Define services in TOML, including their direct command arguments and
digest-pinned images. This sample is intended for validation and is
not runnable until you replace the placeholder with the digest of a
local image you control and whose executable is appropriate:

```toml
schema = 1

[services.viewer]
image = "example/viewer@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
argv = ["/usr/local/bin/viewer", "--source", "/ravel/source"]
tracked_inputs = ["examples"]
ports = [{ target = 8080 }]
resources = { cpu_millis = 500, memory_mib = 256 }
```

Use `needs = ["service-name"]` when another declared service must be
started first. A service may declare a health-check argument vector via
`health`; when a dependency exposes that check, the generated session
waits for health rather than merely observing that the process started.
Health checks should be specific to what the companion services
actually need. Successful startup is not evidence that every application
operation is correct.

| Field | Intended use |
| --- | --- |
| `schema` | Select development schema `1` and reject unknown fields. |
| `services.NAME.image` | Choose a local OCI image by repository and SHA-256 digest. |
| `argv`, `health` | Specify direct executable and argument vectors; no implicit shell expansion. |
| `needs` | Name other declared services in a valid, acyclic dependency graph. |
| `environment` | Supply explicit bounded strings, not secrets written into a committed definition. |
| `ports` | Select container ports and optionally a distinct unprivileged host port. Published ports are loopback only. |
| `tracked_inputs` | Select exact portable files or directories from an immutable native definition context. |
| `resources` | Declare per-service CPU and memory ceilings. Defaults are one core and 512 MiB when not overridden. |

Development services can use explicitly selected verified source paths
through a generated read-only view at `/ravel/source`. This view is not
a bind of your dirty working directory or an arbitrary host directory.
If you change a source file, use a new committed input rather than
assuming the service saw the edit through an unchanged pin.

## Validate first and then deliberately start

Run validation on the file or on its tracked revision. Validation does
not contact Docker. To start a session with tracked inputs, the definition
must identify immutable source so the staged inputs can be independently
resolved and checked:

```sh
ravel dev validate dev.toml --revision commit:SOURCE_ID --resource-budget 500:256
ravel dev up review dev.toml --revision commit:SOURCE_ID \
  --resource-budget 500:256 --trusted-docker
ravel dev status review
ravel dev port review viewer 8080
ravel dev logs review
ravel dev down review
```

Use `--snapshot SNAPSHOT --component NAME` for a pinned Project definition.
Use `--project` for subsequent lifecycle operations stored in that
Project's Runtime. The CLI's `--source-byte-budget` admits aggregate
logical source bytes for tracked mounts; it is separate from the
runtime memory budget. When explicit resource overrides require an
aggregate admission choice, supply `--resource-budget CPU_MILLIS:MEMORY_MIB`.
For example, two services needing 750 and 500 milli-CPU and 384 and
256 MiB require at least `1250:640`. This sum checks the whole requested
composition before launch. Each service still keeps its own declared
limit; this does not pool free capacity dynamically like the CI
scheduler's optional reservation tokens.

The generated provider configuration includes a read-only root, a
bounded writable temporary area, a PID limit, and no extra Linux
capabilities. It binds a requested port only to loopback. Tooling and
Docker access remain within the trusted host boundary; this is not a
claim about arbitrary multi-tenant isolation. Do not convert the
generated configuration to host network access or unrestricted
directory mounts and assume the same qualification still applies.

## Investigate a live or stopped session

Use `dev status` to distinguish requested services, observed state,
and pinned source. Use `dev logs` to inspect retained capped output
instead of assuming startup completed. `dev shell NAME SERVICE --
ARGV...` executes inside a named service and requires the same trust
you placed in the environment. `dev restart` is a lifecycle action,
not permission to change the exact source behind the same input receipt.
`dev down` stops the owned composition and retains its last combined
logs. It is not a database backup or a release rollback.

If an immutable view fails to prepare or a required port is unavailable,
inspect the exact definition and resource admission. Raise a budget
only to cover the intended work. A host with no supported Docker
provider cannot be made equivalent by running the same commands
unconfined. See [pipelines](ci.md) when the goal is a durable, exact
result rather than a live coding session, and [deployment](deployment.md)
when the goal is to activate a reviewed generation.
