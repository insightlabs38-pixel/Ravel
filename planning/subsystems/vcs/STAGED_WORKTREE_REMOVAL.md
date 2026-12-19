# Ordinary tracked-file removal

```sh
ravel rm path/to/clean-file
ravel rm --cached path/to/file-to-keep-on-disk
```

Plain removal accepts explicit clean tracked regular files only, and
refuses a mixed batch before touching files if a target is dirty, untracked,
already staged, absent or unsupported. It never moves the branch. Linux,
macOS and Windows use the existing native file journal and exact private
backups. Windows has the ordinary non-executable regular-file scope of the
writable checkout executor. The cached variant is unchanged.

A process interruption can leave a typed staged-worktree-removal intent.
Use `ravel switch --pending` to inspect it and `ravel switch --resume`
to finish. Already modified or newly created foreign bytes cause recovery
to refuse rather than overwriting them. A prepared operation may be
cancelled before it applies. The staged index moves once, after checked
working files move to private backup. The executor retains exact backup
receipts until cleanup (retry with `ravel switch --cleanup ID`) and checks that original immutable Blob bytes remain
available before discarding them. It does not create a synthetic Commit or
claim power-loss guarantees. Use ordinary restore plus unstage to recover
clean content while the original Commit is still retained.

The focused Linux fixtures stop a real child after its first private backup
and again after staging commits but before cleanup. They preserve an
unexpected replacement, keep the branch tip exact, and refuse cleanup when
a required native Blob is unavailable. The previous qualified `b2e5797`
executable also refused to resume the new typed operation at its immutable
plan check, without touching either working file. Ordinary checkout, merge,
operation history, staged index and verification controls passed.
