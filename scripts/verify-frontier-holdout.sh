#!/usr/bin/env bash
# Optimized read-only verification A/B over exact archived Ravel source files.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
parent="${RAVEL_VERIFY_SCRATCH:-$PWD}"
corpus="$(mktemp -d "$parent/ravel-verify-corpus.XXXXXX")"
trap 'rm -rf -- "$corpus"' EXIT
git archive 12dad155fdd850933bc377e0eae0d2fd8b607d226ec9d7ce5ebd663b5ded0f2e src tests | tar -xf - -C "$corpus"
printf '%s\n' 'family,round,memo,commits,trees,blobs,physical_tree_reads,wall_ms'
RAVEL_VERIFY_CORPUS="$(realpath "$corpus")" RAVEL_VERIFY_SCRATCH="$(realpath "$parent")" \
cargo test --locked --release --lib verify_shared_depth_frontier_holdout -- --ignored --nocapture |
    awk -F, '$1 == "frontier" {sub(/^frontier,/, ""); print; rows++} END {if (rows != 48) exit 77}'
