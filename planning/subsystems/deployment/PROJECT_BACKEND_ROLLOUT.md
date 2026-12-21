# Coherent Project backends

Use a backend-enabled build, a local Docker daemon, and the exact digest-pinned images already present locally. At least one named service must include a `[services.backend]` runtime definition. A service without it is native static content with an exact `index.html`. Use one to four services and `migration = "none"`. The combined artifact budget is 256 MiB, counting each mounted copy; the static share is capped at 32 MiB with files up to 4 MiB each. Static-only release plans still use the separate static rollout mode. Use a build supporting mixed rollouts for a mixed specification.

```sh
ravel project rollout init-backend group --port 8910
ravel project rollout promote group release.toml --snapshot SNAPSHOT --run RUN
ravel project rollout serve-backend group --trusted-docker
ravel project rollout status group
ravel project rollout retry group --expect FAILED_GENERATION
ravel project rollout rollback group --expect CURRENT_GENERATION --to PRIOR_GENERATION
```

The supervisor verifies the recorded release, prepares the backends in dependency order, and checks the static bytes and every backend before a single route-map swap. A candidate that cannot become ready does not replace any route or expose candidate static files. A raced update drops its unselected containers. A restarted supervisor can reconstitute the prior generation before trying a newer one. Identical healthy runtimes can be reused by name. The supervisor checks readiness after activation and can replace a failed service once per observed generation without restarting healthy peers. It withdraws the route group if that bounded repair fails; explicit retry can try again. The explicit retry targets the exact failed generation, and rollback publishes a new desired receipt for a prior plan.

The listener serves GET and HEAD only at `/SERVICE/...`, on loopback. It strips the service prefix, preserves the remainder of the origin request path and query for backends, and does not follow backend redirects. A static service serves its verified index at its route root and exact files underneath it; HEAD returns metadata without the body. Services retain the single-backend resource profile and verified read-only artifacts. Dependency declarations order readiness; no service discovery, automatic network isolation, public exposure, automatic migration, or continuous fault-tolerance guarantee is implied. A rollout is not a sandbox for untrusted project code.

### Desired events and independent health checks

The Project backend supervisor uses the same committed Project rollout wake events as static serving. Local Run completions, followed-ref changes, promotion, rearm and retry can wake it immediately. On startup and after a missed notification it reconciles durable state on the same ten-second fallback. The previous 80 ms desired-state database loop is not required. Backend health still has its separate two-second check; it is not an idle-CPU or fault-tolerance guarantee.

A late observer must match both the exact desired generation and the previously seen problem before changing the serving receipt. This preserves an explicit same-generation retry or a newer diagnosis. The request thread can stop the event wait, and a wake fault does not itself evict healthy routes. The real Docker fixture checks coherent two-route updates, preserving a previous healthy generation through a failed candidate and an exact retry, one-service repair without replacing its healthy peer, and restart after rollback.

### Preflight a published candidate without changing routes

Run `ravel project release-preflight RELEASE.toml --snapshot EXACT_SNAPSHOT --run FULL_RUN_ID` to exercise startup of up to eight services with at least one pinned backend from an exact published Snapshot and successful full Run. It verifies release inputs, starts each trusted digest in dependency order with the normal backend controls, and checks all services together. It then verifies cleanup. There is no rollout listener, desired/serving change, or implicit promotion; candidate container health ports are local temporary loopback ports. This is an advisory startup check, not protected validation, a traffic canary, or a guarantee about mutable external services. Only use trusted images/configuration, as for the normal backend runtime. Manual migrations are refused. For mixed specifications, the probe checks the same bounded static artifact shape and bytes without attaching routes or starting a container for those services.

The probe has a distinct stable owner scope, not a serving rollout's owner. `ravel project release-preflight-recover` cleans an interrupted probe without needing the original release specification. It cannot select a production backend or route. Provider qualification checks a healthy and a failing candidate while the previous route retains its exact output, and a real process exit followed by scoped recovery.

The mixed-provider regression fixture checks one actual Docker API and
one native static page on the same loopback listener. A failed candidate
API preserves both prior routes, a healthy candidate changes both, and
rollback after restart restores both. An additional local test verifies
that a missing index or oversized static file cannot replace the desired
generation, without requiring Docker.

When a live group loses readiness and its bounded replacement cannot
restore the group, rollout status records the first observed unavailable
service by name as well as the cause. The supervisor withdraws the
complete group; a mixed static route does not keep serving half of a
withdrawn generation. The serving field is the last observation for
recovery, not a heartbeat. Re-arm only the exact failed generation.

### One local CI and rollout process

After registering an exact follow rule, use
`ravel project rollout supervise NAME pipeline.toml --component APP --docker --trusted-docker-backend`.
A launcher may add `--drain-on-stdin` and write a byte or close its
pipe to end admission, finish the current CI step, and run the same
owned-container cleanup as request-limited exit.
Here `--docker` selects the CI provider; the separate
`--trusted-docker-backend` grants the configured service launch. Explicitly
select `--trusted-host` instead of `--docker` for trusted host CI if desired.
The backend owner lock, local port, and Docker validation are acquired before
a new CI Run can start. A duplicate fails before admitting work. The same
durable CI-watch and coherent backend supervisor keep their own state, so a
failed build cannot replace a healthy generation. An optional request limit
drains the in-progress Run before exit. This is a foreground local workflow,
not a deployment service or distributed coordinator.

## Exact health fallback after activation

`ravel project rollout serve-backend NAME --trusted-docker --health-fallback DESIRED:RECOVERY`
accepts two exact generation UUIDs from this rollout. The left side
must still be desired at startup. Both generations pass the ordinary
migration-free backend checks. Initial deployment readiness and
one-service repair are unchanged. If the desired generation later loses
readiness and repair fails, Ravel starts and verifies the entire pinned
recovery generation before switching its routes together.

The original desired generation remains in place with a recorded
problem; `rollout retry NAME --expect DESIRED` re-arms it. If restarted
with the same pair, the supervisor holds the failed desired generation
only after the recorded recovery has passed startup health checks again.
The pair cannot apply to a newer desired generation, does
not recurse if the fallback itself fails, and is not written as policy
to the Project. This is on-demand recovery, not warm blue/green
traffic, uninterrupted service, or a rollback of outside data. If the
pinned recovery does not become ready, routes are withdrawn normally.

[Argo Rollouts post-promotion analysis](https://argoproj.github.io/argo-rollouts/features/analysis/#bluegreen-post-promotion-analysis)
can switch traffic to an earlier stable replica set; Ravel's local
version instead verifies an explicitly chosen immutable generation.
Like [Kubernetes deployment rollback](https://kubernetes.io/docs/concepts/workloads/controllers/deployment/#rolling-back-a-deployment),
the route/config revision is a distinct concern from external data.

### Optional warm recovery

Add `--prewarm-recovery` together with an exact `--health-fallback` pair
to keep one unpublished recovery route set ready for the specified
desired generation. The supervisor can reuse matching healthy
containers; otherwise the standby can need an additional container per
backend. This is an explicit local capacity choice, not the default.

The desired generation still starts and serves normally. An unready
standby does not block it; the usual on-demand recovery path remains
available. If repair fails later, the supervisor rechecks every standby
route and atomically selects it only if it still matches the exact
desired generation. A newer desired generation discards the old
standby. Startup and health deadlines, release evidence, and stored
desired authority are unchanged.
