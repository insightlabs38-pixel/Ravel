# Local deployment, rollout, and rollback

Ravel serves verified local outputs on loopback. It can track an
ordinary repository's static deployment or coordinate a Project's
coherent multi-service generation using an exact source composition
and a qualifying Run. These operations are distinct from
[development sessions](development.md), which start explicitly trusted
development services, and from previews, which inspect result bytes
without selecting them as desired deployment state.

## Understand desired and observed state

A **release** identifies exact source pins, the selected pipeline and
Run, and the verified service output identities. A **generation** is a
selection of that release for a particular local rollout. **Desired**
means that the rollout was told to select a generation. **Serving**
means that the supervisor has actually prepared and accepted it. A
desired generation can fail to activate, so inspect both fields before
telling someone which bytes are available.

A promotion request and observed serving state follow different paths.
If the supervisor cannot activate the candidate, the last healthy
generation can keep serving while the failed candidate remains visible.

```mermaid
flowchart LR
    R["Verified release"] --> D["Desired generation"]
    D --> C{"Can it activate?"}
    C -->|yes| S["New serving generation"]
    C -->|no| K["Keep last healthy generation"]
    C -->|no| E["Record the activation problem"]
```

A good operational handoff records the Project Snapshot ID, exact Run,
release or generation ID, and the observed endpoint. A new build on
the same branch or a renamed output directory does not identify the
same release. Use `project rollout trace` to see the pinned source
composition and artifact relationships behind a recorded generation;
`trace-pin`, `trace-change-set`, and `trace-artifact` answer historical
containment questions without changing the serving pointer.
Local status reports a compatible supervisor separately from HTTP health.
An unavailable or contested observation does not grant release authority
or imply a deployment failure.

## Rehearse a static rollout

A simple static release-outcome manifest names the task whose verified
result becomes a service:

```toml
schema = 1
migration = "none"

[[services]]
name = "site"
task = "build"
```

The build must declare and produce a suitable output, such as
`index.html`. Confirm that the recorded Run is a full qualifying
Run for the intended Snapshot. Inspect the plan before selecting it:

```sh
ravel --at review project release-plan "$PWD/release.toml" --snapshot SNAPSHOT --run RUN
ravel --at review project rollout init local --port 8080
ravel --at review project rollout promote local "$PWD/release.toml" \
  --snapshot SNAPSHOT --run RUN
ravel --at review project rollout status local
ravel --at review project rollout serve local
```

Use the current expected desired-generation guard via `--expect`
when an update is conditional on the previous operator choice.
Test the loopback endpoint from another shell while the foreground
supervisor runs. In the Project composition, the service path for this
example is `http://127.0.0.1:8080/site/index.html`. Use the actual
configured port and service name. A checked preview may be a better
fit if the goal is to inspect those bytes without moving a deployment.

For one ordinary component's static result, use the separate
`deploy init`, `deploy promote`, and `deploy serve` commands.
Standalone deployment is not an implicit projection of a multi-owner
Project. The backend commands are likewise distinct: qualified backends
require supported startup, confinement, and verified outputs, not an
arbitrary task interpreted as a web server.

## Follow one defined pipeline without losing the last healthy result

A follow rule records an explicit Project ref and exact pipeline
identity rather than “whatever built last”:

```sh
ravel --at review project rollout follow local "$PWD/release.toml" \
  --ref main --pipeline PIPELINE_ID
ravel --at review project rollout supervise local pipeline.toml \
  --component app --trusted-host
```

The compound supervisor can watch the chosen publication stream and
manage the serving state in one foreground process. Granting trusted
host authority here applies to executable tasks accepted by this
explicit rule; do not enroll an untrusted change stream casually.
If the intended pipeline definition changes, inspect it as a new
input rather than silently treating its path as proof of sameness.
`follow-status` shows the recorded cursor and result;
`unfollow` stops automatic promotion without swapping the current
generation. Use status to inspect a recorded failure without launching
another Run.

On supported providers, an update must prepare and validate its
generation before replacing the last healthy route. A failed build
does not gain promotion authority. A failed activation can leave the
previous generation serving while the receipt preserves the attempted
one for diagnosis. `rollout retry` rechecks the exact failed **desired**
generation; it is not another arbitrary selection of a newer Run.
Explicit rollback chooses a retained verified generation and stops a
follow rule where appropriate. Recheck observed state after rollback.

The [static rollout rehearsal](../../scripts/project-static-session-dogfood.sh)
exercises two successful updates, a failed third build, continued
serving of the previously verified bytes, and restart behavior. It is
a real local loopback exercise. It does not claim a distributed
production SLO or robustness to failures outside the tested contracts.

## Check configuration and preserve a usable recovery path

Use `project release-compare` to identify changed release inputs and
dependent services before changing the serving state. When working with
a supported trusted backend, `release-preflight` checks startup
without activating a live route. If preflight is interrupted,
`release-preflight-recover` handles its own retained state. The
container daemon and local listening host remain trusted. Optional
warm standby applies only to qualified matching conditions and is not
a substitute for a health check or a migration plan.

Choose the backup matching the intended recovery:

- `project rollout backup-artifacts` records exact generation outputs
  without copying the source.
- `project rollout export-generation` retains a verified static source
  capsule and its output relationship for offline restore or comparison.
- `project preview-rollout-backup` and `project preview-release-archive`
  can serve retained verified historical bytes without the original
  Runtime or application source.
- `project rebuild-release-archive` tests the selected build's
  reproducibility from recovered source. It distinguishes matching
  artifact bytes from a successful execution that produced a different
  result. A trusted native Pipeline can record portable per-platform
  command alternatives. The archive records the original host and command
  set, and the rebuild receipt identifies the one actually used. The
  [recovery guide](recovery.md) explains output comparison with either
  the complete archive or a sealed source-only capsule.

To answer whether an exact component revision reached any published
Project ref, pending Change Set, or recorded rollout generation, run:

```sh
ravel project delivery web --commit NATIVE_COMMIT --ref main --carries
```

The report separates exact native ancestry from copied or reverted
changes. A generation may be recorded as serving even when its local
supervisor has stopped, so the report keeps that durable record separate
from a live observation. It does not make an HTTP request or verify
service availability. See the [command reference](../reference/commands/project.md)
for retention, filters and continuation options.

These mechanisms roll back application *delivery*, not database
schema, persistent volumes, or business state. This local listener is
not a hosted public ingress, an authentication service, or an
automatic TLS/DNS management feature. Maintain the separate
[restore procedure](recovery.md) for exact source and output data and
validate it with the original source and Runtime disconnected.
