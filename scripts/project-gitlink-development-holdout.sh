#!/usr/bin/env bash
# Qualify a native two-owner Project build against real, immutable Git donors.
set -euo pipefail
test "$#" -eq 5 || { echo 'Usage: project-gitlink-development-holdout.sh RAVEL QOI_GIT QOI_PIN ZLIB_GIT ZLIB_PIN' >&2; exit 2; }
bin=$(realpath "$1")
qoi=$(realpath "$2")
qoi_pin=$(git -C "$qoi" rev-parse "$3^{commit}")
zlib=$(realpath "$4")
zlib_pin=$(git -C "$zlib" rev-parse "$5^{commit}")
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
r() { local context="$1"; shift; "$bin" --json --at "$root/$context" "$@"; }
for path in front tools project; do mkdir "$root/$path"; done
r front init >/dev/null
r tools init >/dev/null
cat >"$root/front/probe.c" <<'C'
#define QOI_IMPLEMENTATION
#include "qoi.h"
#include <stdio.h>
#include <string.h>
int main(void) {
    unsigned char pixels[] = {8, 13, 21, 34, 55, 89};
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
    printf("QOI: %d encoded bytes; exact RGB.\n", bytes);
    return 0;
}
C
cat >"$root/front/pipeline.toml" <<'TOML'
schema=1
name='pinned-gitlink-owners'
isolated_jobs=2
[[tasks]]
name='build'
argv=['/bin/sh','-ec','cc -std=c11 -O2 -I apps/front/deps/codec apps/front/probe.c -o probe && ./probe > index.html && cp internal/tools/deps/reference/README.md reference.txt']
outputs=['index.html','reference.txt']
TOML
printf 'Separate tooling owner.\n' >"$root/tools/README.md"
r front add probe.c pipeline.toml >/dev/null
r tools add README.md >/dev/null
for role in front tools; do
    r "$role" commit -m 'Independent native base' --author-name Fixture --author-email fixture@example.test >/dev/null
    r "$role" branch review --from main >/dev/null
done
pin_module() {
    local role="$1" module="$2" donor="$3" pin="$4" base
    base=$(r "$role" show main | jq -er '.id')
    # The donor path is explicitly provided; its configured URLs are unused.
    jq -n --arg p "$module" --arg o "$pin" --arg d "$donor"         '{schema:1,algorithm:"sha1",edits:[{op:"add",path:$p,new:$o,donor:$d}]}' >"$root/$role-recipe.json"
    r "$role" git edit-gitlinks "$root/$role-recipe.json" --branch review --expect-native "$base"         -m 'Pin vetted local donor' --author-name Fixture --author-email fixture@example.test |
        jq -er '.gitlink_batch.native_commit'
}
pin_front=$(pin_module front deps/codec "$qoi" "$qoi_pin")
pin_tools=$(pin_module tools deps/reference "$zlib" "$zlib_pin")
r project project init compound-gitlink >/dev/null
r project project component add front --repo "$root/front" --mount apps/front >/dev/null
r project project component add tools --repo "$root/tools" --mount internal/tools >/dev/null
snapshot=$(r project project snapshot create --pin "front=$pin_front" --pin "tools=$pin_tools" | jq -er '.snapshot.id')
bind_args=(--bind "apps/front/deps/codec=$qoi" --bind "internal/tools/deps/reference=$zlib")
run_args=(pipeline run-gitlinks pipeline.toml --snapshot "$snapshot" --component front --trusted-host)
if r project "${run_args[@]}" "${bind_args[@]}" --donor-byte-budget 1024 >"$root/refusal.log" 2>&1; then
    echo 'Underbudget Gitlinks were accepted' >&2; exit 1
fi
test ! -e "$root/project/.ravel-project/runtime"
r project "${run_args[@]}" "${bind_args[@]}" >"$root/run.json"
run=$(jq -er 'select(.run.state=="succeeded" and (.run.full_coverage|not)) | .run.id' "$root/run.json")
artifact=$(r project pipeline artifacts "$run" --project | jq -er '.artifacts[0].artifact.id')
r project pipeline export-artifact "$artifact" --project --into "$root/verified" >/dev/null
git -C "$zlib" show "$zlib_pin:README.md" | cmp - "$root/verified/reference.txt"
grep -Eq '^QOI: [0-9]+ encoded bytes; exact RGB\.$' "$root/verified/index.html"
test "$(r project project snapshot show main | jq -er '.snapshot.id')" = "$snapshot"
python3 - "$root" "$qoi_pin" "$zlib_pin" "$artifact" <<'PY'
import json
from pathlib import Path
import sys
root=Path(sys.argv[1])
run=json.loads((root/"run.json").read_text())["run"]
proven=run["impact"]["gitlink_inputs"]
assert [row["path"] for row in proven["bindings"]] == ["apps/front/deps/codec","internal/tools/deps/reference"]
assert [row["git_commit"] for row in proven["bindings"]] == sys.argv[2:4]
print(json.dumps({
    "snapshot": run["history"], "runtime": run["id"], "artifact": sys.argv[4],
    "drive": "real QOI and zlib-ng local Git donors with two independent native owners",
    "qoi_roundtrip": (root/"verified/index.html").read_text().strip(),
    "exact_approved_donors": proven, "full_coverage": run["full_coverage"],
    "underbudget_refused_without_run": True, "snapshot_ref_unchanged": True,
}, sort_keys=True))
PY
