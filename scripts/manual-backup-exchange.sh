#!/usr/bin/env bash
# Test the manual's local exchange, named-ref backup, and packed Blob examples.
set -euo pipefail
ravel=$(realpath "${1:?pass the Ravel executable}")
demo=$(mktemp -d)
trap 'rm -rf -- "$demo"' EXIT
cd "$demo"
mkdir notes
r() { "$ravel" --at "$demo/notes" "$@"; }
r init
printf 'Verified manual check.\n' > notes/readme.txt
r add readme.txt
r commit -m "Start notes" --author-name Demo --author-email demo@example.test
r tag baseline --target main
r pack from-revision tag:baseline --into "$demo/baseline.rvpack" --compact
r pack verify "$demo/baseline.rvpack"
r remote init "$demo/exchange"
r remote push "$demo/exchange" --from main --branch main
commit=$(r --json remote head "$demo/exchange" --branch main | python3 -c 'import json,sys; print(json.load(sys.stdin)["head"])')
r remote head "$demo/exchange" --branch main
"$ravel" remote clone "$demo/exchange" --branch main --expect-head "$commit" --into "$demo/peer"
cmp "$demo/peer/readme.txt" "$demo/notes/readme.txt"
"$ravel" --at "$demo/peer" verify --deep
r bundle write-refs --into "$demo/notes.rvarchive" --compact
r bundle inspect-refs "$demo/notes.rvarchive"
r bundle check-refs "$demo/notes.rvarchive"
mv "$demo/notes" "$demo/notes-offline"
"$ravel" bundle restore-refs "$demo/notes.rvarchive" --into "$demo/restored" --packed --checkout
"$ravel" --at "$demo/restored" verify --deep --revision tag:baseline --expect-commit "$commit"
cmp "$demo/notes-offline/readme.txt" "$demo/restored/readme.txt"
printf 'Verified native clone and packed archive without using the original repository.\n'
