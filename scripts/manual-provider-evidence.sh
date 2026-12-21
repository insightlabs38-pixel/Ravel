#!/usr/bin/env bash
# Exercise manual examples that require neither Docker nor an external service.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
binary=$(realpath "${1:?pass a full-feature Ravel executable}")
fixture=$(realpath "${2:-$root/docs/guides/development.md}")
"$root/scripts/manual-ci-artifacts.sh" "$binary"
bash "${3:-$root/scripts/project-static-session-dogfood.sh}" "$binary"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
cd "$tmp"
mkdir native
cd native
python3 - "$fixture" <<'PY'
from pathlib import Path
import re
import sys
s = Path(sys.argv[1]).read_text()
Path("dev.toml").write_text(re.search(r"```toml\n(.*?)\n```", s, re.S).group(1) + "\n")
PY
mkdir examples
printf '%s\n' 'exact source inputs' > examples/input.txt
"$binary" init
"$binary" add dev.toml examples/input.txt
"$binary" commit -m "Verify manual inputs" --author-name Demo --author-email demo@example.test
"$binary" dev validate dev.toml --revision @ --resource-budget 500:256
umask 077
"$binary" signature keygen --private ../owner.seed --public ../owner.pub
"$binary" signature sign-commit @ --private ../owner.seed --into ../commit.sig
"$binary" signature verify-commit @ --signature ../commit.sig --public ../owner.pub
