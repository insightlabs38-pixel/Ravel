#!/usr/bin/env bash
# One-command, unprivileged core qualification on Unix. No real repositories are touched.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
features=()
case "$#:${1:-}" in
    0:) ;;
    1:--full) features+=(--all-features) ;;
    *) printf '%s\n' 'Usage: bash scripts/qualify-local.sh [--full]' >&2; exit 2 ;;
esac
if [[ -n "${CARGO_BUILD_TARGET:-}" ]]; then
    printf '%s\n' 'Local qualification executes a native binary; unset CARGO_BUILD_TARGET.' >&2
    exit 2
fi
for required in cargo python3 curl git; do
    if ! command -v "$required" >/dev/null; then
        printf 'Missing prerequisite: %s\n' "$required" >&2
        exit 2
    fi
done
# A caller-supplied shared Cargo directory can reuse a same-named local
# crate's prior output across two extracted immutable source revisions.
# Keep ordinary per-checkout targets and give shared overrides a namespace.
target="$(cargo metadata --locked --no-deps --format-version 1 | python3 scripts/qualify-target-dir.py)"
export CARGO_TARGET_DIR="$target"
cargo test --locked --workspace "${features[@]}"
binary="$(
    cargo build --locked --bin ravel "${features[@]}" --message-format=json |
        python3 -c 'import json,sys
paths = []
for line in sys.stdin:
    row = json.loads(line)
    if row.get("reason") == "compiler-message" and row.get("message", {}).get("rendered"):
        print(row["message"]["rendered"], end="", file=sys.stderr)
    if row.get("reason") == "compiler-artifact" and row.get("executable"):
        paths.append(row["executable"])
if len(paths) != 1: sys.exit("Expected one native Ravel executable")
print(paths[0])'
)"
# Print the original gate location in the log without assuming every host uses ./target.
printf 'Core test target: %s\n' "$target"
bash scripts/qualify-cli-stack.sh "$binary"
bash scripts/dogfood.sh "$binary"
bash scripts/project-fetch-protected-dogfood.sh "$binary"
if [[ "${1:-}" == --full && "${RAVEL_RELEASE_COMPARISON_PROOF:-0}" != 1 ]]; then
    RAVEL_TEST_ROLLOUT_ARTIFACT_BACKUP=1 bash scripts/project-static-session-dogfood.sh "$binary"
else
    bash scripts/project-static-session-dogfood.sh "$binary"
fi

# The exact-revision milestone audits the shipped manual against the same
# native full executable that ran the integrated qualification.
if [[ "${RAVEL_QUALIFY_PUBLIC_MANUAL:-0}" == 1 ]]; then
    [[ "${1:-}" == --full ]] || { echo 'Public manual qualification requires --full.' >&2; exit 2; }
    bash scripts/qualify-public-manual.sh "$binary"
fi
