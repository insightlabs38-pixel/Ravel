#!/usr/bin/env bash
# Compare a full Run and a declared-input focused Run on the same real Snapshot.
set -euo pipefail
test "$#" -eq 6 || { echo 'Usage: focused-offline-project-holdout.sh RAVEL RAVEL_GIT RAVEL_PIN QOI_GIT QOI_PIN ZLIB_NG_GIT' >&2; exit 2; }
bin=$(realpath "$1")
engine=$(realpath "$2")
engine_pin=$(git -C "$engine" rev-parse "$3^{commit}")
codec=$(realpath "$4")
codec_pin=$(git -C "$codec" rev-parse "$5^{commit}")
docs=$(realpath "$6")
docs_pin=$(git -C "$docs" rev-parse 'HEAD^{commit}')
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
r() { local path="$1"; shift; "$bin" --json --at "$root/$path" "$@"; }
r . git import "$engine" --from-commit "$engine_pin" --checkout --into "$root/engine" >/dev/null
r . git import "$codec" --from-commit "$codec_pin" --checkout --into "$root/codec" >/dev/null
r . git import "$docs" --from-commit "$docs_pin" --checkout --into "$root/reference" >/dev/null
test -s "$root/reference/README.md"
mkdir "$root/project"
cat >"$root/engine/probe.c" <<'C'
#define QOI_IMPLEMENTATION
#include "qoi.h"
#include <stdio.h>
#include <string.h>
int main(void) {
    unsigned char pixels[] = {3, 8, 13, 21, 34, 55};
    qoi_desc source = {2, 1, 3, 0}, result = {0};
    int bytes = 0;
    void *encoded = qoi_encode(pixels, &source, &bytes);
    if (!encoded) return 1;
    void *decoded = qoi_decode(encoded, bytes, &result, 3);
    int ok = decoded && result.width == 2 && result.height == 1 &&
        memcmp(decoded, pixels, sizeof pixels) == 0;
    free(encoded);
    free(decoded);
    if (!ok) return 2;
    printf("QOI: %d encoded bytes; exact RGB round trip.\n", bytes);
    return 0;
}
C
cat >"$root/engine/focus.toml" <<'TOML'
schema=1
name='offline-focus'
isolated_jobs=2
[[tasks]]
name='codec'
argv=['/bin/sh','-ec','cc -std=c11 -O2 -I deps/codec app/probe.c -o probe && ./probe > proof.txt']
inputs=['app/probe.c','deps/codec/qoi.h']
outputs=['proof.txt']
deterministic_host_cache=true
[[tasks]]
name='reference'
argv=['/bin/sh','-ec','wc -c deps/reference/README.md > reference.txt']
inputs=['deps/reference/README.md']
outputs=['reference.txt']
deterministic_host_cache=true
TOML
r engine add probe.c focus.toml >/dev/null
r engine commit -m 'Build QOI in an isolated task' --author-name Fixture --author-email fixture@example.test >/dev/null
r project project init offline-focus >/dev/null
r project project component add engine --repo "$root/engine" --mount app >/dev/null
r project project component add codec --repo "$root/codec" --mount deps/codec >/dev/null
r project project component add reference --repo "$root/reference" --mount deps/reference >/dev/null
before=$(r project project snapshot create | jq -er '.snapshot.id')
printf '\n/* Exercise an independent native QOI revision. */\n' >>"$root/codec/qoi.h"
r codec add qoi.h >/dev/null
r codec commit -m 'Change the pinned include' --author-name Fixture --author-email fixture@example.test >/dev/null
after=$(r project project snapshot create --expect "$before" --pin codec=branch:main | jq -er '.snapshot.id')
r project pipeline run focus.toml --snapshot "$after" --component engine --trusted-host >"$root/full.json"
full=$(jq -er 'select(.run.state=="succeeded" and .run.full_coverage) | .run.id' "$root/full.json")
r project pipeline artifacts "$full" --project >"$root/full-artifacts.json"
mv "$root/reference" "$root/reference-offline"
if r project pipeline run focus.toml --snapshot "$after" --component engine --trusted-host >"$root/refused.log" 2>&1; then
    echo 'Full capture unexpectedly succeeded without an owner' >&2; exit 1
fi
r project pipeline run focus.toml --snapshot "$after" --component engine --trusted-host --focus-from "$before" >"$root/focused.json"
focused=$(jq -er 'select(.run.state=="succeeded" and (.run.full_coverage|not)) | .run.id' "$root/focused.json")
r project pipeline artifacts "$focused" --project >"$root/focused-artifacts.json"
selected=$(jq -er '.artifacts[] | select(.task=="codec") | .artifact.id' "$root/focused-artifacts.json")
r project pipeline export-artifact "$selected" --project --into "$root/output" >/dev/null
grep -Eq '^QOI: [0-9]+ encoded bytes; exact RGB round trip\.$' "$root/output/proof.txt"
test "$(r project project snapshot show main | jq -er '.snapshot.id')" = "$after"
python3 - "$root" "$engine_pin" "$codec_pin" "$docs_pin" <<'PY'
import json
from pathlib import Path
import sys
root = Path(sys.argv[1])
focused = json.loads((root/"focused.json").read_text())["run"]
full = json.loads((root/"full.json").read_text())["run"]
def artifacts(name):
    values = json.loads((root/f"{name}-artifacts.json").read_text())["artifacts"]
    return {row["task"]: row["artifact"]["id"] for row in values}
full_artifact, narrow = artifacts("full"), artifacts("focused")
assert len(full_artifact) == 2 and narrow == {"codec": full_artifact["codec"]}
proof = focused["impact"]["source_projection"]
assert proof["declared_paths"] == ["app/probe.c","deps/codec/qoi.h"]
assert focused["history"] == full["history"] and focused["content"] == full["content"]
assert focused["impact"]["full"] is False
assert {row["task"]: row["state"] for row in focused["attempts"]} == {
    "codec": "succeeded", "reference": "skipped"}
print(json.dumps({
    "ravel_git": sys.argv[2], "qoi_git": sys.argv[3], "zlib_ng_git": sys.argv[4],
    "reference_owner_offline": True, "full_run_refused_with_owner_offline": True,
    "exact_snapshot": focused["history"], "prior_full_run": full["id"], "focused_run": focused["id"],
    "identical_codec_artifact": narrow["codec"], "capture": proof, "full_coverage": False,
}, sort_keys=True))
PY
