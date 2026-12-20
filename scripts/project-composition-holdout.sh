#!/usr/bin/env bash
# Real compiler/linker holdout over three independently versioned components.
set -euo pipefail
bin="$(python3 -c 'import pathlib,sys;print(pathlib.Path(sys.argv[1]).resolve(strict=True))' "${1:?usage: project-composition-holdout.sh RAVEL}")"
mode="${2:-}"
if [[ -n "$mode" && "$mode" != --compare-ledger ]]; then
  echo 'Usage: project-composition-holdout.sh RAVEL [--compare-ledger]' >&2
  exit 2
fi
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
command -v cc >/dev/null
mkdir "$work"/{project,app,dep,telemetry}
r() { local place="$1"; shift; "$bin" --at "$work/$place" --json "$@"; }
j() { python3 -c 'import json,sys; x=json.load(sys.stdin)
for part in sys.argv[1].split("."): x=x[int(part)] if isinstance(x,list) else x[part]
print(x)' "$1"; }
commit() {
  local place="$1"; shift
  r "$place" add "$@" >/dev/null
  r "$place" commit -m 'C service fixture' --author-name Fixture --author-email fixture@example.test >/dev/null
}
for repo in app dep telemetry; do r "$repo" init >/dev/null; done
cat >"$work/app/main.c" <<'C'
#include <stdio.h>
int limit(void);
int demand(void);
int telemetry(void);
int main(void) {
    printf("limit=%d demand=%d telemetry=%d\n", limit(), demand(), telemetry());
    return demand() > limit();
}
C
cat >"$work/app/pipeline.toml" <<'TOML'
schema=1
name='admission-regression'
[[tasks]]
name='compile'
argv=['cc','-Wall','-Wextra','-Werror','app/main.c','app/limit.c','dep/demand.c','telemetry/value.c','-o','check']
outputs=['check']
[[tasks]]
name='check'
needs=['compile']
argv=['./check']
TOML
printf 'int limit(void) { return 10; }\n' >"$work/app/limit.c"
printf 'int demand(void) { return 6; }\n' >"$work/dep/demand.c"
printf 'int telemetry(void) { return 1; }\n' >"$work/telemetry/value.c"
if [[ "$mode" == --compare-ledger ]]; then
  python3 - "$work" <<'PYDATA'
from pathlib import Path
import random, sys
root = Path(sys.argv[1])
for index, component in enumerate(("app", "dep", "telemetry")):
    (root / component / "unchanged-asset.bin").write_bytes(random.Random(index).randbytes(8 << 20))
PYDATA
  commit app main.c pipeline.toml limit.c unchanged-asset.bin
  commit dep demand.c unchanged-asset.bin
  commit telemetry value.c unchanged-asset.bin
else
  commit app main.c pipeline.toml limit.c
  commit dep demand.c
  commit telemetry value.c
fi
r project project init causal-compiler >/dev/null
for repo in app dep telemetry; do
  r project project component add "$repo" --repo "$work/$repo" --mount "$repo" >/dev/null
done
good="$(r project project snapshot create | j snapshot.id)"
r project pipeline run pipeline.toml --snapshot "$good" --component app --trusted-host >/dev/null
run_at() {
  r project pipeline list --project | python3 -c 'import json,sys
runs=[r["id"] for r in json.load(sys.stdin)["runs"] if r["history"]==sys.argv[1] and r["state"]==sys.argv[2]]
assert len(runs)==1, runs
print(runs[0])' "$1" "$2"
}
good_run="$(run_at "$good" succeeded)"
printf 'int limit(void) { return 7; }\n' >"$work/app/limit.c"
printf 'int demand(void) { return 8; }\n' >"$work/dep/demand.c"
printf 'int telemetry(void) { return 2; }\n' >"$work/telemetry/value.c"
commit app limit.c
commit dep demand.c
commit telemetry value.c
bad="$(r project project snapshot create --expect "$good" --pin app=@ --pin dep=@ --pin telemetry=@ | j snapshot.id)"
if r project pipeline run pipeline.toml --snapshot "$bad" --component app --trusted-host >"$work/failed" 2>&1; then exit 1; fi
bad_run="$(run_at "$bad" failed)"
answer="$(r project project bisect-composition --good "$good" --bad "$bad" --run "$good_run" --run "$bad_run"   --task check --pipeline pipeline.toml --component app --provider trusted-host --budget 12 --into "$work/experiment")"
if [[ "$mode" == --compare-ledger ]]; then
  printf '%s\n' "$answer" >"$work/retained.json"
  r project project bisect-composition --good "$good" --bad "$bad" \
    --run "$good_run" --run "$bad_run" --task check --pipeline pipeline.toml \
    --component app --provider trusted-host --budget 12 \
    --compact-ledger --into "$work/compact" >"$work/compact.json"
  python3 - "$work" <<'PYPROOF'
import json, sqlite3, sys
from pathlib import Path

root = Path(sys.argv[1])
a = json.loads((root / "retained.json").read_text())["composition"]
b = json.loads((root / "compact.json").read_text())["composition"]
def semantic(row):
    return (row["identity"], row["effective_content"], row["selected"], row["status"],
            *[len(row[k]) for k in ("passes", "failures", "inconclusive")])
assert list(map(semantic, a["observations"])) == list(map(semantic, b["observations"]))
assert a["minimal_observed_failures"] == b["minimal_observed_failures"]
assert {frozenset(x) for x in a["minimal_observed_failures"]} == {frozenset(("app", "dep"))}
left, right = (root / name / "runtime" for name in ("experiment", "compact"))
def blocks(path):
    return sum(p.stat().st_blocks * 512 for p in path.rglob("*") if p.is_file())
def artifacts(path):
    with sqlite3.connect(f"{(path / 'state.sqlite').as_uri()}?mode=ro", uri=True) as conn:
        return conn.execute("SELECT hex(id), manifest FROM artifacts ORDER BY id").fetchall()
def captures(path):
    return list(path.glob("*/source"))
def saved_logs(path):
    return sorted(p.read_bytes() for pattern in ("*/*.stdout", "*/*.stderr") for p in path.glob(pattern))
assert len(captures(left)) == 12 and not captures(right)
assert artifacts(left) == artifacts(right) and artifacts(left)
assert saved_logs(left) == saved_logs(right) and saved_logs(left)
print(json.dumps({
    "baseline_allocated_bytes": blocks(left), "compact_allocated_bytes": blocks(right),
    "fresh_runs_per_variant": 12, "unchanged_asset_bytes_per_checkout": 24 << 20,
    "baseline_checkouts": len(captures(left)), "compact_checkouts": len(captures(right)),
    "declared_artifact_manifests": len(artifacts(right)), "exact_retained_logs": len(saved_logs(right)),
    "same_composition_outcomes": True, "minimal_observed_failure": sorted(a["minimal_observed_failures"][0]),
}))
PYPROOF
fi
test "$(r project project snapshot show main | j snapshot.id)" = "$bad"
test "$(r project pipeline list --project | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["runs"]))')" = 2
python3 -c 'import json,sys
r=json.load(sys.stdin)["composition"]
assert r["fully_observed"] and not r["unstable"] and not r["non_monotone"]
assert len(r["observations"])==8 and {frozenset(x) for x in r["minimal_observed_failures"]}=={frozenset(("app","dep"))}
assert all(len(row["passes"])+len(row["failures"])==2 for row in r["observations"] if row["identity"] not in (r["good"],r["bad"]))
print(json.dumps({"minimal_observed_failure":["app","dep"],"composition_count":8,
"fresh_experimental_runs":12,"refs_changed":False,"exact_published_runs":2}))' <<<"$answer"
