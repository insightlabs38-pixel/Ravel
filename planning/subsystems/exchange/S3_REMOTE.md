# Optional S3 repository remotes

Build with `cargo build --locked --features s3`. Default standalone builds do not compile the optional provider. Set `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` for the intended endpoint, optionally `AWS_SESSION_TOKEN`. The transport uses the established Rust `object_store` S3 client and path-style access. It accepts only HTTPS except for explicit loopback fixtures. Credentials are not copied into repository config, bundles or error output.

```sh
ravel remote s3 --endpoint https://s3.example.com --bucket repos --prefix example init
ravel remote s3 --endpoint https://s3.example.com --bucket repos --prefix example push
ravel remote s3 --endpoint https://s3.example.com --bucket repos --prefix example push --expect EXACT_OLD_HEAD
ravel remote s3 --endpoint https://s3.example.com --bucket repos --prefix example clone --into fresh
```

The repository profile also supports `list`, `fetch --into TRACKING [--base EXACT_OLD_HEAD]`, and Unix `pull`. Fetch moves only a new inactive ref; pull uses the same guarded native worktree transition as local transfer. Source Blob and metadata IDs are native, not S3 ETags. Remote objects are verified before ref publication, and remote ref writes use the observed ETag plus an explicit fast-forward expectation. The adapter proves both conditional operations on a fresh disposable probe key before ref writes. A non-qualifying endpoint is refused rather than receiving an unconditional ref overwrite. Use a dedicated prefix and endpoint, and do not mutate Ravel objects outside the protocol. The adapter needs read, list, and write permissions there; it attempts to delete its own probe key but does not delete repository objects. On ambiguous network failures, inspect the ref before retrying.

The repository profile is limited to 64 MiB per object and bounded transfer/graph sizes. Already confirmed objects are not uploaded again. Neither profile implements multipart publication or remote garbage collection. Run `bash scripts/qualify-s3.sh` on Linux amd64 to launch a verified RustFS 1.1.0 loopback fixture and test real requests. The default test suite uses no server or credentials.

## Project Snapshot refs

Use `project-push --from SNAPSHOT --branch NAME [--expect OLD_SNAPSHOT]` in a Project. The remote keeps Project refs in a separate namespace keyed by exact Project UUID. Publication reuses deterministic verified Project archives and accepts only preservation/forward movement of selected Snapshot ancestry. Use `project-clone --project PROJECT_UUID --branch NAME --into NEW_DIRECTORY [--reference NAME]` to restore; the remote Project and Snapshot IDs must match the archive before any destination becomes ready.

The Project profile publishes complete portable Snapshot bundles of at most 64 MiB, not partial per-component transfers or worktree updates. Old bundles are retained. No Project signature key or runtime state goes into the remote.

### Bounded parallel immutable confirmation

Repository push confirms up to eight objects concurrently with at most 16 MiB of local payload in a regular batch. Larger objects use a singleton batch and retain the earlier individual transfer bound. Each object is still checked byte-for-byte; missing objects are written with conditional create and independently read back. A failed batch may leave only immutable staging objects. The conditional ref update runs only after every batch verifies. Existing objects are never weakened to an existence or ETag-only check. Project archive transfer is unchanged.

`RAVEL_S3_MEASURE=1 bash scripts/qualify-s3.sh` adds an interleaved scalar-vs-eight measurement to the real RustFS fixture. In three debug-build Linux x86_64 loopback pairs, 192 independent 4 KiB objects took 699–1,325 ms for scalar create/confirm and 252–269 ms for eight-wide (2.6–4.9× by pairs). Warm exact verification took 140–151 ms scalar and 72–97 ms eight-wide. This is a confirmation-only receipt, not a full push or WAN SLA; raw timings are in S3_CONFIRMATION_RESULTS.csv. Real transport tests also cover a 51-object initial push, a zero-upload same-head reconciliation, and a 27-record incremental push whose clone verifies every file.

Fetch and clone also open up to eight independent pending object requests concurrently. The response headers determine body grouping before allocation; they do not require separate HEAD requests. Bodies share a 16 MiB window or run alone when oversized for that group. An independently verified local base closure is still excluded from fetch. All bytes pass native identity and full exact closure checks before any inactive ref is published. In three rotated RustFS loopback pairs for 192 independent 64 KiB objects, download plus exact identity verification took 158–210 ms at width one versus 85–105 ms at width eight. The benchmark excludes SQLite ref handling and local durable object installation; raw rows in S3_FETCH_RESULTS.csv.
