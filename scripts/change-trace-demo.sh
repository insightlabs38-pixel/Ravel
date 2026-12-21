#!/usr/bin/env bash
# Exact change tracing across branches: clean cherry-pick, squash, revert,
# conflict-resolved partial copy and a control. Builds an ordinary Git
# history with Git itself, imports it, and checks every reported presence.
set -euo pipefail
ravel="$(cd -- "$(dirname -- "$1")" && pwd)/$(basename -- "$1")"
work="$(mktemp -d "${TMPDIR:-/tmp}/ravel-change-trace.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
export GIT_AUTHOR_NAME=Dev GIT_AUTHOR_EMAIL=dev@example.invalid
export GIT_COMMITTER_NAME=Dev GIT_COMMITTER_EMAIL=dev@example.invalid
export GIT_CONFIG_NOSYSTEM=1 HOME="$work"
git init -q -b main "$work/git"
cd "$work/git"
python3 - <<'PY'
lines = [f"fn helper_{i}() -> u32 {{ {i} }}\n" for i in range(200)]
open("lib.rs", "w").writelines(lines)
open("README", "w").write("demo\n")
PY
git add -A && git commit -qm "Initial library"
git tag v1
for i in 1 2 3; do
  python3 - "$i" <<'PY'
import sys
i = int(sys.argv[1])
p = "lib.rs"
s = open(p).read().splitlines(True)
s.insert(0, f"// unrelated header change {i}\n")
open(p, "w").writelines(s)
PY
  git commit -qam "Unrelated change $i"
done
python3 - <<'PY'
p = "lib.rs"
s = open(p).read()
s = s.replace("fn helper_120() -> u32 { 120 }\n",
              "fn helper_120() -> u32 {\n    checked_limit(120).expect(\"limit within range\")\n}\n")
open(p, "w").write(s)
PY
git commit -qam "Fix overflow in helper_120"
fix="$(git rev-parse HEAD)"
python3 - <<'PY'
p = "lib.rs"
s = open(p).read()
s = s.replace("fn helper_150() -> u32 { 150 }\n", "fn helper_150() -> u32 { 151 }\n")
open(p, "w").write(s)
PY
git commit -qam "Follow-up tweak"
tweak="$(git rev-parse HEAD)"
# release-1: clean cherry-pick at a different line offset (no header lines).
git switch -q -c release-1 v1
git cherry-pick -x "$fix" >/dev/null
# release-2: the fix squashed with the tweak in one Commit.
git switch -q -c release-2 v1
git cherry-pick -n "$fix" "$tweak" >/dev/null
git commit -qm "Backport overflow fix and tweak"
# release-3: picked, then reverted.
git switch -q -c release-3 v1
git cherry-pick "$fix" >/dev/null
git revert --no-edit HEAD >/dev/null
# release-4: a conflict-resolved copy that changes the message text.
git switch -q -c release-4 v1
python3 - <<'PY'
p = "lib.rs"
s = open(p).read()
s = s.replace("fn helper_120() -> u32 { 120 }\n",
              "fn helper_120() -> u32 {\n    checked_limit(120).expect(\"limit in range on release-4\")\n}\n")
open(p, "w").write(s)
PY
git commit -qam "Hand-adapted overflow fix"
# control: no copy at all.
git switch -q -c control v1
echo "control" >> README && git commit -qam "Control edit"
git switch -q main
"$ravel" git import "$work/git" --into "$work/native" >/dev/null
native_fix="$("$ravel" --at "$work/native" --json git map "$fix" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d.get("native") or d["map"]["native"])')"
"$ravel" --at "$work/native" trace-change "$native_fix"
"$ravel" --at "$work/native" --json trace-change "$native_fix" > "$work/trace.json"
python3 - "$work/trace.json" <<'PY'
import json, sys
t = json.load(open(sys.argv[1]))["change_trace"]
got = {h["label"]: h["presence"] for h in t["heads"]}
want = {
    "branch:main": "carried",
    "branch:release-1": "carried",
    "branch:release-2": "carried",
    "branch:release-3": "reverted",
    "branch:release-4": "partial",
    "branch:control": "absent",
    "tag:v1": "absent",
}
assert got == want, (got, want)
rel = sorted(c["relation"] for c in t["carriers"])
assert rel.count("equivalent") == 2 and "contains" in rel and "reverts" in rel and "similar" in rel, rel
assert [h for h in t["heads"] if h["label"] == "branch:main"][0]["by_ancestry"]
print("change-trace demo: all presences matched")
PY
