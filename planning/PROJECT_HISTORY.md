# Typed Project Snapshot history

`ravel project snapshot history [TARGET] [--since ANCESTOR] [--limit N]` walks one published Snapshot ancestry, newest first. The ancestor boundary is exclusive; an unrelated boundary is refused. JSON includes total matching rows before display limits.

- `--content` reports changes to effective Project content rather than every new history identity.
- `--component NAME_OR_UUID` reports changes to that component's mount or exact pinned commit. Add `--content` to compare mount and tree rather than commit history.
- `--path COMPOSED/PATH` compares immutable types and object identities in each historical Project composition, including a component mounted at that path or descendant mounts inside the requested directory. Missing historical source needed to resolve a leaf is an error, not an assumed deletion. This does not read dirty working files.

This is typed Project Snapshot history, separate from the repository commit-set language and the logical Change DAG.
