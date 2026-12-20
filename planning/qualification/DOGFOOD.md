# Integrated local dogfood

Run the locked native test suite and integrated demo with one command:

```sh
bash scripts/qualify-local.sh
```

An external Cargo target directory is scoped to the canonical checkout
path. Different immutable source extractions therefore cannot pick up
each other's local Ravel crate artifacts. The normal checkout-local
target and repeat runs in the same checkout keep their build cache.

For only the integrated workflow, pass a built binary to `bash scripts/dogfood.sh PATH_TO_RAVEL`. The demo creates two independent repositories in one local pool, queries a committed history, publishes a two-component Project Snapshot, builds its pinned source despite a dirty working tree, serves an exact artifact through the standalone static lane, and checks two service routes through one coherent Project generation. It then moves the original repositories away, restores the portable Project bundle, runs deep Project doctor, and verifies the same source bytes in a new composed workspace. All writes and the temporary listener belong to the disposable fixture. The script requires Unix, Bash, Python 3 and curl; it requires no Docker, S3, or production credentials.

The integrated fixture now checks an exact Git handoff in disposable scratch, inspects frozen cross-repository paths before preparation, and runs the published ref through a pinned foreground watch twice to verify its durable deduplication. After serving both verified routes it reconstructs a named-ref Project archive from a base and thin increment with the source repositories and full target moved away, compares the exact archive bytes, then deeply checks both restored ref tips. There is still no Docker, S3, live public site or account prerequisite for this path.
