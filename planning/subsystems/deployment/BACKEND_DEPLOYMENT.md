# Local artifact-backed deployment

This optional Linux Docker profile is separate from static deployment and interactive development. Build with `cargo build --locked --features backend`. It binds a stable loopback endpoint and stores desired and observed generations independently.

A backend definition selects a digest-pinned image, a direct command, an unprivileged container port and a health path. For example, an existing successful pipeline can emit `index.html`, then use a trusted preloaded BusyBox image with:

```toml
schema = 1
image = 'busybox@sha256:aa0fa572d0630601cc88d8f42cd617c4703cef2448bef4a1dbfdcd7c64c39e8a'
argv = ['/bin/httpd', '-f', '-p', '8080', '-h', '/artifact']
container_port = 8080
health = '/'
```

```sh
ravel backend init demo --port 8910
ravel backend promote demo backend.toml --run RUN_ID --task web
ravel backend serve demo --trusted-docker
ravel backend status demo
ravel backend retry demo --expect FAILED_GENERATION
ravel backend rollback demo --to PRIOR_GENERATION --expect DESIRED_GENERATION
```

Use `--project` to work in a Project Runtime. Promotion selects an artifact from a successful **full** Run, preserving exact history and run provenance. Later promotions require `--expect`. The supervisor verifies artifact contents, mounts only that copy read-only, starts a non-root container with fixed resource limits, and switches requests only after healthy loopback checks. A failed candidate does not replace the healthy route. Rollback selects a prior artifact/configuration; it cannot undo application state or outside side effects. Use `backend stop --expect ...` while serving, or stop the foreground supervisor. Restart rechecks recorded state and removes stale Ravel-owned containers.

The front route supports bounded ordinary HTTP GET and HEAD on loopback. It is not an internet HTTP gateway, upload proxy, WebSocket endpoint or remote management plane. The service uses Docker's normal networking, not network isolation. No persistent application volumes, implicit image pulls or secrets are supplied. Use trusted image/source and do not put secrets in the retained literal configuration.

A candidate's private output is now verified while copying bytes for its container instead of reading them first and then reading them again for the copy. Declared size and full Blob identity are checked on the same verified stream. A late corrupt file destroys only the failed candidate's private directory, and Docker is never started with partial input. Ordinary user-requested artifact export retains its complete preflight before destination creation.

The supervisor wakes on committed desired-state changes rather than running a fixed short SQL polling loop. A separate health deadline checks the live container; periodic reconciliation covers missing hints and changes from older processes. An explicit retry requires a persisted failure on the exact desired generation. It re-arms that generation without replacing the last healthy route or minting a new generation.

The loopback proxy refuses a GET with a known decoded body larger than
4 MiB before consuming the body. It returns the existing 502 message.
Unknown-size bodies are still read only through the same byte limit;
HEAD continues to return response metadata without a payload. A real
loopback test holds the producer until after the response, and separate
controls cover an ordinary length, HEAD, and an over-limit chunked body.

A Docker timeout identifies the failed lifecycle phase and its original
deadline, without logging command arguments or environment values. This
does not extend startup or health budgets and does not automatically
retry an unconfirmed provider mutation.
