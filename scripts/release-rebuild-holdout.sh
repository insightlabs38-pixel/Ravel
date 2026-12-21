#!/usr/bin/env bash
# Build actual QOI code in a two-repository Project, then remove its original checkout.
set -euo pipefail
test "$#" -eq 5 || { echo 'Usage: release-rebuild-holdout.sh RAVEL RAVEL_GIT RAVEL_PIN QOI_GIT QOI_PIN' >&2; exit 2; }
bin=$(realpath "$1")
engine=$(realpath "$2")
engine_pin=$(git -C "$engine" rev-parse "$3^{commit}")
companion=$(realpath "$4")
companion_pin=$(git -C "$companion" rev-parse "$5^{commit}")
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
r() { local context="$1"; shift; "$bin" --json --at "$d/$context" "$@"; }
j() { python3 -c 'import json,sys
row=json.load(sys.stdin)
for key in sys.argv[1].split("."): row=row[key]
print(row)' "$1"; }
for arm in equal varied selective; do
    mkdir "$d"/{engine,companion,project}
    mkdir -p "$d/engine/config/build"
    git -C "$engine" show "$engine_pin:Cargo.toml" >"$d/engine/Cargo.toml"
    git -C "$companion" show "$companion_pin:qoi.h" >"$d/companion/qoi.h"
    cat >"$d/engine/codec.c" <<'C'
#define QOI_IMPLEMENTATION
#include "qoi.h"
#include <stdio.h>
#include <string.h>
int main(void) {
    unsigned char pixels[32 * 32 * 3];
    for (size_t i = 0; i < sizeof pixels; i++) pixels[i] = (unsigned char)(i / 7);
    qoi_desc shape = {32, 32, 3, 0}, returned = {0};
    int bytes = 0;
    void *encoded = qoi_encode(pixels, &shape, &bytes);
    if (!encoded) return 1;
    void *decoded = qoi_decode(encoded, bytes, &returned, 3);
    int ok = decoded && returned.width == 32 && returned.height == 32
        && memcmp(decoded, pixels, sizeof pixels) == 0;
    free(decoded);
    free(encoded);
    if (!ok) return 2;
    printf("<p>QOI encoded %zu bytes as %d bytes and returned exact RGB.</p>\n", sizeof pixels, bytes);
    return 0;
}
C
    variant='printf stable > index.html'
    policy=''
    needs=''
    gate=''
    prefix=''
    projected=''
    if [[ "$arm" == varied ]]; then variant='pwd > index.html'; fi
    if [[ "$arm" == selective ]]; then
        policy='isolated_jobs=2'
        needs="needs=['prepare']"
        projected="inputs=['engine/Cargo.toml','engine/codec.c','companion/qoi.h']
deterministic_host_cache=true"
        prefix='test -s checked-input && '
        gate="[[tasks]]
name='prepare'
argv=['/bin/sh','-ec','test -s engine/Cargo.toml && printf exact > checked-input']
inputs=['engine/Cargo.toml']
outputs=['checked-input']
deterministic_host_cache=true"
        external="$d/recoverable-host-tool"
        printf '#!/bin/sh\nprintf independent > index.html\n' >"$external"
        chmod 700 "$external"
        variant="$external"
    fi
    cat >"$d/engine/config/build/exact.toml" <<TOML
schema=1
name='historical-build'
$policy
$gate
[[tasks]]
name='already-built'
$needs
$projected
argv=['/bin/sh','-ec','${prefix}test -s engine/Cargo.toml && cc -std=c11 -O2 -I companion engine/codec.c -o qoi-roundtrip && ./qoi-roundtrip > index.html']
outputs=['index.html','qoi-roundtrip']
[[tasks]]
name='environment'
argv=['/bin/sh','-ec','$variant']
outputs=['index.html']
TOML
    cat >"$d/routes.toml" <<'TOML'
schema=1
migration='none'
[[services]]
name='codec'
task='already-built'
[[services]]
name='environment'
task='environment'
TOML
    r engine init >/dev/null
    { printf '# Identical task graph, different tracked Blob.\n'; cat "$d/engine/config/build/exact.toml"; } >"$d/engine/aaa-decoy.toml"
    r engine add Cargo.toml codec.c config/build/exact.toml aaa-decoy.toml >/dev/null
    r companion init >/dev/null
    r companion add qoi.h >/dev/null
    if [[ "$arm" == selective && -n "${RAVEL_REBUILD_UNSELECTED_ASSET:-}" ]]; then
        cp "$RAVEL_REBUILD_UNSELECTED_ASSET" "$d/companion/unselected.bin"
        r companion add unselected.bin >/dev/null
    fi
    if [[ "$arm" == varied ]]; then
        cp "$d/engine/config/build/exact.toml" "$d/companion/mirror-config.txt"
        r companion add mirror-config.txt >/dev/null
    fi
    for repo in engine companion; do
        r "$repo" commit -m "Pinned historical $repo" --author-name Fixture --author-email fixture@example.test >/dev/null
    done
    r project project init release-rebuild >/dev/null
    r project project component add engine --repo "$d/engine" --mount engine >/dev/null
    r project project component add companion --repo "$d/companion" --mount companion >/dev/null
    snapshot=$(r project project snapshot create | j snapshot.id)
    run=$(r project pipeline run config/build/exact.toml --snapshot "$snapshot" --component engine --trusted-host | j run.id)
    r project project rollout init local --port 27548 >/dev/null
    r project project rollout promote local "$d/routes.toml" --snapshot "$snapshot" --run "$run" >/dev/null
    generation=$(r project project rollout status local | j rollout.desired)
    archive=$(r project project rollout export-generation local --generation "$generation" --body-bank --into "$d/archive" | j release_archive.id)
    for repo in engine companion project; do mv "$d/$repo" "$d/$arm-$repo-offline"; done
    scope=()
    if [[ "$arm" == selective ]]; then
        mv "$external" "$external-offline"
        "$bin" --json project rebuild-release-archive "$d/archive" --expect "$archive" --trusted-host >"$d/full.json"
        jq -e '.archive_rebuild.matches == false and .archive_rebuild.rebuilt.state == "failed" and (.archive_rebuild | has("source_projection") | not)' "$d/full.json" >/dev/null
        scope=(--service codec)
        if "$bin" --json project rebuild-release-archive "$d/archive" --expect "$archive" --plan --service missing >/dev/null 2>&1; then exit 1; fi
        if "$bin" --json project rebuild-release-archive "$d/archive" --expect "$archive" --plan --service codec --service codec >/dev/null 2>&1; then exit 1; fi
    fi
    "$bin" --json project rebuild-release-archive "$d/archive" --expect "$archive" --plan "${scope[@]}" >"$d/plan.json"
    "$bin" --json project rebuild-release-archive "$d/archive" --expect "$archive" --trusted-host "${scope[@]}" >"$d/proof.json"
    if [[ "${RAVEL_REBUILD_CHECK_SOURCE_CAPSULE:-0}" == 1 ]]; then
        capsule="$d/capsule-$arm"
        mkdir "$capsule"
        for name in REPRODUCTION.json source.rvp; do ln "$d/archive/$name" "$capsule/$name"; done
        if "$bin" --json project verify-release-archive "$capsule" --expect "$archive" >/dev/null 2>&1; then exit 1; fi
        "$bin" --json project rebuild-release-archive "$capsule" --expect "$archive" \
            --source-only --trusted-host "${scope[@]}" >"$d/source-only-$arm.json"
        jq -e --slurpfile full "$d/proof.json" '
            .archive_rebuild as $proof | $full[0].archive_rebuild as $baseline
            | ($proof.archived_outputs == "manifest_only") and
              ($proof.matches == $baseline.matches) and
              ($proof.archive == $baseline.archive) and
              ($proof.location == $baseline.location) and
              ($proof.selected_services == $baseline.selected_services) and
              (def comparable: map(del(.rebuilt_artifact,
                 .output_comparison.files[]?.after));
                 ($proof.services | comparable) == ($baseline.services | comparable)) and
              ($proof.publication_eligible | not)
        ' "$d/source-only-$arm.json" >/dev/null
    fi
    python3 - "$d/proof.json" "$arm" "$engine_pin" "$companion_pin" "$d/plan.json" <<'PY'
import json, os, sys
from pathlib import Path
report = json.loads(Path(sys.argv[1]).read_text())["archive_rebuild"]
arm = sys.argv[2]
plan = json.loads(Path(sys.argv[5]).read_text())["archive_rebuild_plan"]
assert plan["archive"] == report["archive"]
assert plan["location"] == report["location"]
assert plan["location"]["selection"] == "discovered_by_exact_config_blob"
assert (plan["location"]["component"], plan["location"]["path"]) == (
    ("companion", "mirror-config.txt") if arm == "varied" else ("engine", "config/build/exact.toml")
)
assert plan["provider"] == "trusted_host" and not plan["publication_eligible"] and "rebuilt" not in plan
services = {service["service"]: service["matches"] for service in report["services"]}
assert report["rebuilt"]["state"] == "succeeded"
assert not report["publication_eligible"] and not report["rebuilt"]["full_coverage"]
assert report["rebuilt"]["id"] != report["archive"]["run"]
if arm == "selective":
    assert services == {"codec": True}
    projection = report["source_projection"]
    assert projection["declared_paths"] == ["companion/qoi.h", "engine/Cargo.toml", "engine/codec.c"]
    assert 0 < projection["source_bytes"] < 32768
    assert [task["task"] for task in plan["prerequisites"]] == ["prepare", "already-built"]
    assert plan["prerequisites"][1]["needs"] == ["prepare"]
    assert plan["selected_services"] == report["selected_services"] == ["codec"]
    attempts = {task["task"]: task["state"] for task in report["rebuilt"]["attempts"]}
    assert attempts == {"prepare": "succeeded", "already-built": "succeeded", "environment": "blocked"}
    assert report["rebuilt"]["impact"]["archived_task_selection"]["full"] is False
else:
    assert "source_projection" not in report
    assert services == {"codec": True, "environment": arm == "equal"}
assert report["matches"] == (arm != "varied")
details = {service["service"]: service["output_comparison"] for service in report["services"]}
assert details["codec"] == {"differences": 0, "omitted": 0, "files": []}
env = details.get("environment")
if arm != "selective":
    assert env["differences"] == (1 if arm == "varied" else 0) and env["omitted"] == 0
if arm == "varied":
    changed, = env["files"]
    assert (changed["path"], changed["change"]) == ("index.html", "content")
    assert changed["before"]["blob"] != changed["after"]["blob"]
    assert changed["before"]["mode"] == changed["after"]["mode"]
elif arm == "equal":
    assert not env["files"]
print(json.dumps({"arm": arm, "archive": report["archive"]["id"], "engine_commit": sys.argv[3],
                  "qoi_commit": sys.argv[4], "source_offline": True, "fresh_non_authoritative": True,
                  "archived_source_bytes": report["archive"]["source_bytes"],
                  "source_only_comparison_matched_full_proof": (
                      os.environ.get("RAVEL_REBUILD_CHECK_SOURCE_CAPSULE") == "1"),
                  "rebuilt_service_matches": services, "verified_config_location": plan["location"],
                  "unneeded_executable_offline": arm == "selective",
                  "captured_source_projection": report.get("source_projection"),
                  "unselected_asset_bytes": (
                      Path(os.environ["RAVEL_REBUILD_UNSELECTED_ASSET"]).stat().st_size
                      if arm == "selective" and os.environ.get("RAVEL_REBUILD_UNSELECTED_ASSET") else 0),
                  "output_comparison": details}, sort_keys=True))
PY
    mv "$d/archive" "$d/archive-$arm"
done
