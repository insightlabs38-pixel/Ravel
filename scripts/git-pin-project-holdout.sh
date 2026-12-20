#!/usr/bin/env bash
# Reproduce the QOI Gitlink-to-native-Project test with an explicitly supplied local donor.
set -euo pipefail
bin=$(realpath "${1:?RAVEL EXECUTABLE}")
source=$(realpath "${2:?LOCAL COMPLETE QOI GIT REPOSITORY}")
pin=${3:-97bacc86a9c4abf5a2d452102dc26546c4c670b9}
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
git clone --quiet --no-local --no-checkout --no-tags --single-branch "$source" "$scratch/donor"
expected=$(git -C "$scratch/donor" rev-list --count "$pin")
test "$(git -C "$scratch/donor" rev-parse HEAD)" != "$pin"
git -C "$scratch/donor" show "$pin:qoi.h" > "$scratch/qoi.h"
"$bin" git import "$scratch/donor" --from-commit "$pin" --preserve-signed --checkout --into "$scratch/qoi"
mv "$scratch/donor" "$scratch/donor-offline"
cmp "$scratch/qoi/qoi.h" "$scratch/qoi.h"
"$bin" --at "$scratch/qoi" git export --algorithm sha1 --into "$scratch/import-check.git"
test "$(git -C "$scratch/import-check.git" rev-parse HEAD)" = "$pin"
test "$(git -C "$scratch/import-check.git" rev-list --count HEAD)" -eq "$expected"
git -C "$scratch/import-check.git" fsck --strict
mkdir "$scratch/app" "$scratch/project"
"$bin" --at "$scratch/app" init
printf '%s\n' 'App with a pinned independent QOI component' > "$scratch/app/pin-note"
"$bin" --at "$scratch/app" add pin-note
"$bin" --at "$scratch/app" commit -m 'Pin integration' --author-name Fixture --author-email fixture@example.test
r() { "$bin" --at "$scratch/project" project "$@"; }
r init pinned-components
r component add app --repo "$scratch/app" --mount app
r component add qoi --repo "$scratch/qoi" --mount deps/qoi
op=$("$bin" --json --at "$scratch/project" project snapshot prepare |
    python3 -c 'import json,sys; print(json.load(sys.stdin)["intent"]["operation"])')
r snapshot resume "$op"
r workspace create reviewed --from main
printf '%s\n' 'uncommitted working bytes' >> "$scratch/qoi/qoi.h"
r workspace materialize reviewed --into "$scratch/export"
cmp "$scratch/export/deps/qoi/qoi.h" "$scratch/qoi.h"
cmp "$scratch/export/app/pin-note" "$scratch/app/pin-note"
printf 'Exact Git pin %s (%s commits), verified Git export, and immutable two-component Project.\n' "$pin" "$expected"
