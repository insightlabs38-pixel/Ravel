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

With the optional backend feature, a service may carry a strict `[services.backend]` definition within its service row. It uses the same schema as BACKEND_DEPLOYMENT.md: digest-pinned image, direct argv, unprivileged container port, ordinary health path and literal environment. No secrets belong in it. The backend definition participates in the release identity, so a changed runtime configuration is a different plan even when the artifact bytes match. A static rollout rejects backend evidence rather than falling back to static serving.

This command only emits a plan. It does not build, release, open ports, run migrations, or change desired state.
