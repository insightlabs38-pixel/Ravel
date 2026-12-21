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

With the optional backend feature, a service may carry a strict `[services.backend]` definition within its service row. It uses the same schema as ../deployment/BACKEND_DEPLOYMENT.md: digest-pinned image, direct argv, unprivileged container port, ordinary health path and literal environment. No secrets belong in it. The backend definition participates in the release identity, so a changed runtime configuration is a different plan even when the artifact bytes match. A static rollout rejects backend evidence rather than falling back to static serving.

This command only emits a plan. It does not build, release, open ports, run migrations, or change desired state.

For an operator-driven rollout, `project rollout promote-latest NAME SPEC --snapshot REV --pipeline EXACT_PIPELINE` selects the newest recorded full success for that exact published Snapshot and pipeline. It does not accept a newer cache replay/focused Run or substitute older same-content history. Pass `--expect CURRENT_GENERATION` after the first promotion. Repeating the exact plan keeps its generation unchanged. This is explicit unsigned promotion, not an alternative to a signed-promotion requirement.

### Follow an exact release policy

`project rollout follow NAME SPEC --ref main --pipeline EXACT_PIPELINE --expect CURRENT_GENERATION` explicitly arms automatic unsigned promotion while that rollout's local supervisor is running. The rule retains the validated spec, not a working-file path, and selects the newest full success for the exact published Snapshot on the selected ref. For a rollout with no desired generation yet, omit `--expect`. A focused/cache Run cannot move the rollout. Use `follow-status NAME` to see the last candidate and any admission problem.

Manual promotion or rollback fences the policy when it changes desired state. Re-arm with the new expected generation to resume, or use `unfollow NAME` to stop following without changing either pointer. An unchanged exact release does not create another generation. This is not a signature policy, an implicit service start, or a guarantee that a published Project ref cannot change during admission: the approved candidate is always pinned to a single exact Snapshot.

## Compare exact releases without deploying

`ravel project release-compare BEFORE_SPEC AFTER_SPEC --before-snapshot ID
--before-run ID --after-snapshot ID --after-run ID` compares two exact,
published Snapshot and successful full Run pairs. It reads authority and
artifact identities, not payload bodies or backend environment values.
The report distinguishes producer changes from changed service artifacts
and reports affected dependents in each generation separately. It never
combines edges from different generations into a path. It also reports
which exact component pins or manifest bindings changed, independently
of whether an artifact changed. It does not authorize promotion, start
a provider, or change a route.

`RAVEL_RELEASE_COMPARISON_PROOF=1 bash scripts/project-static-session-dogfood.sh`
verifies exact pins from two independent repositories, a changed service,
its affected unchanged dependent, an unrelated service, and refusal of a failed Run. The same session checks that the
last healthy deployment survives failure and restart.

## Trace a Change Set to recorded releases

`ravel project change-set evidence NAME --retained` starts with the
frozen selection, checks every selected and unchanged pin against its
exact proposal, and reports that candidate's recorded Runs, outputs and
published rollout generations. A draft has no candidate; a prepared
candidate can have Runs but cannot inherit release evidence. Separate
preview ledgers, equal-content Snapshots and later descendants are not
substitutes. This reads metadata only and does not infer live health.

`ravel project rollout trace-change-set NAME --retained` pages recorded
generations whose Snapshot carries **every** exact selected repository,
Commit and Tree pin from that published Change Set. It distinguishes the
direct publication from another Snapshot containing those same pins.
This is evidence of pinned inputs, not proof of ancestry, causation or
live service health; a generation matching only some pins is not a match.

### Rebuild starting from the archive alone

```sh
ravel project rebuild-release-archive ARCHIVE --expect ARCHIVE_ID --plan
ravel project rebuild-release-archive ARCHIVE --expect ARCHIVE_ID --trusted-host
```

The plan verifies the archived source and output bodies, reports the
required provider, program names and pinned OCI images, and does not
start a Run or query whether host programs are installed. If neither
`--component` nor `--pipeline` is supplied, Ravel finds an ordinary
tracked file with the exact archived configuration Blob in the pinned
Project Snapshot. The normalized Pipeline and exact source identities
must still agree. An identical copy is valid; discovery reports where
it found those bytes, not necessarily the producer's original path.
A semantically identical Toml file with different bytes does not qualify.

An actual rebuild still requires explicit `--trusted-host` or `--docker`.
It is non-authoritative and reports per-service output differences. On
the [offline QOI/engine holdout](../../../../../../scripts/release-rebuild-holdout.sh),
discovery chose the nested exact path instead of a semantic decoy, and
accepted an exact byte copy in the companion repository. The real codec
output matched in both arms; only a build embedding its working directory
changed. Both original Projects and their working copies were offline.

### Rebuild only an archived service

Add repeatable `--service NAME` to the rebuild plan or command for an
archived **isolated** Pipeline. The plan reports the requested services
and their exact dependency-closed task list in execution order. Omitted
services do not contribute tasks merely because they were deployed in
the same release. Serial shared-worktree Pipelines are refused rather
than silently changing what their commands can see.

A scoped rebuild still verifies the exact archive and pinned source.
It evaluates only the selected build tasks with the usual independently
verified dependency artifacts, compares only those services' outputs,
and records the restricted task set as non-authoritative. An unavailable
tool used only by an omitted service does not prevent the selected build.
Execution is qualified on Unix; the read-only plan can still describe
the requirements on Windows, where archive execution remains trusted
and serial. The plan does not claim programs or OCI images are installed.

The QOI/engine holdout removed an executable used only by the second
service. A whole rebuild failed. The selective run verified the prep
artifact and reproduced the codec output exactly, while the unrelated
task stayed blocked by the selected scope. Unknown, duplicate and
serial-pipeline selections are refused.
