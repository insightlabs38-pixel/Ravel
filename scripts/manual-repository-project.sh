#!/usr/bin/env bash
# Exercise the public manual's standalone, Project, and workspace walkthroughs.
set -euo pipefail
ravel=$(realpath "${1:?pass the Ravel executable}")
demo=$(mktemp -d)
trap 'rm -rf -- "$demo"' EXIT
cd "$demo"
mkdir notes codec app review
cd notes
"$ravel" init
printf '# Design notes\n' > README.md
mkdir src
printf 'format = "text"\n' > src/settings.toml
"$ravel" add README.md src/settings.toml
"$ravel" diff --staged
"$ravel" commit -m "Start notes" --author-name Demo --author-email demo@example.test
"$ravel" status
"$ravel" verify --deep
"$ravel" tag baseline --target main
"$ravel" branch review --from tag:baseline
"$ravel" log --from review --limit 10
"$ravel" show tag:baseline
"$ravel" materialize tag:baseline --into ../baseline-files
cmp README.md ../baseline-files/README.md
"$ravel" verify --deep --revision tag:baseline
"$ravel" switch review
printf 'format = "markdown"\n' > src/settings.toml
"$ravel" add --recursive src
"$ravel" commit -m "Choose Markdown" --author-name Demo --author-email demo@example.test
"$ravel" switch main
"$ravel" diff --from tag:baseline --to review --name-only | grep -F src/settings.toml
"$ravel" merge-base main review
"$ravel" merge review --preview
cd "$demo"
for repo in codec app; do
    "$ravel" --at "$repo" init
    printf 'Initial %s\n' "$repo" > "$repo/README.md"
    "$ravel" --at "$repo" add README.md
    "$ravel" --at "$repo" commit -m 'Initialize' --author-name Demo --author-email demo@example.test
done
P=("$ravel" --at "$demo/review")
"${P[@]}" project init product
"${P[@]}" project component add codec --repo "$demo/codec" --mount deps/codec
"${P[@]}" project component add app --repo "$demo/app" --mount apps/app --requires codec
"${P[@]}" project snapshot create
"${P[@]}" project show
"${P[@]}" project doctor main --deep
snapshot=$("${P[@]}" --json project snapshot show main | python3 -c 'import json,sys; print(json.load(sys.stdin)["snapshot"]["id"])')
"${P[@]}" project workspace create inspection --from "$snapshot"
"${P[@]}" project workspace materialize inspection --into "$demo/exact"
cmp app/README.md exact/apps/app/README.md
cmp codec/README.md exact/deps/codec/README.md
"${P[@]}" project workspace provision edit-app --from "$snapshot" --into "$demo/edit" --component app --include-dependencies
printf 'Edited app locally\n' > "$demo/edit/app/README.md"
"$ravel" --at "$demo/edit/app" add README.md
"$ravel" --at "$demo/edit/app" commit -m 'Edit app' --author-name Demo --author-email demo@example.test
"${P[@]}" project workspace propose edit-app --expect "$snapshot"
"${P[@]}" project snapshot pending
grep -Fx 'Initial app' app/README.md
printf 'Standalone and exact two-owner examples verified.\n'
