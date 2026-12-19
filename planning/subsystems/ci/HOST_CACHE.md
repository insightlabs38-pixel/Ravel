# Trusted-host output cache

This is an explicit local convenience, not a sandbox, reproducible toolchain, or validation authority. Ordinary trusted-host Runs never consult this cache.

The original serial cache accepts a pinned pipeline with one task with `deterministic_host_cache = true`, an absolute executable path, source-relative `inputs`, and exact ordinary-file `outputs`. It must not contain OCI tasks. For opt-in reuse per independent DAG task, see [isolated tasks](ISOLATED_DAG.md#optional-task-level-reuse). Use a short non-secret toolchain label you control:

```sh
ravel pipeline run pipeline.toml --from EXACT_COMMIT --trusted-host --host-cache-scope local-tools-v1
```

Use the equivalent `--snapshot EXACT_SNAPSHOT --component NAME` selector for a published Project Snapshot. Reuse cannot combine with a proposal, focused selection, OCI mode, or retry. A miss executes the task normally and can supply full evidence only because the task actually ran. A hit checks the stored artifact and records a new non-full-coverage receipt linked to the original Run. It never provides fresh logs, qualifies protected publication, or drives deployment.

The key covers the entire exact composed input tree, pinned pipeline/config, the entry executable bytes, OS/architecture, effective user/group and scope label. Changing even an unlisted source file misses; declared inputs do not assert that arbitrary host code is prevented from reading other files. Change the scope label when libraries, interpreters, subordinate tools, configuration, or other host inputs change. Do not use reuse for tasks depending on time, network, external state, randomness, or paths outside the pinned scratch tree. Choose digest-pinned OCI execution or a fresh uncached Run for stronger evidence. The cache is local to the repository or Project runtime.

Linux local smoke: `python3 tests/bench/host_cache.py /path/to/ravel`. The fixture alternates eight uncached and eight cached commands on a 200,000-line, 3.6 MB deterministic sort, checks every artifact identity, and reports the two distributions explicitly. One local run measured 92.9 ms median for fresh execution and 16.2 ms for verified reuse. This is a single runner and a single task, not a universal speed claim.
