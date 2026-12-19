# Ravel execution state

## Checkpoint: 19 December 2026, 07:17 UTC

- Code Olympics Endurance. Work began after the official start. Authoritative branch is `develop`; preserve `main` and all prior CI runs. No public tag, release, or submission without owner approval. Judged work ends **21 December 18:00 UTC**.
- One source writer. Resume from the actual remote head and the first incomplete verified task; never infer completion from local artifacts. Ravel work does not write to ZeroS3.
- The owner-approved H12 directive supplements v2.2. Finish the in-flight exchange work, then close main-queue gaps in Windows worktrees, independent workspaces, execution/cache, lifecycle events, and integrated storage. New X1–X6 stretch research waits until the original main queue is complete.

## Proven workflow

1. Native repository: stage, build canonical objects, branch/switch, commit, diff, merge, replay with recorded resolutions, operation history/undo, verify, and immutable history/blame. Ordinary journaled switch now writes and recovers on Windows; native Windows regular-file merge also passed. Replay and reversal are separate.
2. Model C: independent repositories and Project manifests, stable Changes, frozen proposals, Change Sets and exact published Snapshot pins. Prepare/resume validates durable repository receipts and refuses stale publication. Reviews and line provenance operate on immutable snapshots, including multiple pools.
3. Snapshot → protected CI → verified artifacts → immutable deployment. A real local watch creates an exact Run once. An unchanged component stays pinned; failure/rollback keeps prior healthy content. Static hosting requires no Docker. Optional OCI/provider capabilities have separate gates and trust boundaries.
4. Exchange and recovery: local SHA-1 Git import/export/check/divergence; deterministic native bundles, local filesystem transfers, raw/optional compact Blob packs, exact named-ref Project backup/change-only increments and offline restoration. Optional S3 uses explicit endpoint and conditional publication. No implicit network or hash-algorithm conversion in ordinary native operations.
5. Provenance/operations: optional native signing, deep doctor, bounded Project CI impact and evidence-based bisect. Scope and unsupported cases are stated in subsystem notes.

## Latest exact qualification

- `952101c`: exact full gate 275 pass, 0 fail, 40 dedicated ignores; strict lint/format, integrated dogfood, four-platform portability, default CI, OCI and signing. The private Linux x86-64 full package passed its own unpacked qualification.
- `0b4d8ae`: clean Linux all-feature gate **242 passed, 0 failures, 40 dedicated/measurement ignores**; strict lint and formatting; 1 MiB CLI smoke; integrated two-repository protected CI/watch, static rollout, and offline thin restore.
- `0b4d8ae` hosted default CI run 50452092798 passed. Hosted four-platform portability run 50452092821 passed. `fb8952b` default, S3 and all four platform jobs passed independently. Keep older runs.
- `00a046c`: clean Linux all-feature gate **255 passed, 0 failures, 40 dedicated/measurement ignores**, strict lint, formatting, and the fully integrated workflow including reused Project remote objects.
- `9777096`: all four hosted platform jobs passed (50454407081). The native Windows job actually exercised ordinary add/replace/remove and dirty refusal, four process-exit recovery points, and alias/readonly/foreign-mode refusal. This is not a power-loss or Windows merge/replay claim.
- `2416baf`: clean Linux all-feature gate **266 passed, 0 failures, 40 dedicated ignores** and integrated workflow; hosted CI and all four portability jobs passed. `4c07bca` native Windows job passed clean/resolved merge and interrupted fast-forward/cleanup.
- H12 Git durability: on Linux/macOS final bare export appears by no-replace move; compatibility fallback refuses incomplete markers within Ravel. An explicit durability mode flushes payloads and is slower; the ordinary path is not sold as power-loss proof. Separate proof covers process cuts, late collisions, and exact Git refs/HEAD/fsck. See [Git exchange](subsystems/exchange/GIT_EXCHANGE.md).

## Next actions

- Standalone filesystem remotes now copy verified native objects directly. The final four-pair ext4 run cut the 1,024-file clone 2.98→1.74 s and the 48 MiB clone 459→205 ms; every receipt matched and both cut/retry paths passed. See [local remote](subsystems/exchange/LOCAL_REMOTE.md).
- Filesystem Project remotes now publish exact named refs from a verified object bank, reusing shared component/generation payloads. Both ext4 physical holds reduced update time and allocation; disjoint initial ingest was slower. The old full-archive local ref migrates at the same Snapshot. Offline bundle and S3 formats remain unchanged. Next: native Windows checkout/recovery, then deeper original queue work.
- Retain rejected experiments in [the canonical engineering backlog](backlog/IDEAS.md). Additive verified live Blob pack reads are qualified; packed-only refs, retirement, complete pack inventory and reclamation remain gated. Incremental S3 Project exchange is still outstanding.
- Windows regular-file merge now shares the journaled switch executor, with portable exact resolution/parent tests and a Windows fast-forward cut fixture. Native Windows merge CI passed; replay and reversal remain platform-separated.
- Continuous Project CI watch now wakes on exact local ref publication and reconciles missed hints from a durable coalesced epoch. One-shot, authorization and immutable Run semantics stay intact. Explicit isolated trusted-host DAGs now execute up to eight independent tasks with verified artifact handoff; four-way native compilation 11.59→3.15 s with identical artifacts. Opt-in isolated task caching now reuses exact projected inputs and dependency artifacts; four single-file edits saved 76% median CPU with matching artifacts. Mixed replay remains non-authoritative. Standalone static deployment now consumes transactional local events, keeps verified serving during changes, and idles without periodic accept polling. Coherent Project static rollout now consumes committed Run/ref and operator events on the same supervisor, fenced against concurrent ref advance.
- Writable Project provisioning now creates independent named component checkouts on Linux/macOS, records exact physical ownership, resumes two real process cuts without discarding local edits, and refuses occupied destinations. Exact committed checkout outputs now prepare protected Project proposals with persistent workspace provenance, unchanged owner refs, and dirty/staged bytes excluded.
- Keep the release candidate tied to an exact tested commit. Full end-to-end gate: `bash scripts/qualify-local.sh --full`. Packaged binary validation: `bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz full`. Provider-specific tests and physical holdouts are separate.
- Prior development decisions and measurements remain in earlier commits of this file and the linked per-subsystem notes. This checkpoint is for restart, not a replacement for exact history.
