# Ravel execution state

## Checkpoint: 19 December 2026, 12:22 UTC

- Code Olympics Endurance, after kickoff. Judged work ends **21 December 18:00 UTC**. Work on `develop` only, one sequential source writer. Leave prior CI runs and `main` alone. Public release, tags and submission remain owner-controlled. ZeroS3 stays paused.
- The approved H12 directive supplements v2.2. Keep original implementation, research and qualification ahead of X1–X6. Operational help and internal proof stay current; public README/docs belong to the release phase.
- Resume from actual remote HEAD and exact receipts, not from this file's timestamps. Latest integrated tested source is `8025f43`; later work is not covered by that result.

## Proven product path

1. Standalone native VCS: stage, commit, scoped status, switch, merge/replay and reversal, branch/tag, query and line provenance. Windows regular-file switch, merge, replay/reversal and removal have process-cut tests; unsupported worktree modes are not silently applied.
2. Model C: independent repositories, stable Changes, exact Snapshots, cross-component Change Sets including restack, protected publication and isolated writable workspaces with relocation/recovery. Owner refs remain independent.
3. Exact Snapshot → protected CI/watch → immutable artifacts → local deployment. Trusted-host and digest-pinned OCI are distinct. Verified dependency observations and reusable artifacts can accelerate non-authoritative runs; static hosting needs no Docker. Retained healthy generations survive a failed local rollout.
4. Local Git SHA-1/SHA-256 exchange, exact native named-ref, compact/thin Project archives and private whole-destination restore. Filesystem/S3 banks retain immutable objects and use conditional refs; selected export need not read sibling payloads. Sparse export is not a lazy checkout.
5. Advisory whole-Project/pool/runtime diagnosis, scoped portable signatures, bounded historical probes, and stable build identity. Live Blob packing is additive and verified. Loose retirement, globally frozen retention, production packed-only refs and reclamation are not qualified.

## Exact evidence

- `8025f43`: clean archive full Linux gate **382 passed, 0 failed, 52 independent ignores**, 1 MiB stack and the protected workflow through thin restore. Hosted default CI and all four native platforms passed, including Windows refusal of unsupported probe execution. Hosted OCI **12 + 2 + 2** passed, including real Docker exact Project regression probes and reserved-status handling (50486323828).
- `6cdde17`: wide private Project population restore 7.24→4.14 s raw, 7.56→3.43 s compact, 7.99→3.86 s local bank on ext4; 17/18 pairs faster, matching independent deep receipts. Four-platform portability, CI, signing and RustFS passed. [Evidence](research/exchange/PROJECT_PRIVATE_POPULATION.md).
- `6691c17`: one fewer decode/open per distinct Project Commit pin, exact verification receipts and dense paired tests. `ce1f12d`: static schema-generated completions tested in core/full, real Bash, Zsh syntax and 1 MiB stack.
- `4720671`: warm packed locators no longer wait on unrelated cold opens; controlled mixed ext4 p99.9 457→55 µs (same-binary boundary model, 8/8), without changing retention. `0986b93` and `897e2dd`: exact selected Project paths over real RustFS and filesystem banks, with omitted data left unread.
- Exact `8025f43` is the latest privately delivered Linux x86-64 full package, with extracted workflow and manifest checks passed. The path-normalized recipe was separately shown to produce byte-identical archives of `f287a48` in two clean roots on the same host and toolchain. [Build proof](qualification/LOCAL_PACKAGE.md).
- [Qualification map](qualification/QUALIFICATION_MAP.md) records platform/provider boundaries and earlier exact milestones.

## Next

- Finish the native ZIP candidate on Windows and macOS and keep the tested Linux recipe. Don’t mistake an additive packed-read improvement or an advisory census for safe retirement.
- Keep storage frontier, portability, and backup qualification ahead of X1–X6. Unproven and tradeoff-driven designs belong in [IDEAS](backlog/IDEAS.md).
- Pin a fresh full release candidate as significant integrated changes land. Use `bash scripts/qualify-local.sh --full` and `bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz full`. Report exact independent provider, platform and build evidence.
