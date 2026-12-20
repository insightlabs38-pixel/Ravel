# Ravel building Ravel

On Linux/x86-64, Ravel's native Project CI built the actual Ravel code at
`120223e4d2dac877d0fad45ee9a6526c01c74ec4d590e173a563d59ce829766f`. The native
engine and independently versioned verification companion shared one
Project Snapshot. The fresh build ran Ravel's own `build_info` and `change`
test targets under the pinned Rust 1.85.1 toolchain. Git provided an
immutable source export; it was not an alternative Project writer.

After a companion-only edit, Ravel reused the recorded engine output and
reran verification in a private checkout. The output kept the same exact
artifact ID (43,974,504 bytes). The incremental Run did **not** count as full
validation. After moving the original native repositories and runtime away,
Ravel restored and deeply verified the compact Project source archive, and
the independently exported binary still reported the original Git revision.
See [the exact receipt](SELF_HOSTING_RECEIPT.json).

Reproduce on Linux with a built Ravel driver, the immutable Git input, a
local Rust toolchain and its already populated offline Cargo cache:

```sh
bash scripts/ravel-self-host-roundtrip.sh RAVEL GIT_CHECKOUT REVISION \
  RUST_TOOLCHAIN_DIR CARGO_HOME DISPOSABLE_TARGET_CACHE SCRATCH
```

This is a trusted-host workflow, not a sandbox or an unqualified claim of
reproducible builds across machines. It uses an explicit local compiler
scope and keeps the native fixture, GitHub source, and authoritative CI
separate. The target cache is written by Cargo; it must be disposable.
