#!/usr/bin/env bash
# Exercise two independent repositories, a tracking clone and protected local CI.
set -euo pipefail
binary="$(realpath "${1:?usage: project-fetch-protected-dogfood.sh RAVEL [OLD_RAVEL]}")"
old="${2:-}"
root="$(mktemp -d)"
trap 'rm -rf -- "$root"' EXIT
mkdir "$root"/{app,lib,source}
r() { local at="$1"; shift; "$binary" --json --at "$root/$at" "$@"; }
j() { python3 -c 'import json,sys; x=json.load(sys.stdin)
for key in sys.argv[1].split("."): x=x[int(key)] if isinstance(x,list) else x[key]
print(x)' "$1"; }
commit() { r "$1" add "$2" >/dev/null; r "$1" commit -m "$3" --author-name Fixture --author-email fixture@example.test >/dev/null; }
publish() {
  local at="$1" op="$2" run
  run="$(r "$at" pipeline run pipeline.toml --proposal "$op" --component app --trusted-host | j run.id)"
  r "$at" project snapshot attest "$op" --run "$run" >/dev/null
  r "$at" project snapshot resume "$op" | j snapshot.id
}
for name in app lib; do r "$name" init >/dev/null; done
cat >"$root/app/pipeline.toml" <<'TOML'
schema=1
name='tracked-compose'
[[tasks]]
name='compose'
argv=['/bin/sh','-c','cat app/app lib/lib > proof']
outputs=['proof']
TOML
printf '%s' 'app base' >"$root/app/app"
printf '%s' 'lib base' >"$root/lib/lib"
commit app pipeline.toml 'Pin required CI'
commit app app 'Initial app'
commit lib lib 'Initial library'
r source project init fetch-proof >/dev/null
r source project component add app --repo "$root/app" --mount app >/dev/null
r source project component add lib --repo "$root/lib" --mount lib >/dev/null
pipeline="$(r app pipeline validate pipeline.toml | j pipeline)"
manifest="$(r source project manifest | j manifest_id)"
{ printf 'required_pipeline = "%s"\n' "$pipeline"; "$binary" --at "$root/source" project manifest; } >"$root/project.toml"
r source project apply "$root/project.toml" --expect "$manifest" >/dev/null
project="$(r source project show | j project.id)"
base_op="$(r source project snapshot prepare | j intent.operation)"
base="$(publish source "$base_op")"
r source remote init "$root/bank" >/dev/null
r source remote project-push "$root/bank" >/dev/null
r source remote project-clone "$root/bank" --project "$project" --expect-snapshot "$base" --into "$root/consumer" >/dev/null
for name in app lib; do printf '%s' "$name changed" >"$root/$name/$name"; commit "$name" "$name" 'Change retained input'; done
upstream_op="$(r source project snapshot prepare --expect "$base" --pin app=@ --pin lib=@ | j intent.operation)"
upstream="$(publish source "$upstream_op")"
r source remote project-push "$root/bank" --expect "$base" >/dev/null
r consumer remote project-fetch "$root/bank" --into peer --expect-snapshot "$upstream" >"$root/fetch.json"
test "$(j project_fetch.repositories <"$root/fetch.json")" = 2
test "$(r consumer project snapshot show tracking:peer | j snapshot.id)" = "$upstream"
test "$(r consumer project snapshot show main | j snapshot.id)" = "$base"
test "$(r consumer project snapshot tracking | j tracking.0.snapshot)" = "$upstream"
if [[ -n "$old" ]]; then
  if "$old" --at "$root/consumer" project snapshot refs >"$root/old" 2>&1; then exit 1; fi
  grep -q 'unknown Project database version' "$root/old"
fi
if r consumer project snapshot fork unvalidated --from tracking:peer >"$root/refusal" 2>&1; then exit 1; fi
grep -q 'prepare-tracking' "$root/refusal"
mv "$root/bank" "$root/bank-offline"
mv "$root/app" "$root/app-offline"
mv "$root/lib" "$root/lib-offline"
reconcile="$(r consumer project snapshot prepare-tracking peer --expect "$base" --expect-incoming "$upstream")"
test "$(j intent.snapshot.id <<<"$reconcile")" = "$upstream"
local_op="$(j intent.operation <<<"$reconcile")"
test "$local_op" != "$upstream_op"
if r consumer project snapshot resume "$local_op" >"$root/refusal" 2>&1; then exit 1; fi
grep -Eqi 'validation|attest|required pipeline' "$root/refusal"
test "$(r consumer project snapshot show main | j snapshot.id)" = "$base"
test "$(publish consumer "$local_op")" = "$upstream"
test "$(r consumer project snapshot show main | j snapshot.id)" = "$upstream"
r consumer project doctor main --deep >/dev/null
cat "$root/fetch.json"
printf '{"exact_local_attestation_required":true,"offline_protected_fast_forward":true,"source_runs_not_imported":true}\n'

# Two rounds of upstream app edits must not replace a locally committed
# library. The second round needs the previously accepted upstream base.
for name in bank app lib; do mv "$root/$name-offline" "$root/$name"; done
bound_lib="$(r consumer project component list | python3 -c 'import json,sys
print(next(row["local_root"] for row in json.load(sys.stdin)["components"] if row["component"]["name"] == "lib"))')"
received_lib="$(r lib show @ | j id)"
"$binary" --at "$bound_lib" branch local-work --from "commit:$received_lib" >/dev/null
"$binary" --at "$bound_lib" switch local-work >/dev/null
printf '%s' 'retained local library' >"$bound_lib/lib"
"$binary" --at "$bound_lib" add lib >/dev/null
"$binary" --at "$bound_lib" commit -m 'Independent library edit' --author-name Fixture --author-email fixture@example.test >/dev/null
local_lib="$("$binary" --json --at "$bound_lib" show @ | j id)"
local_begin="$(r consumer project snapshot prepare --expect "$upstream" --pin "lib=commit:$local_lib" | j intent.operation)"
local="$(publish consumer "$local_begin")"
head="$upstream"
for round in 1 2; do
  printf '%s' "upstream application $round" >"$root/app/app"
  commit app app "Independent app update $round"
  remote_op="$(r source project snapshot prepare --expect "$head" --pin app=@ | j intent.operation)"
  remote_next="$(publish source "$remote_op")"
  r source remote project-push "$root/bank" --expect "$head" >/dev/null
  r consumer remote project-fetch "$root/bank" --into peer --expect-snapshot "$remote_next" --expect-tracking "$head" >/dev/null
  preview="$(r consumer project snapshot plan-tracking peer --expect "$local" --expect-incoming "$remote_next")"
  test "$(j reconciliation.conflicts <<<"$preview")" = 0
  test "$(j reconciliation.incoming_changes <<<"$preview")" = 1
  test "$(j reconciliation.comparison_base <<<"$preview")" = "$head"
  test "$(r consumer project snapshot show main | j snapshot.id)" = "$local"
  op="$(r consumer project snapshot prepare-tracking peer --expect "$local" --expect-incoming "$remote_next" | j intent.operation)"
  local="$(publish consumer "$op")"
  test "$local" != "$remote_next"
  test "$("$binary" --json --at "$bound_lib" show @ | j id)" = "$local_lib"
  test "$(cat "$bound_lib/lib")" = 'retained local library'
  head="$remote_next"
done

# Both sides change the same component. Show all pins, refuse to prepare,
# and leave the published local Project and component histories untouched.
printf '%s' 'conflicting upstream library' >"$root/lib/lib"
commit lib lib 'Conflicting library update'
remote_op="$(r source project snapshot prepare --expect "$head" --pin lib=@ | j intent.operation)"
remote_next="$(publish source "$remote_op")"
r source remote project-push "$root/bank" --expect "$head" >/dev/null
r consumer remote project-fetch "$root/bank" --into peer --expect-snapshot "$remote_next" --expect-tracking "$head" >/dev/null
preview="$(r consumer project snapshot plan-tracking peer --expect "$local" --expect-incoming "$remote_next")"
test "$(j reconciliation.conflicts <<<"$preview")" = 1
test "$(j reconciliation.comparison_base <<<"$preview")" = "$head"
before="$(r consumer project snapshot pending)"
if r consumer project snapshot prepare-tracking peer --expect "$local" --expect-incoming "$remote_next" >"$root/conflict" 2>&1; then exit 1; fi
grep -q 'component pins conflict' "$root/conflict"
test "$(r consumer project snapshot pending)" = "$before"
test "$(r consumer project snapshot show main | j snapshot.id)" = "$local"
r consumer project doctor main --deep >/dev/null
printf '{"repeat_reconciliation_retained_local_commit":true,"conflicting_pin_created_no_proposal":true}\n'
