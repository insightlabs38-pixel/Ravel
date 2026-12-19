# Integrated local dogfood

Build the ordinary native binary and run:

```sh
cargo build --locked
bash scripts/dogfood.sh target/debug/ravel
```

The script creates two independent repositories in one local pool, queries a committed history, publishes a two-component Project Snapshot, builds its pinned source despite a dirty working tree, serves an exact artifact through the standalone static lane, and checks two service routes through one coherent Project generation. It then moves the original repositories away, restores the portable Project bundle, runs deep Project doctor, and verifies the same source bytes in a new composed workspace. All writes and the temporary listener belong to the disposable fixture. The script requires Unix, Bash, Python 3 and curl; it requires no Docker, S3, or production credentials.
