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

## Independent fresh rebuild

The stronger replay control used Ravel revision
`0bb36c87e12d72172ff437cd5ff4b7a1fb9d675a6875903d6c68fdf31c09daac`.
Two fresh native Runs compiled independently from distinct checked-out
directories, with no action-cache reuse in the second fresh Run.
Both produced artifact
`1032445c5f14b9f86400ef5bfad2011447249f50468a5bea5d1f22499567e1b4`,
a 44,363,344-byte executable. The companion-only cached control still
reused the engine and freshly verified it. Each fresh build cleaned
the Ravel crate outputs, preserving only locked dependency cache;
a compiler wrapper normalized source, target and registry paths.
[Independent rebuild receipts](SELF_HOST_REPRODUCTION.jsonl).

A follow-up at `a2d6e99` changed the companion through a managed native
Change Set, without moving the companion's own branch. The reused build
artifact traced back to the exact published selection. Two independent
fresh builds again produced the same output, and the source archive
restored offline. [Managed Change receipts](SELF_HOST_MANAGED_CHANGE.jsonl).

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
