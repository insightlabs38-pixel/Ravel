#!/usr/bin/env bash
# Execute the CI manual's exact checked-in TOML and verify its artifacts.
set -euo pipefail
bin=$(realpath "${1:?pass a Ravel executable}")
manual=$(realpath "${2:-$(dirname "$0")/../docs/guides/ci.md}")
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
cd "$tmp"
python3 - "$manual" <<'PY'
from pathlib import Path
import re
import sys
text = Path(sys.argv[1]).read_text()
snippets = re.findall(r"```toml\n(.*?)\n```", text, re.S)
assert len(snippets) == 3
Path("pipeline.toml").write_text(snippets[0] + "\n")
Path("assembly.toml").write_text(snippets[1] + "\n")
Path("portable.toml").write_text(snippets[2] + "\n")
PY
printf '# Exact manual CI example\n' > README.md
"$bin" init
"$bin" add README.md pipeline.toml assembly.toml portable.toml
"$bin" commit -m "Check manual fixtures" --author-name Demo --author-email demo@example.test
"$bin" pipeline validate pipeline.toml --from main
"$bin" pipeline validate assembly.toml --from main
"$bin" pipeline validate portable.toml --from main
artifact() {
    local config="$1" task="$2" run
    run=$("$bin" --json pipeline run "$config" --from main --trusted-host |
        python3 -c 'import json,sys; r=json.load(sys.stdin)["run"]; assert r["state"]=="succeeded" and r["full_coverage"]; print(r["id"])')
    "$bin" --json pipeline artifacts "$run" |
        python3 -c 'import json,sys; print(next(a["artifact"]["id"] for a in json.load(sys.stdin)["artifacts"] if a["task"]==sys.argv[1]))' "$task"
}
selected=$(artifact pipeline.toml verify)
"$bin" pipeline export-artifact "$selected" --select verified.txt --into "$tmp/checked"
cmp README.md checked/verified.txt
joined=$(artifact assembly.toml assemble)
"$bin" pipeline export-artifact "$joined" --into "$tmp/assembled"
printf 'left\nright\n' > expected.txt
cmp expected.txt assembled/result.txt
portable=$(artifact portable.toml write)
"$bin" pipeline export-artifact "$portable" --into "$tmp/portable"
printf 'portable\r\n' > expected-portable.txt
cmp expected-portable.txt portable/result.txt
"$bin" pipeline artifact-pin release-report "$selected"
"$bin" pipeline backup-artifact-pins --pin release-report --into "$tmp/report-backup"
"$bin" pipeline verify-artifact-pin-backup "$tmp/report-backup"
printf 'Exact manual pipeline definitions, artifact bytes, and pin backup verified.\n'
