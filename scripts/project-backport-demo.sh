#!/usr/bin/env bash
# Project-wide backport audit on a real Git history plus an unrelated native
# component. Usage: project-backport-demo.sh RAVEL GIT_BARE UPSTREAM RELEASE FIX_GIT_COMMIT
# Example (zlib-ng): ... zlib-ng.git develop 2.1.x 215204f3ef182b49b448a8d8668ab799cadf625a
set -euo pipefail
ravel="$(cd -- "$(dirname -- "$1")" && pwd)/$(basename -- "$1")"
git_bare="$(cd -- "$2" && pwd)"
upstream="$3"; release="$4"
fix_git="$(git -C "$git_bare" rev-parse --verify --end-of-options "$5^{commit}")"
work="$(mktemp -d "${TMPDIR:-/tmp}/ravel-project-backport.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
r() { "$ravel" --at "$1" --json "${@:2}"; }
"$ravel" git import "$git_bare" --into "$work/lib" --preserve-signed >/dev/null
mkdir "$work/app" "$work/project"
"$ravel" --at "$work/app" init >/dev/null
echo "app" > "$work/app/README"
"$ravel" --at "$work/app" add README >/dev/null
"$ravel" --at "$work/app" commit -m "app" --author-name Dev --author-email dev@example.invalid >/dev/null
"$ravel" --at "$work/project" project init backport-audit >/dev/null
"$ravel" --at "$work/project" project component add lib --repo "$work/lib" --mount lib >/dev/null
"$ravel" --at "$work/project" project component add app --repo "$work/app" --mount app >/dev/null
rel="$(r "$work/project" project snapshot create --ref release --pin "lib=branch:$release" | python3 -c 'import json,sys; print(json.load(sys.stdin)["snapshot"]["id"])')"
up="$(r "$work/project" project snapshot create --ref main --pin "lib=branch:$upstream" | python3 -c 'import json,sys; print(json.load(sys.stdin)["snapshot"]["id"])')"
fix="$(r "$work/lib" git map "$fix_git" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d.get("native") or d["map"]["native"])')"
start=$(date +%s.%N)
r "$work/project" project backport-status --release "$rel" --upstream "$up" > "$work/project.json"
end=$(date +%s.%N)
r "$work/lib" backport-status --upstream "branch:$upstream" --release "branch:$release" > "$work/repo.json"
r "$work/project" project trace-change --component lib --commit "$fix" --from "$rel" --plan > "$work/trace.json"
python3 - "$work" "$start" "$end" <<'PY'
import json, sys
work, start, end = sys.argv[1], float(sys.argv[2]), float(sys.argv[3])
p = json.load(open(f"{work}/project.json"))["project_backport_status"]
r = json.load(open(f"{work}/repo.json"))["backport_status"]
t = json.load(open(f"{work}/trace.json"))["snapshot_change_trace"]
assert p["unchanged"] == ["app"], p["unchanged"]
assert len(p["components"]) == 1
assert p["components"][0]["report"]["counts"] == r["counts"], (p["components"][0]["report"]["counts"], r["counts"])
row = t["rows"][0]
assert row["change"]["presence"] == "absent", row
assert row["replay"]["outcome"] == "clean" and row["replay"]["exact"], row
print(json.dumps({"project_counts": r["counts"], "project_seconds": round(end - start, 2),
                  "release_snapshot_presence": row["change"]["presence"],
                  "replay": {k: row.get("replay", {}).get(k) for k in ("outcome", "exact", "changed_paths")}}))
PY
