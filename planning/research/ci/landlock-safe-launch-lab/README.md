# Safe-Rust filesystem launch fixture

This is separate from the Ravel workspace and is not shipped as an
execution provider. It uses the pinned Landlock crate in strict mode.
Before launching a fixed copy of its own static fixture, the supervisor
requires full enforcement and no-new-privileges. The launched process
has its environment cleared, reads and writes an admitted owned subtree,
and receives permission errors for reading and writing a second owned
subtree. The outer process independently checks the file receipts.

The default case is Linux x86-64 filesystem-only. An explicit TCP case
also requires the OS bind/connect rights and tests refusal to bind on
loopback or connect to an owned live listener. The parent's positive
control proves the listener works before the stricter child starts.
Neither test establishes UDP, general networking, syscall, broad
toolchain, or descriptor isolation.
On the development runner it compiled but refused to launch the child
because the requested filesystem policy was unsupported. No weaker
execution path is used. The separate hosted lane exercises the same
proof on a kernel that exposed the requested rights.

Reproduce from this directory with:
```sh
RUSTFLAGS='-C target-feature=+crt-static' \
  cargo +1.85.1 build --locked --release --target x86_64-unknown-linux-gnu
target/x86_64-unknown-linux-gnu/release/ravel-landlock-safe-launch-lab
target/x86_64-unknown-linux-gnu/release/ravel-landlock-safe-launch-lab --tcp-fixture
```

[Landlock strict compatibility and status](https://docs.rs/landlock/latest/landlock/#test-strategy)

The [first native safe-Rust run](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50526849396/job/155904335279)
verified filesystem enforcement across the static child launch. It
predates the optional TCP case. On the development runner both roles
refused before launching an exercise child; the selected filesystem
rights remain unavailable there.

The [native two-policy run](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50527151101/job/155905239145)
passed both safe static launches on ABI 8. The second run confirmed the
TCP bind and connect denials with the parent's known working listener.
That result does not imply isolation for any protocol not tested here,
does not install a runtime provider and does not replace the qualified
OCI path.
