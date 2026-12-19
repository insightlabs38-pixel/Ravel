# Coherent local Project static rollout

A static rollout serves all selected service artifacts from one published Snapshot and one successful full Run. Each selected artifact needs a root `index.html` and is served at `/SERVICE/index.html` through one loopback listener. Direct GET/HEAD and artifact-relative paths are supported; no external hosting or dynamic backend is implied.

```sh
ravel project rollout init site --port 8910
ravel project rollout promote site release.toml --snapshot SNAPSHOT --run RUN
ravel project rollout serve site
ravel project rollout status site
ravel project rollout retry site --expect FAILED_GENERATION
ravel project rollout rollback site --expect CURRENT_GENERATION --to PRIOR_GENERATION
```

Use the same strict release-service definition documented in PROJECT_RELEASE_PLAN.md. Follow-up promotion requires `--expect CURRENT_GENERATION`. Only `migration = "none"` is eligible; manual or irreversible migration is not executed or rolled back.

The supervisor independently verifies and bounds all artifacts before switching the single in-memory route map. A corrupt candidate changes neither old service's route, and restart reloads only verified complete generations. The desired pointer is a compare-and-swap transaction. Serving status is the last observed generation, not a heartbeat or a guarantee the foreground supervisor is running. During warmup the listener may wait while reading a candidate; the bounded static profile is intentionally not a high-throughput gateway. If a temporary verification problem has been repaired, explicit retry rechecks that exact desired generation and keeps the previous complete map until it verifies. It cannot retry a stale or healthy generation and creates no new generation. Rollback verifies the old immutable artifacts again and cannot undo mutable state. The separately qualified backend mode is documented in PROJECT_BACKEND_ROLLOUT.md; this static path never opens a Docker provider.

### Foreground lifecycle

The Project static supervisor shares the standalone blocking HTTP path and independent event reconciler. New desired generations, explicit retry/rearm, and matching successful Runs advance durable runtime epochs; a local Project ref publication also hints to listeners of that exact ref. Ref observations and runtime admission are re-checked at startup and across lost hints. This is a same-binary foreground process, not a required daemon or a Docker backend claim.

Follow validation is expensive outside the transaction. At final admission it takes a short Project authority reservation and rechecks the exact followed ref before committing the runtime desired CAS. A stale candidate cannot claim the desired slot or be recorded as a failed attempt for a different ref. HTTP serves complete immutable sets of mounts; a stalled request holds its original generation, and corrupt new content preserves all healthy mounts. Tests exercise a live full Run after supervisor startup, unrelated ref filtering, a stale exact Snapshot with equivalent content, rollback, and interrupted serving recovery.
