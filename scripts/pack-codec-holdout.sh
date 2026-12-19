#!/usr/bin/env bash
# Experimental whole-Blob frame holdout: no native pack is changed by this run.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
parent="${RAVEL_CODEC_SCRATCH:-$PWD}"
corpus="$(mktemp -d)"
trap 'rm -rf -- "$corpus"' EXIT
mkdir "$corpus/source" "$corpus/random" "$corpus/compressed"
for revision in \
    d96ffed4fcfb5a5a4bff66e558544f3b4bfe43cec3031fe289372413437e41b6 \
    a83d3a96c4d9dcab6cb8037df7bf56c9ffeadbacfad01f6399c321d1bc644621 \
    9646d33a2bd8447312c1499a33aa3506bfc16a434b4944c95f1ca838683ede99
do
    mkdir "$corpus/source/$revision"
    git archive "$revision" src tests | gzip -n -c >"$corpus/compressed/$revision.tar.gz"
    tar -xzf "$corpus/compressed/$revision.tar.gz" -C "$corpus/source/$revision"
done
# The optional executable holdout uses known binaries rather than generated duplicates.
if [[ -n "${RAVEL_CODEC_EXECUTABLES:-}" ]]; then
    mkdir "$corpus/executables"
    cp -- "$RAVEL_CODEC_EXECUTABLES"/* "$corpus/executables/"
fi
python3 - "$corpus/random" <<'PY'
import pathlib
import random
import sys
root = pathlib.Path(sys.argv[1])
gen = random.Random(172055)
for n, length in enumerate([1024] * 32 + [64 << 10] * 16 + [2 << 20] * 4):
    (root / str(n)).write_bytes(gen.randbytes(length))
PY
experiment=compressed_pack_holdout
if [[ "${RAVEL_CODEC_PRODUCTION:-0}" == 1 ]]; then
    experiment=production_pack_holdout
fi
RAVEL_CODEC_SCRATCH="$parent" RAVEL_CODEC_CORPUS="$corpus" \
    cargo test --release --locked --test pack_codec_study "$experiment" -- --ignored --nocapture
