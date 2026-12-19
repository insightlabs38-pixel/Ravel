#!/usr/bin/env bash
# Physical allocation comparison using real content from three immutable Ravel histories.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
parent="${RAVEL_PACK_BENCH_DIR:-$PWD}"
corpus="$(mktemp -d)"
trap 'rm -rf -- "$corpus"' EXIT
for revision in \
    d96ffed4fcfb5a5a4bff66e558544f3b4bfe43cec3031fe289372413437e41b6 \
    b002827be7c9972aca58e9f3a368d458ea42c648dde34177b780b7e922c7ace5 \
    a83d3a96c4d9dcab6cb8037df7bf56c9ffeadbacfad01f6399c321d1bc644621
do
    mkdir "$corpus/$revision"
    git archive "$revision" src tests | tar -xf - -C "$corpus/$revision"
done
RAVEL_PACK_CORPUS_DIR="$corpus" RAVEL_PACK_BENCH_DIR="$parent" \
    cargo test --locked --test blob_pack actual_history_holdout -- --ignored --nocapture
