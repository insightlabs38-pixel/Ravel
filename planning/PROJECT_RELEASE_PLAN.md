# Coherent Project release planning

```sh
ravel --json project release-plan release.toml --snapshot SNAPSHOT_ID --run RUN_UUID
```

This verifies a read-only recipe for one logical Project and one published Snapshot. It requires a successful **full** Project Run with that exact history and effective content. Focused, cache-replay and equivalent-content Runs from a different history cannot authorize the plan. Every service names one successful task attempt and must have one verified output artifact. The result fixes service dependency order, immutable artifact IDs and migration declaration. Configuration declaration order does not change the result; changes to Run provenance or migration do.

```toml
schema = 1
migration = "none" # or "manual"; never runs an automatic database migration

[[services]]
name = "api"
task = "build-api"

[[services]]
name = "site"
task = "build-site"
requires = ["api"]
```

This only emits a plan. It does not build, release, open ports, run migrations, or change desired state. Coordinated candidate warmup, a single health-gated front-route swap, runtime definition fingerprints, persisted generations, and coherent rollback remain open. A future release should bind those runtime definitions before deployment, not infer them from task names.
