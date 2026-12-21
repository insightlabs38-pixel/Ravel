# Local Docker pipeline profile

Run only source and images you trust. This profile applies Docker controls but is not a general-purpose sandbox. It does not grant host execution or claim reproducible results on arbitrary daemons or platforms.

Every task in an OCI pipeline declares an image by repository and SHA-256 digest. A pipeline cannot mix OCI and host tasks. The CLI requires an explicit `pipeline run pipeline.toml --docker`; `--trusted-host` refuses that pipeline. Pull the exact digest before running the pipeline. Ravel never pulls it implicitly. For an exact platform, pin that platform's manifest rather than a multi-platform index.

Ravel uses the local Linux Docker socket and a numeric non-root UID/GID. It starts containers with no network, no added capabilities, a read-only image filesystem, and fixed CPU, memory and PID limits. The only Ravel-provided bind mount is a disposable, writable copy of the pinned source, not the original checkout. Tasks share that copy in dependency order. Capture of declared artifact outputs and provenance follows the same path as native Runs.

Ordinary success, failure, timeout and cancellation remove the task container. If the runner is killed or the daemon stops responding, the Run stays recoverable. Restore the daemon and use `pipeline recover RUN_ID` to remove its active container and mark the Run interrupted; the command does not replay tasks. Docker availability alone does not qualify runtime behavior. The dedicated hosted test uses an explicit pinned fixture and checks artifacts, exit/timeout behavior, actual controls and interrupted cleanup. Windows/macOS execution, Podman, Compose services and reusable build-cache eligibility are not part of this profile.

A pipeline can opt into verified local replay only for a single deterministic OCI task with declared outputs. Set `deterministic_cache = true` in that task and pass `pipeline run ... --docker --reuse`. The exact frozen source/config, task definition, pinned locally resolved image, Docker engine, kernel and user identity participate in the key. The task must not depend on clocks, nondeterministic resources, or effects outside its declared outputs. The option does not pretend that containers make such code deterministic automatically.

On an exact hit, Ravel rechecks artifact bytes and records a separate Run for the actual selected history, linked to the producing Run by `cache_of`. It does not claim the task executed again or allow that replay to attest a protected Snapshot or promote a deployment. Run without `--reuse` for fresh full evidence. Logs remain with the producer. Cache is local; host pipelines, mixed graphs, focused Runs and Snapshot proposals do not use this profile.

### Reuse under an exact input projection

For a native repository or a published Project Snapshot, an explicitly deterministic single OCI task with nonempty declared inputs and outputs may run with `pipeline run PIPELINE --docker --reuse-scoped`. This is a separate cache from full-source OCI reuse. The task receives a fresh tree containing only those exact committed paths; a directory input includes its whole selected subtree. If a task needs config files, scripts or other source at runtime, declare them too. Working edits and omitted paths are not mounted.

The projection identity covers visible paths, ordinary file modes and verified object identities. It ignores IDs of parent directories whose omitted siblings cannot be observed. The cache additionally binds the pinned pipeline/configuration, Docker image and runtime context. A changed projected input misses; a change to only an omitted path may hit. A miss really executes the task, but **neither scoped execution nor replay is full validation evidence**. Each receipt exposes its projection; a signed output statement retains that identity. For a Project, use the exact `--snapshot` and `--component` inputs and declare source paths at composed mounts, such as `apps/site/src`. The supervisor resolves and opens only selected component bindings. A declared mount or virtual mount ancestor includes its whole published selection, but missing explicit descendant paths still refuse. Proposals, focused execution, trusted-host execution and retries remain separate. A cache hit may carry a new exact Snapshot with content changes in omitted components; it is still not full validation.

The task's deterministic declaration still applies: it must not depend on clocks, fresh materialization timestamps or ambient state not fixed by the OCI execution profile. This is reuse for explicitly eligible tasks, not an independent reproducibility proof.

### Explicit independent OCI workers

Set `isolated_jobs = 2` through `8` for a digest-pinned OCI DAG and select `--docker` as usual. Independent ready tasks get separate disposable checkouts; only verified dependency outputs are mounted into a dependant's checkout. Without this setting the existing sequential shared-checkout profile is unchanged. There is no host fallback, and this profile does not use the single-task OCI cache or adaptive native host timing. Focused selection remains separate.

The per-container policy (non-root identity, no network, read-only image, dropped capabilities and bounded resources) is unchanged. An unconfirmed cleanup leaves its attempt active for exact Run-owned recovery rather than marking a potentially live container as a normal terminal failure. The dedicated provider test covers simultaneous private mounts, a verified joined artifact, and actual interruption with two active containers. Local parser/scheduler tests are not provider qualification.

### Confirm the provider's launch contract

Before starting a newly created task container, Ravel reads back the
container's exact ID and the effective Docker configuration. It checks the
literal pinned image/command, numeric non-root user, working directory,
network isolation, read-only root, capabilities and resource limits. The
private checkout bind and bounded scratch tmpfs are the only accepted
mounts. An image that adds an unexpected writable volume is not eligible
for this policy. Ravel starts the verified ID, not a newly resolved name.

Inspection has bounded output and uses the task deadline and cancellation.
Ravel does not capture the container's environment in this check. An
unverified configuration never launches task code and follows the
owned-container cleanup/recovery path. This checks the local trusted
daemon's configuration; it does not prove kernel enforcement against an
untrusted daemon or make containers a general-purpose sandbox. See Docker's
[inspection interface](https://docs.docker.com/reference/cli/docker/container/inspect/)
and [runtime options](https://docs.docker.com/engine/containers/run/).
