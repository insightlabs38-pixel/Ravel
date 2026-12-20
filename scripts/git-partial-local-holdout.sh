#!/usr/bin/env bash
set -euo pipefail
if [[ $# != 4 || ! "$4" =~ ^(files|reftable)$ ]]; then
    echo "usage: $0 RAVEL COMPLETE_GIT SCRATCH_PARENT files|reftable" >&2
    exit 2
fi
ravel=$(realpath "$1")
donor=$(realpath "$2")
scratch=$(mktemp -d -- "$3/ravel-partial-holdout.XXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL="$scratch/no-user-config"
git clone -q --mirror --no-hardlinks "$donor" "$scratch/origin"
git -C "$scratch/origin" config uploadpack.allowFilter true
git -C "$scratch/origin" show-ref --heads --tags > "$scratch/expected-refs"
git clone -q --mirror --no-local --filter=blob:none "$scratch/origin" "$scratch/partial"
mv "$scratch/origin" "$scratch/offline-origin"
export GIT_NO_LAZY_FETCH=1 GIT_ALLOW_PROTOCOL=
import_layout=()
if [[ $4 == reftable ]]; then
    git -C "$scratch/partial" refs migrate --ref-format=reftable
    import_layout=(--reftable)
fi
missing=$(git -C "$scratch/partial" rev-list --all --objects --missing=print | awk '/^\?/{n++} END{print n+0}')
test "$missing" -gt 0
algo=$(git -C "$scratch/partial" rev-parse --show-object-format)
(
    cd "$scratch/partial"
    find objects/pack -maxdepth 1 -type f -print0 | sort -z | xargs -0 sha256sum
) > "$scratch/packs"
if "$ravel" --json git import "$scratch/partial" --local-partial "${import_layout[@]}" --preserve-signed --into "$scratch/native"; then
    echo "Missing objects were not refused." >&2
    exit 1
fi
test ! -e "$scratch/native"
"$ravel" --json git import "$scratch/partial" --local-partial "${import_layout[@]}" --preserve-signed --missing-from "$donor" --into "$scratch/native" > "$scratch/import.json"
python3 - "$missing" "$scratch/import.json" <<'PY'
import json, sys
report = json.load(open(sys.argv[2], encoding="utf-8"))
assert report["import"]["locally_recovered_objects"] == int(sys.argv[1]), report
print(json.dumps(report, sort_keys=True))
PY
(cd "$scratch/partial" && sha256sum -c "$scratch/packs")
mv "$scratch/partial" "$scratch/offline-partial"
"$ravel" --at "$scratch/native" verify --deep
"$ravel" --at "$scratch/native" --json git export "${import_layout[@]}" --algorithm "$algo" --into "$scratch/returned"
git -C "$scratch/returned" show-ref --heads --tags > "$scratch/actual-refs"
cmp "$scratch/expected-refs" "$scratch/actual-refs"
git -C "$scratch/returned" fsck --full --strict
