#!/usr/bin/env bash
# Optimized read-only verification A/B over exact archived Ravel source files.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
parent="${RAVEL_VERIFY_SCRATCH:-$PWD}"
corpus="$(mktemp -d "$parent/ravel-verify-corpus.XXXXXX")"
trap 'rm -rf -- "$corpus"' EXIT
git archive 12dad155fdd850933bc377e0eae0d2fd8b607d226ec9d7ce5ebd663b5ded0f2e src tests | tar -xf - -C "$corpus"
case "${1:-depth}" in
  depth)
    header='family,round,memo,commits,trees,blobs,physical_tree_reads,wall_ms'
    test_name='verify_shared_depth_frontier_holdout'
    prefix='frontier'
    count=48;;
  joint)
    header='family,round,joint,physical_blob_reads,wall_ms'
    test_name='joint_exact_closure_holdout'
    prefix='joint'
    count=32;;
  *) printf '%s\n' 'Usage: verify-frontier-holdout.sh [depth|joint]' >&2; exit 2;;
esac
printf '%s\n' "$header"
RAVEL_VERIFY_CORPUS="$(realpath "$corpus")" RAVEL_VERIFY_SCRATCH="$(realpath "$parent")" \
cargo test --locked --release --lib "$test_name" -- --ignored --nocapture |
    awk -F, -v prefix="$prefix" -v count="$count" '$1 == prefix {sub(/^[^,]+,/, ""); print; rows++} END {if (rows != count) exit 77}'
