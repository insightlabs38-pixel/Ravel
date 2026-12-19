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
