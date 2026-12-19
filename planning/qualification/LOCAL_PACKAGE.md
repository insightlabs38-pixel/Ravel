# Local Linux build candidate

`bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz [core|full]` builds the selected profile from the exact committed source, never from dirty checkout bytes. It records source revision, host target, compiler and per-file checksums, normalizes archive metadata, extracts the archive into scratch, rechecks those bytes and runs the protected two-repository Change Set, static rollout and restore dogfood using the extracted binary. Only after those checks does it publish the new local file without overwriting any destination.

The default `core` profile does not enable optional features. `full` includes backend, S3, and signing; the extracted executable must expose all three command families as well as passing the core dogfood. Installed providers, credentials, and trust inputs still belong to their individual workflows.

The driver uses Linux, Rust/Cargo, Bash, Python 3, curl, and GNU tar/coreutils. It builds the native host target, not a cross target. This makes a local candidate only. It does not tag, upload, open a release, or submit anything.


The package script now requires the executable itself to report the selected
source revision and compiled feature list, both before sealing and after
unpacking. This catches a stale binary even when two source checkouts reuse
the same Cargo output directory. `ravel --json build-info` reports these
compile-time properties without looking for a repository; an ordinary
unstamped build reports no package revision. The embedded revision is not a
signature. For a historical revision that predates this check, use the package
script from that revision rather than expect an unstamped binary to qualify.

## Independent build roots

The `stable-linux-paths-v1` recipe remaps Rust source, registry and generated
target paths before compiling. Its package cache is namespaced by recipe and
revision, not shared with ordinary developer builds. This addresses a real
test failure: the previous warm and independently clean packages passed the
same workflow, but diagnostics embedded distinct extraction directories.

At exact source `f287a487b8c3e3b481c4b106de21ed4b8e3f31b827a56e1030df9e0c1763432b`,
two clean `full` builds on Linux x86-64, Rust 1.85.1, with different source
and target roots both passed the extracted-binary dogfood and produced 9,397,213
identical bytes. Archive SHA-256:
`db26e449e6e1c666c64cf4a8022da7ee40c30a86cc6ff7bbd1810b75ab953f99`.
This is a same-host/toolchain result, not a claim across linkers, compilers,
dependency configurations, or other platforms.

```sh
scratch="$(mktemp -d)"
mkdir "$scratch/short" "$scratch/independent-longer-root"
CARGO_TARGET_DIR="$scratch/short/target" bash scripts/package-local.sh REV "$scratch/short/ravel.tar.gz" full
CARGO_TARGET_DIR="$scratch/independent-longer-root/target" bash scripts/package-local.sh REV "$scratch/independent-longer-root/ravel.tar.gz" full
cmp "$scratch/short/ravel.tar.gz" "$scratch/independent-longer-root/ravel.tar.gz"
```
