#!/usr/bin/env bash
# Compile the real QOI header across an ABI transition and a third unrelated Change Set.
set -euo pipefail
if [[ $# != 4 ]]; then
    echo 'Usage: project-queue-triage-qoi.sh RAVEL QOI_GIT QOI_COMMIT SCRATCH' >&2
    exit 2
fi
binary=$(realpath "$1")
qoi=$(realpath "$2")
qoi_pin=$3
d=$(mktemp -d "$(realpath "$4")/ravel-queue-qoi.XXXXXX")
trap 'rm -rf -- "$d"' EXIT
run() { local at=$1; shift; "$binary" --json --at "$d/$at" "$@"; }
for name in app lib tools project; do mkdir "$d/$name"; done
for name in app lib tools; do run "$name" init >/dev/null; done
git -C "$qoi" archive "$qoi_pin" qoi.h | tar -x -C "$d/lib"
printf '#define FIXTURE_ABI 1\n' >"$d/lib/api.h"
printf 'baseline tooling\n' >"$d/tools/notes"
cat >"$d/app/witness.c" <<'C'
#define QOI_IMPLEMENTATION
#include "qoi.h"
#include "api.h"
#if FIXTURE_ABI != EXPECTED_ABI
#error "the selected application and library revisions disagree"
#endif
int main(void) {
    const unsigned char pixel[3] = {21, 42, 63};
    const qoi_desc desc = {1, 1, 3, QOI_SRGB};
    int bytes = 0;
    void *encoded = qoi_encode(pixel, &desc, &bytes);
    if (!encoded) return 1;
    free(encoded);
    return bytes > 0 ? 0 : 1;
}
C
printf '#define EXPECTED_ABI 1\n' >"$d/app/expected.h"
cat >"$d/app/pipeline.toml" <<'TOML'
schema=1
name='queue-qoi'
[[tasks]]
name='compatibility'
argv=['/bin/sh','-ec','/usr/bin/cc -Ilib -include app/expected.h app/witness.c -o check && ./check']
outputs=['check']
TOML
for name in app lib tools; do
    run "$name" add --recursive . >/dev/null
    run "$name" commit -m 'Exact application baseline' --author-name Fixture --author-email fixture@example.test >/dev/null
done
run project project init qoi-queue >/dev/null
run project project component add lib --repo "$d/lib" --mount lib >/dev/null
run project project component add app --repo "$d/app" --mount app >/dev/null
run project project component add tools --repo "$d/tools" --mount tools >/dev/null
intent=$(run project project snapshot prepare | jq -er .intent.operation)
base=$(run project project snapshot resume "$intent" | jq -er .snapshot.id)
revise() {
    local name=$1 file=$2 payload=$3
    run "$name" change create selected --description 'Independent queued change' >/dev/null
    printf '%s\n' "$payload" >"$d/$name/$file"
    run "$name" change revise selected --path "$file" -m 'Freeze candidate' --author-name Fixture --author-email fixture@example.test >/dev/null
    run project project change-set create "$name-set" --description 'Exact queued selection' --base "$base" --select "$name=selected" >/dev/null
}
revise app expected.h '#define EXPECTED_ABI 2'
revise lib api.h '#define FIXTURE_ABI 2'
revise tools notes 'updated tooling'
flags=(--base "$base" --set app-set --set lib-set --set tools-set)
plan=$(run project project change-set queue-plan "${flags[@]}" | jq -er .queue.id)
run project project change-set queue-triage "${flags[@]}" --expect "$plan" --task compatibility --pipeline pipeline.toml \
    --component app --trusted-host --budget 8 --evidence "$d/evidence" >"$d/result.json"
jq -e '.queue_triage as $r |
    $r.conclusive_for_all_compatible_candidates and $r.observed_non_monotone and
    ($r.observations | length == 8) and
    ([$r.minimal_observed_failures[] as $i | $r.observations[$i].sets] == [["app-set"],["lib-set"]]) and
    ([$r.maximal_observed_passes[] as $i | $r.observations[$i].sets] == [["app-set","lib-set","tools-set"]])' "$d/result.json" >/dev/null
test ! -e "$d/project/.ravel-project/runtime"
compiler=$(/usr/bin/cc --version | sed -n '1p')
jq --arg qoi "$qoi_pin" --arg compiler "$compiler" '. + {qoi_source:$qoi,compiler:$compiler,project_runtime_created:false}' "$d/result.json"
