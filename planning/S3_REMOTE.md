# Optional S3 repository remotes

Build with `cargo build --locked --features s3`. Default standalone builds do not compile the optional provider. Set `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` for the intended endpoint, optionally `AWS_SESSION_TOKEN`. The transport uses the established Rust `object_store` S3 client and path-style access. It accepts only HTTPS except for explicit loopback fixtures. Credentials are not copied into repository config, bundles or error output.

```sh
ravel remote s3 --endpoint https://s3.example.com --bucket repos --prefix example init
ravel remote s3 --endpoint https://s3.example.com --bucket repos --prefix example push
ravel remote s3 --endpoint https://s3.example.com --bucket repos --prefix example push --expect EXACT_OLD_HEAD
ravel remote s3 --endpoint https://s3.example.com --bucket repos --prefix example clone --into fresh
```

The repository profile also supports `list`, `fetch --into TRACKING [--base EXACT_OLD_HEAD]`, and Unix `pull`. Fetch moves only a new inactive ref; pull uses the same guarded native worktree transition as local transfer. Source Blob and metadata IDs are native, not S3 ETags. Remote objects are verified before ref publication, and remote ref writes use the observed ETag plus an explicit fast-forward expectation. The adapter proves both conditional operations on a fresh disposable probe key before ref writes. A non-qualifying endpoint is refused rather than receiving an unconditional ref overwrite. Use a dedicated prefix and endpoint, and do not mutate Ravel objects outside the protocol. The adapter needs read, list, and write permissions there; it attempts to delete its own probe key but does not delete repository objects. On ambiguous network failures, inspect the ref before retrying.

The first profile is repository-only, limited to 64 MiB per object and bounded transfer/graph sizes. Already confirmed objects are not uploaded again. It does not implement multipart object publication, mirrored Project refs or remote garbage collection. Run `bash scripts/qualify-s3.sh` on Linux amd64 to launch a verified RustFS 1.1.0 loopback fixture and test real requests. The default test suite uses no server or credentials.
