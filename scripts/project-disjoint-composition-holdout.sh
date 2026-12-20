#!/usr/bin/env bash
# Build an actual C program from six independently versioned input repositories.
set -euo pipefail
bin=$(realpath "${1:?Usage: project-disjoint-composition-holdout.sh RAVEL}")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
command -v cc >/dev/null
mkdir "$work"/{project,app,a,b,c,d,e,f}
r() { local at=$1; shift; "$bin" --json --at "$work/$at" "$@"; }
j() { jq -er "$1"; }
commit() {
    local at=$1; shift
    r "$at" add "$@" >/dev/null
    r "$at" commit -m 'Independent compiler composition fixture' --author-name Fixture \
        --author-email fixture@example.test >/dev/null
}
for component in app a b c d e f; do r "$component" init >/dev/null; done
cat >"$work/app/main.c" <<'C'
#include "a/flag.h"
#include "b/flag.h"
#include "c/flag.h"
#include "d/flag.h"
#include "e/flag.h"
#include "f/flag.h"
#include <stdio.h>
#include "roles.h"
int main(void) {
    int suppressed_pair = ROLE_A && ROLE_B && !ROLE_C;
    int independent_pair = ROLE_D && ROLE_F;
    printf("suppressed_pair=%d independent_pair=%d telemetry=%d\n",
           suppressed_pair, independent_pair, ROLE_E);
    return suppressed_pair || independent_pair;
}
C
cat >"$work/app/causal.toml" <<'TOML'
schema=1
name='nonmonotone-composition'
[[tasks]]
name='compile'
argv=['cc','-Wall','-Wextra','-Werror','-I.','app/main.c','-o','check']
[[tasks]]
name='check'
needs=['compile']
argv=['./check']
TOML
commit app main.c causal.toml
r project project init exact-disjoint >/dev/null
r project project component add app --repo "$work/app" --mount app >/dev/null
for component in a b c d e f; do
    printf '#define VALUE_%s 0\n' "${component^^}" >"$work/$component/flag.h"
    commit "$component" flag.h
    r project project component add "$component" --repo "$work/$component" --mount "$component" >/dev/null
done
# Native histories order pins by component UUID. Bind semantic roles to
# that exact order so randomly allocated fixture IDs cannot bias the comparison.
r project project show|jq -c '[.manifest.components|sort_by(.id)[]|select(.name!="app")|.name]' >"$work/roles.json"
python3 - "$work/roles.json" >"$work/app/roles.h" <<'PYROLE'
import json, sys
roles=json.load(open(sys.argv[1]))
assert len(roles)==6
for letter, owner in zip("ABCDEF", roles):
    print(f"#define ROLE_{letter} VALUE_{owner.upper()}")
PYROLE
commit app roles.h
good=$(r project project snapshot create|j .snapshot.id)
pass=$(r project pipeline run causal.toml --snapshot "$good" --component app --trusted-host|j .run.id)
args=()
for component in a b c d e f; do
    printf '#define VALUE_%s 1\n' "${component^^}" >"$work/$component/flag.h"
    commit "$component" flag.h
    args+=(--pin "$component=@")
done
bad=$(r project project snapshot create --expect "$good" "${args[@]}"|j .snapshot.id)
if r project pipeline run causal.toml --snapshot "$bad" --component app --trusted-host >"$work/bad.json" 2>&1; then
    echo 'Bad exact endpoint unexpectedly passed' >&2; exit 1
fi
fail=$(r project pipeline list --project|jq -er --arg snap "$bad" '.runs[]|select(.history==$snap and .state=="failed")|.id')
compose() { r project project bisect-composition --good "$good" --bad "$bad" --run "$pass" --run "$fail" \
    --task check --pipeline causal.toml --component app --provider trusted-host --adaptive --repeats 1 "$@"; }
compose --budget 22 --into "$work/baseline" >"$work/baseline.json"
compose --disjoint --budget 6 --into "$work/experiment" >"$work/first.json"
if compose --budget 22 --resume --into "$work/experiment" >"$work/refused" 2>&1; then
    echo 'Another search policy reopened the independent experiment' >&2; exit 1
fi
compose --disjoint --budget 22 --resume --into "$work/experiment" >"$work/final.json"
test "$(r project project snapshot show main|j .snapshot.id)" = "$bad"
test "$(r project pipeline list --project|j '.runs|length')" = 2
python3 - "$work/baseline.json" "$work/first.json" "$work/final.json" "$work/roles.json" <<'PY'
import json, sys
from pathlib import Path
base, first, result = (json.loads(Path(p).read_text())["composition"] for p in sys.argv[1:4])
roles = dict(zip(json.loads(Path(sys.argv[4]).read_text()), "abcdef"))
def roles_of(selected):
    return tuple(sorted(roles[name] for name in selected))
assert [roles_of(x) for x in base["minimal_observed_failures"]] == [("d","f")], base
assert {roles_of(x) for x in result["minimal_observed_failures"]} == {("a","b"),("d","f")}, result
assert result["non_monotone"] and not result["unstable"] and not result["fully_observed"]
assert result["search"] == "adaptive_disjoint"
observed = {roles_of(row["selected"]):row for row in result["observations"]}
assert observed[("a","b","c","e")]["status"] == "pass"
for row in first["observations"]:
    later = observed[roles_of(row["selected"])]
    assert row["passes"] == later["passes"] and row["failures"] == later["failures"]
print(json.dumps({"baseline_minima":[roles_of(x) for x in base["minimal_observed_failures"]],
                  "disjoint_minima":sorted(roles_of(x) for x in result["minimal_observed_failures"]),
                  "fixture_component_to_role":roles,
                  "baseline_fresh_runs":len(base["observations"])-2,
                  "disjoint_fresh_runs":len(result["observations"])-2,
                  "first_budget_runs_preserved":len(first["observations"])-2,
                  "observed_nonmonotonicity":True,"fully_observed":False,
                  "published_runs_untouched":True,"different_search_resume_refused":True}, sort_keys=True))
PY
