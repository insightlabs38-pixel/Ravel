# Run a native pipeline with explicitly pinned Gitlink inputs

On Linux and macOS, or native Windows with the `windows-host` profile,
run trusted local tasks from an exact native Commit:

```sh
ravel pipeline run-gitlinks pipeline.toml --from NATIVE_COMMIT \
  --bind deps/library=/local/library.git --trusted-host
```

Repeat `--bind` for every Gitlink, including nested links. The receiver
verifies the pinned Git objects and complete native file projection before
starting a Run. It never reads donor worktree bytes, resolves a URL from
`.gitmodules`, fetches a remote, or follows a symbolic link. The ordinary
pipeline run path is unchanged. A trusted task can still use its host
permissions; this is not a sandbox.

By default the private input snapshot is prepared beside the native
repository. Set `--scratch PARENT` for a writable independent directory
on the same filesystem as the Runtime. Only the fresh exact capture is
moved into the Runtime's unique Run directory.
An interrupted process can leave a private `ravel-gitlink-capture-*`
directory in the selected scratch parent. It is not a Run or a reusable
cache; remove it only after confirming its capture process is gone. Use
`--donor-byte-budget`, `--large-blob-budget` and
`--output-byte-budget` to admit distinct input and artifact work.

The stored receipt binds the native Commit and each exact donor pin and
translated Tree. It contains no donor filesystem path. It is a
**development-only** Run, never full pipeline evidence for deploy,
protected promotion or cached retries. Its successful outputs remain
ordinary verified artifacts and can be inspected or exported locally.

The [real QOI holdout](../../research/ci/GITLINK_DEVELOPMENT_QOI.json)
compiled against one exact public QOI revision despite dirty donor files.
Two clean Runs produced the same verified 30-byte artifact as an
independent compile. Removing the donor refused before execution, and an
older installed Ravel binary also refused deployment from the new scoped
receipt. Reproduce with `scripts/gitlink-development-run-holdout.py`.
