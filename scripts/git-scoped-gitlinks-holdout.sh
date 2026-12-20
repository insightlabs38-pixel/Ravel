#!/usr/bin/env bash
# One selected real Git donor and an independently unbound sibling.
set -euo pipefail
test "$#" -eq 6 || { echo "Usage: $0 RAVEL RIPGREP RIPGREP_PIN QOI QOI_PIN SCRATCH" >&2; exit 2; }
bin=$(realpath "$1"); ripgrep=$(realpath "$2"); qoi=$(realpath "$4")
a=$(git -C "$ripgrep" rev-parse --verify "$3^{commit}"); b=$(git -C "$qoi" rev-parse --verify "$5^{commit}")
root=$(mktemp -d "$(realpath "$6")/ravel-scoped-donors.XXXXXX")
trap 'rm -rf -- "$root"' EXIT
mkdir "$root/super"
git -C "$root/super" init -q --object-format=sha1 --initial-branch=main
printf 'Independent donor select\n' >"$root/super/README"
git -C "$root/super" add README
git -C "$root/super" update-index --add --cacheinfo "160000,$a,tools"
git -C "$root/super" update-index --add --cacheinfo "160000,$b,image-codec"
git -C "$root/super" -c commit.gpgSign=false -c user.name=Fixture -c user.email=fixture@example.test commit -qm 'Bind both real histories'
"$bin" git import "$root/super" --preserve-gitlinks --into "$root/native" >/dev/null
mv "$root/super" "$root/super-offline"
entry=crates/core/flags/complete/mod.rs
run() { "$bin" --json --at "$root/native" git materialize @ --bind "tools=$ripgrep" --literal-links "$@"; }
run --path tools --into "$root/full" >"$root/full.json"
takes=(--path "tools/$entry" --path tools/HomebrewFormula --path README)
run "${takes[@]}" --into "$root/scoped" >"$root/scoped.json"
cost=$(jq -er .materialized.decoded_donor_bytes "$root/scoped.json")
run "${takes[@]}" --donor-budget "$cost" --into "$root/exact-budget" >"$root/exact.json"
if run "${takes[@]}" --donor-budget "$((cost - 1))" --into "$root/insufficient" >"$root/refused.log" 2>&1; then exit 1; fi
test ! -e "$root/insufficient"
test ! -e "$root/scoped/image-codec"
test ! -e "$root/scoped/tools/crates/core/flags/complete/bash.rs"
for path in "$entry" HomebrewFormula; do
    git -C "$ripgrep" show "$a:$path" >"$root/gold"
    cmp "$root/gold" "$root/scoped/tools/$path"
    cmp "$root/full/tools/$path" "$root/scoped/tools/$path"
    cmp "$root/exact-budget/tools/$path" "$root/scoped/tools/$path"
done
test "$(find "$root/scoped" -type f | wc -l)" -eq 3
jq -cn --arg ripgrep "$a" --arg qoi "$b" --slurpfile full "$root/full.json" --slurpfile chosen "$root/scoped.json" \
  '{ripgrep_pin:$ripgrep,unbound_qoi_pin:$qoi,full_selected_donor:$full[0].materialized.decoded_donor_bytes,
    scoped_selected_donor:$chosen[0].materialized.decoded_donor_bytes,
    scoped_files:$chosen[0].materialized.files, exact_bytes_match_git:true,
    literal_link_matches_git:true, omitted_sibling_has_no_binding:true,
    exact_budget_accepted_and_one_byte_less_refused:true}'
