#!/usr/bin/env bash
# Reproduce the public large-object storage corpus in a new directory.
set -euo pipefail
out="${1:?usage: bash scripts/storage-corpus.sh NEW_DIRECTORY}"
mkdir -- "$out"
cd "$out"
for version in 3450000 3460000 3470000; do
    curl -fLsS --retry 1 --max-time 60 "https://www.sqlite.org/2024/sqlite-amalgamation-$version.zip" -o "sqlite-$version.zip"
    unzip -p "sqlite-$version.zip" "sqlite-amalgamation-$version/sqlite3.c" > "sqlite-$version.c"
done
curl -fLsS --retry 1 --max-time 60 'https://go.dev/dl/?mode=json&include=all' -o go-downloads.json
python3 <<'PY' >go.sha256
import json
with open("go-downloads.json") as f:
    releases = json.load(f)
for version in ["go1.24.0", "go1.24.1", "go1.24.2"]:
    release = next(r for r in releases if r["version"] == version)
    archive = next(a for a in release["files"] if (a["os"], a["arch"], a["kind"]) == ("linux", "amd64", "archive"))
    print(archive["sha256"], archive["filename"])
PY
while read -r digest archive; do
    curl -fLsS --retry 1 --max-time 100 "https://go.dev/dl/$archive" -o "$archive"
    printf '%s  %s\n' "$digest" "$archive" | sha256sum -c -
    tar -xOf "$archive" go/bin/go > "${archive%%.linux*}.bin"
    rm -- "$archive"
done <go.sha256
sha256sum sqlite-*.c sqlite-*.zip go*.bin >exact-inputs.sha256
