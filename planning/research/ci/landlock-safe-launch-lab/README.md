# Safe-Rust filesystem launch fixture

This is separate from the Ravel workspace and is not shipped as an
execution provider. It uses the pinned Landlock crate in strict mode.
Before launching a fixed copy of its own static fixture, the supervisor
requires full enforcement and no-new-privileges. The launched process
has its environment cleared, reads and writes an admitted owned subtree,
and receives permission errors for reading and writing a second owned
subtree. The outer process independently checks the file receipts.

This is a Linux x86-64 filesystem-only experiment. It does not establish
network, syscall, broad runtime toolchain, or descriptor isolation.
On the development runner it compiled but refused to launch the child
because the requested filesystem policy was unsupported. No weaker
execution path is used. The separate hosted lane exercises the same
proof on a kernel that exposed the requested rights.

Reproduce from this directory with:
```sh
RUSTFLAGS='-C target-feature=+crt-static' \
  cargo +1.85.1 build --locked --release --target x86_64-unknown-linux-gnu
target/x86_64-unknown-linux-gnu/release/ravel-landlock-safe-launch-lab
```

[Landlock strict compatibility and status](https://docs.rs/landlock/latest/landlock/#test-strategy)
