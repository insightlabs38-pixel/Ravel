#!/usr/bin/env bash
set -euo pipefail
if [[ $# != 3 ]]; then
    echo "usage: $0 RAVEL QOI_BARE SCRATCH_PARENT" >&2
    exit 2
fi
R=$(realpath "$1")
base=$(realpath "$2")
scratch=$(mktemp -d -- "$3/ravel-tag-qoi.XXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL="$scratch/no-user-config"
git clone -q --mirror --no-hardlinks "$base" "$scratch/donor"
test "$(git -C "$scratch/donor" rev-parse HEAD)" = 97bacc86a9c4abf5a2d452102dc26546c4c670b9
test "$(git -C "$scratch/donor" rev-list --all --count)" = 379
test "$(git -C "$scratch/donor" show-ref --heads | wc -l)" -eq 2
test "$(git -C "$scratch/donor" show-ref --tags | wc -l)" -eq 1
export GIT_COMMITTER_NAME=Qualification GIT_COMMITTER_EMAIL=qualification@example.test GIT_COMMITTER_DATE='1760000000 +0000'
git -C "$scratch/donor" config tag.gpgsign false
tree=$(git -C "$scratch/donor" rev-parse HEAD^{tree})
blob=$(git -C "$scratch/donor" rev-parse HEAD:qoi.h)
git -C "$scratch/donor" tag -a -m 'Exact release source' ravel-tree "$tree"
git -C "$scratch/donor" tag -a -m 'Exact reference implementation' ravel-header "$blob"
git -C "$scratch/donor" tag -a -m 'Nested release alias' ravel-nested ravel-header
git -C "$scratch/donor" refs migrate --ref-format=reftable
git -C "$scratch/donor" show-ref --heads --tags > "$scratch/expected"
sha256sum "$scratch/donor/reftable/tables.list" > "$scratch/tables-before"
"$R" --json git import "$scratch/donor" --reftable --preserve-signed --preserve-object-tags --into "$scratch/native"
sha256sum --check "$scratch/tables-before"
git -C "$scratch/donor" cat-file blob "$blob" > "$scratch/expected-header"
mv "$scratch/donor" "$scratch/absent-git"
"$R" --at "$scratch/native" bundle write-refs --into "$scratch/archive"
mv "$scratch/native" "$scratch/absent-native"
"$R" bundle restore-refs "$scratch/archive" --into "$scratch/restored"
"$R" --at "$scratch/restored" verify --deep
"$R" --at "$scratch/restored" --json tag --extract ravel-nested --into "$scratch/header"
"$R" --at "$scratch/restored" --json tag --extract ravel-tree --into "$scratch/tree"
cmp "$scratch/header" "$scratch/tree/qoi.h"
cmp "$scratch/header" "$scratch/expected-header"
"$R" --at "$scratch/restored" --json git export --reftable --into "$scratch/returned"
git -C "$scratch/returned" fsck --strict
git -C "$scratch/returned" show-ref --heads --tags > "$scratch/actual"
cmp "$scratch/expected" "$scratch/actual"
echo "Exact real QOI refs, typed extraction, no implicit donor after restore, full independent Git verification."
