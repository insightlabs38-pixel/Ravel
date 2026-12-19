# Local Docker pipeline profile

Run only source and images you trust. This profile applies Docker controls but is not a general-purpose sandbox. It does not grant host execution or claim reproducible results on arbitrary daemons or platforms.

Every task in an OCI pipeline declares an image by repository and SHA-256 digest. A pipeline cannot mix OCI and host tasks. The CLI requires an explicit `pipeline run pipeline.toml --docker`; `--trusted-host` refuses that pipeline. Pull the exact digest before running the pipeline. Ravel never pulls it implicitly. For an exact platform, pin that platform's manifest rather than a multi-platform index.

Ravel uses the local Linux Docker socket and a numeric non-root UID/GID. It starts containers with no network, no added capabilities, a read-only image filesystem, and fixed CPU, memory and PID limits. The only Ravel-provided bind mount is a disposable, writable copy of the pinned source, not the original checkout. Tasks share that copy in dependency order. Capture of declared artifact outputs and provenance follows the same path as native Runs.

Ordinary success, failure, timeout and cancellation remove the task container. If the runner is killed or the daemon stops responding, the Run stays recoverable. Restore the daemon and use `pipeline recover RUN_ID` to remove its active container and mark the Run interrupted; the command does not replay tasks. Docker availability alone does not qualify runtime behavior. The dedicated hosted test uses an explicit pinned fixture and checks artifacts, exit/timeout behavior, actual controls and interrupted cleanup. Windows/macOS execution, Podman, Compose services and reusable build-cache eligibility are not part of this profile.
