#!/usr/bin/env bash
set -euo pipefail
if [[ $# != 3 ]]; then
    echo "usage: $0 RAVEL QOI_BARE SCRATCH_PARENT" >&2
    exit 2
fi
R=$(realpath "$1")
D=$(realpath "$2")
t=$(mktemp -d -- "$3/ravel-encoded-qoi.XXXXXX")
trap 'rm -rf -- "$t"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL="$t/no-user-config"
export GIT_AUTHOR_NAME=Qualification GIT_AUTHOR_EMAIL=fixture@example.test GIT_AUTHOR_DATE='1760000000 +0000'
export GIT_COMMITTER_NAME=Qualification GIT_COMMITTER_EMAIL=fixture@example.test GIT_COMMITTER_DATE='1760000000 +0000'
git clone -q --mirror --no-hardlinks "$D" "$t/donor"
A=$(git -C "$t/donor" rev-parse HEAD)
test "$A" = 97bacc86a9c4abf5a2d452102dc26546c4c670b9
tree=$(git -C "$t/donor" rev-parse HEAD^{tree})
printf 'Caf\351: ao\373t\n\nExact message bytes for the QOI holdout.\n' > "$t/message"
B=$(git -C "$t/donor" -c i18n.commitEncoding=ISO-8859-1 -c commit.gpgSign=false commit-tree "$tree" -p "$A" -F "$t/message")
git -C "$t/donor" update-ref refs/heads/main "$B" "$A"
git -C "$t/donor" show-ref --heads --tags > "$t/expected-refs"
git -C "$t/donor" cat-file commit "$B" > "$t/raw"
"$R" --json git import "$t/donor" --preserve-signed --preserve-encoding --into "$t/native"
mv "$t/donor" "$t/offline"
"$R" --at "$t/native" bundle write-refs --into "$t/archive"
mv "$t/native" "$t/offline-native"
"$R" bundle restore-refs "$t/archive" --into "$t/restored"
"$R" --at "$t/restored" verify --deep
"$R" --at "$t/restored" --json show @ | python3 -c   'import json, sys; x=json.load(sys.stdin); assert x["message"].startswith("Café: août"); assert x["source_encoding"] == "ISO-8859-1"; assert bytes(x["message_bytes"]) == open(sys.argv[1],"rb").read()' "$t/message"
"$R" --at "$t/restored" --json git export --into "$t/returned"
git -C "$t/returned" show-ref --heads --tags > "$t/actual-refs"
cmp "$t/expected-refs" "$t/actual-refs"
git -C "$t/returned" cat-file commit "$B" > "$t/returned-raw"
cmp "$t/raw" "$t/returned-raw"
git -C "$t/returned" fsck --strict
