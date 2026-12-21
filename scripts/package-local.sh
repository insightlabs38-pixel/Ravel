#!/usr/bin/env bash
# Produce and verify a local build candidate. Does not tag, upload, or publish.
set -euo pipefail
export LC_ALL=C TZ=UTC
if [[ "$(uname -s)" != Linux ]]; then
    printf '%s\n' 'This package driver requires Linux and GNU tar/coreutils.' >&2
    exit 2
fi
if [[ $# -lt 2 || $# -gt 4 || ( $# -eq 4 && "${4:-}" != --static-musl ) ]]; then
    printf '%s\n' 'Usage: bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz [core|full] [--static-musl]' >&2
    exit 2
fi
profile="${3:-core}"
static_musl=0
if [[ "${4:-}" == --static-musl ]]; then static_musl=1; fi
cargo_features=()
case "$profile" in
    core) features='';;
    full) cargo_features+=(--all-features); features='backend,s3,signing';;
    *) printf 'Unsupported package profile: %s\n' "$profile" >&2; exit 2 ;;
esac
root="$(git -C "$(dirname -- "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)"
rev="$(git -C "$root" rev-parse --verify --end-of-options "$1^{commit}")"
epoch="$(git -C "$root" show --no-patch --format=%ct "$rev")"
case "$2" in
    *.tar.gz) ;;
    *) printf '%s\n' 'Destination must end in .tar.gz' >&2; exit 2 ;;
esac
outdir="$(cd -- "$(dirname -- "$2")" && pwd -P)"
out="$outdir/$(basename -- "$2")"
if [[ -e "$out" || -L "$out" ]]; then
    printf 'Destination already exists: %s\n' "$out" >&2
    exit 2
fi
if [[ -n "${CARGO_BUILD_TARGET:-}" ]]; then
    printf '%s\n' 'Packaging runs a native binary; unset CARGO_BUILD_TARGET.' >&2
    exit 2
fi
d="$(mktemp -d "$outdir/.ravel-package.XXXXXX")"
trap 'rm -rf -- "$d"' EXIT
mkdir "$d/source" "$d/content" "$d/proof"
git -C "$root" archive "$rev" | tar -xf - -C "$d/source"
host="$(rustc -vV | awk '/^host: /{print $2}')"
target="$host"
cargo_target=()
cache_profile="$profile"
if (( static_musl )); then
    if [[ "$host" != x86_64-unknown-linux-gnu && "$host" != x86_64-unknown-linux-musl ]]; then
        printf '%s\n' 'The static package is supported on a native Linux x86-64 build host.' >&2
        exit 2
    fi
    target=x86_64-unknown-linux-musl
    cargo_target=(--target "$target")
    cache_profile="$profile-$target"
    if ! compiler="$(command -v "${RAVEL_MUSL_CC:-musl-gcc}")" || ! command -v readelf >/dev/null; then
        printf '%s\n' 'Static packaging requires musl-gcc (or RAVEL_MUSL_CC) and readelf.' >&2
        exit 2
    fi
    compiler="$(realpath -- "$compiler")"
    export CC_x86_64_unknown_linux_musl="$compiler"
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="$compiler"
fi
if [[ "$profile" == full && "$target" == x86_64-unknown-linux-* ]] &&
    grep -Eq '^linux-static-policy[[:space:]]*=' "$d/source/Cargo.toml"; then
    features+=',linux-static-policy'
fi
export SOURCE_DATE_EPOCH="$epoch" RAVEL_PACKAGE_REVISION="$rev"
supplied_cache="${CARGO_TARGET_DIR:-}"
cache="$(python3 -c 'import pathlib,sys;print(pathlib.Path(sys.argv[1]).resolve())' "${supplied_cache:-$d/target}")"
reuse_dependency_cache=0
if [[ -n "$supplied_cache" && "${RAVEL_PACKAGE_REUSE_DEPENDENCIES:-0}" == 1 ]] && command -v flock >/dev/null; then
    key="$(rustc -vV | sha256sum | awk '{print $1}')"
    cache_domain="$cache/ravel-package-dependencies-v2/$cache_profile/$key"
    mkdir -p "$cache_domain"
    if [[ -L "$cache_domain/package.lock" ]]; then
        printf '%s\n' 'The package cache lock must not be a symbolic link.' >&2
        exit 1
    fi
    exec {package_lease}>>"$cache_domain/package.lock"
    flock -x -w 600 "$package_lease" || {
        printf '%s\n' 'Another package writer still holds this dependency cache.' >&2
        exit 1
    }
    export CARGO_TARGET_DIR="$cache_domain/target"
    # Build dependency bytes with one clock across exact source revisions.
    # Tar timestamps still use the selected commit time below.
    export SOURCE_DATE_EPOCH=0
    reuse_dependency_cache=1
else
    # A caller cache may have newer clocks from another extracted revision.
    # The fallback isolates all package artifacts by exact revision.
    export CARGO_TARGET_DIR="$cache/ravel-package-path-map-v1/$rev"
    if (( static_musl )); then CARGO_TARGET_DIR="$CARGO_TARGET_DIR/$target"; fi
fi
export RAVEL_PACKAGE_SOURCE_ROOT="$d/source"
export RAVEL_PACKAGE_TARGET_ROOT="$CARGO_TARGET_DIR"
export RAVEL_PACKAGE_REGISTRY_ROOT="$(python3 -c 'import pathlib,sys;print(pathlib.Path(sys.argv[1]).resolve())' "${CARGO_HOME:-$HOME/.cargo}/registry")"
cat > "$d/rustc-wrapper" <<'WRAPPER'
#!/usr/bin/env bash
set -euo pipefail
compiler=$1
shift
for arg; do
    if [[ "$arg" == --crate-name ]]; then
        mapped=(
            "--remap-path-prefix=$RAVEL_PACKAGE_SOURCE_ROOT=/ravel/build/source"
            "--remap-path-prefix=$RAVEL_PACKAGE_TARGET_ROOT=/ravel/build/target"
            "--remap-path-prefix=$RAVEL_PACKAGE_REGISTRY_ROOT=/ravel/build/registry"
        )
        exec "$compiler" "$@" "${mapped[@]}"
    fi
done
exec "$compiler" "$@"
WRAPPER
chmod 0755 "$d/rustc-wrapper"
export RUSTC_WRAPPER="$d/rustc-wrapper" RUSTC_WORKSPACE_WRAPPER=
if [[ "$reuse_dependency_cache" == 1 ]]; then
    # A clean project crate guarantees that older archive mtimes cannot
    # silently reuse a newer revision. Third-party fingerprints stay warm.
    (cd "$d/source"; cargo clean --release -p ravel "${cargo_target[@]}")
fi
mkdir "$d/content/ravel"
if ! (
    cd "$d/source"
    cargo build --release --locked --bin ravel "${cargo_target[@]}" "${cargo_features[@]}" --message-format=json
) >"$d/build-output.json"; then
    python3 - "$d/build-output.json" <<'PYTHON'
import json, sys
with open(sys.argv[1], encoding="utf-8") as rows:
    for line in rows:
        row = json.loads(line)
        if row.get("reason") == "compiler-message" and row.get("message", {}).get("rendered"):
            print(row["message"]["rendered"], end="", file=sys.stderr)
PYTHON
    exit 1
fi
asset_args=()
if (( static_musl )); then asset_args+=(--static-musl); fi
assets="$(
    python3 "$d/source/scripts/package_assets.py" "$d/source" "$d/content/ravel" \
        --target "$target" --profile "$profile" --build-log "$d/build-output.json" "${asset_args[@]}"
)"
binary="$(python3 -c 'import json,sys; print(json.load(sys.stdin)["binary"])' <<<"$assets")"
version="$(python3 -c 'import json,sys; print(json.load(sys.stdin)["version"])' <<<"$assets")"
verify_build_info() {
    local executable=$1
    local info
    info="$("$executable" --json build-info)"
    python3 - "$rev" "$features" "$version" "$info" "$("$executable" --version)" <<'PYTHON'
import json, sys
revision, features, version, raw, printed = sys.argv[1:]
info = json.loads(raw)
if info.get("version") != version or printed != "ravel " + version:
    raise SystemExit("Compiled --version or build-info does not match the package version")
if info.get("schema") != 1 or info.get("revision") != revision:
    raise SystemExit("Compiled binary does not identify the requested package revision")
if info.get("features") != (features.split(",") if features else []):
    raise SystemExit("Compiled binary does not have the requested package features")
PYTHON
}
verify_static_linkage() {
    local binary=$1 headers dynamic
    if (( ! static_musl )); then return; fi
    headers="$(readelf -l "$binary")"
    dynamic="$(readelf -d "$binary")"
    if grep -Eq '^[[:space:]]*INTERP([[:space:]]|$)' <<<"$headers" || grep -q '(NEEDED)' <<<"$dynamic"; then
        printf '%s\n' 'The requested static package unexpectedly needs a dynamic loader or library.' >&2
        exit 1
    fi
}
verify_build_info "$binary"
verify_static_linkage "$binary"
cp -- "$binary" "$d/content/ravel/ravel"
chmod 0755 "$d/content/ravel/ravel"
cp "$d/source/packaging/PACKAGE_QUICKSTART.md" "$d/content/ravel/QUICKSTART.md"
if [[ "$profile" == full ]]; then
    printf '\nThis full build enables backend, remote S3, and signing commands. Runtime providers are separate.\n' >> "$d/content/ravel/QUICKSTART.md"
else
    printf '\nThis core build does not enable the optional backend, remote S3, or signing features.\n' >> "$d/content/ravel/QUICKSTART.md"
fi
if [[ ",$features," == *",linux-static-policy,"* ]]; then
    printf '\nThe explicit Linux restricted static profile requires host kernel support. It is not a general sandbox.\n' >> "$d/content/ravel/QUICKSTART.md"
fi
if (( static_musl )); then
    printf '\nThis executable is statically linked with musl and does not require glibc. Tools used by individual workflows remain separate.\n' >> "$d/content/ravel/QUICKSTART.md"
fi
rustc --version > "$d/compiler"
verify_build_info "$d/content/ravel/ravel"
"$d/content/ravel/ravel" --json build-info >"$d/content/ravel/build-info.json"
python3 - "$d/content/ravel" "$rev" "$target" "$d/compiler" "$profile" "$features" "$static_musl" "$version" <<'PY'
import hashlib, json, pathlib, sys
root, rev, target, compiler, profile, features, static_musl, version = sys.argv[1:]
directory = pathlib.Path(root)
files = {}
for path in sorted(directory.iterdir()):
    with path.open("rb") as handle:
        digest = hashlib.file_digest(handle, "sha256").hexdigest()
    files[path.name] = {"bytes": path.stat().st_size, "sha256": digest}
manifest = {"schema": 2, "revision": rev, "version": version, "cli_version": "ravel " + version, "target": target, "compiler": pathlib.Path(compiler).read_text().strip(),
            "profile": "release-" + profile, "features": features.split(",") if features else [],
            "build_path_policy": "stable-linux-paths-v1", "files": files}
if static_musl == "1":
    manifest["linkage"] = "static-musl"
(directory / "manifest.json").write_text(json.dumps(manifest, sort_keys=True, indent=2) + "\n")
PY
tar --sort=name --mtime="@$epoch" --owner=0 --group=0 --numeric-owner --format=gnu -cf - -C "$d/content" ravel | gzip -n > "$d/candidate.tar.gz"
tar -xzf "$d/candidate.tar.gz" -C "$d/proof"
python3 - "$d/proof/ravel" "$rev" "$profile" "$features" "$target" "$static_musl" "$version" <<'PY'
import hashlib, json, pathlib, sys
root = pathlib.Path(sys.argv[1])
manifest = json.loads((root / "manifest.json").read_text())
assert manifest["schema"] == 2 and manifest["version"] == sys.argv[7]
assert {path.name for path in root.iterdir()} == set(manifest["files"]) | {"manifest.json"}
assert {"LICENSE", "THIRD_PARTY_NOTICES.txt", "portable_demo.py", "QUICKSTART.md", "build-info.json", "ravel"} <= set(manifest["files"])
assert manifest["revision"] == sys.argv[2]
assert manifest["profile"] == "release-" + sys.argv[3]
assert manifest["build_path_policy"] == "stable-linux-paths-v1"
assert manifest["features"] == (sys.argv[4].split(",") if sys.argv[4] else [])
assert manifest["target"] == sys.argv[5]
assert manifest.get("linkage") == ("static-musl" if sys.argv[6] == "1" else None)

for name, expected in manifest["files"].items():
    data = (root / name).read_bytes()
    assert len(data) == expected["bytes"] and hashlib.sha256(data).hexdigest() == expected["sha256"], name
PY
verify_build_info "$d/proof/ravel/ravel"
"$d/proof/ravel/ravel" --json build-info | cmp - "$d/proof/ravel/build-info.json"
verify_static_linkage "$d/proof/ravel/ravel"
"$d/proof/ravel/ravel" --version
if [[ "$profile" == full ]]; then
    "$d/proof/ravel/ravel" backend --help >/dev/null
    "$d/proof/ravel/ravel" remote s3 --help >/dev/null
    "$d/proof/ravel/ravel" signature --help >/dev/null
fi
python3 "$d/proof/ravel/portable_demo.py" "$d/proof/ravel/ravel" --json
bash "$d/source/scripts/dogfood.sh" "$d/proof/ravel/ravel"
ln -T -- "$d/candidate.tar.gz" "$out"
sha256sum -- "$out"
