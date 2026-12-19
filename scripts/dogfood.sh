#!/usr/bin/env bash
# Reproducible local checkpoint; all writes are inside a fresh temp directory.
set -euo pipefail
binary="$(python3 -c 'import pathlib,sys;print(pathlib.Path(sys.argv[1]).resolve(strict=True))' "${1:-target/debug/ravel}")"
home="$(mktemp -d)"
pid=""
cleanup() {
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
    rm -rf -- "$home"
}
trap cleanup EXIT
mkdir "$home/app" "$home/assets" "$home/project"
json_path() {
    python3 -c 'import json,sys;value=json.load(sys.stdin)
for name in sys.argv[1].split("."): value=value[int(name)] if isinstance(value,list) else value[name]
print(value)' "$1"
}
app="$home/app"
assets="$home/assets"
project="$home/project"
pool="$home/pool"

"$binary" pool init "$pool" >/dev/null
"$binary" --at "$app" init --pool "$pool" >/dev/null
"$binary" --at "$assets" init --pool "$pool" >/dev/null
printf '%s\n' 'shared immutable content' > "$app/common"
cp "$app/common" "$assets/common"
printf '%s\n' '<h1>Ravel verified site</h1>' > "$app/page"
printf '%s\n' '<p>exact assets revision</p>' > "$assets/footer"
cat > "$app/pipeline.toml" <<'TOML'
schema=1
name='dogfood'
[[tasks]]
name='page'
argv=['/bin/sh','-c','cat app/page assets/footer > index.html']
outputs=['index.html']
[[tasks]]
name='footer'
needs=['page']
argv=['/bin/sh','-c','cp assets/footer index.html']
outputs=['index.html']
TOML
"$binary" --at "$app" add common page pipeline.toml >/dev/null
"$binary" --at "$assets" add common footer >/dev/null
"$binary" --at "$app" commit -m 'Publish source' --author-name 'Example User' --author-email 'example@example.test' >/dev/null
"$binary" --at "$assets" commit -m 'Publish assets' --author-name 'Example User' --author-email 'example@example.test' >/dev/null
test "$("$binary" --json --at "$app" query 'ancestors(@)' | json_path query.total)" = 1
app_base="$("$binary" --json --at "$app" show @ | json_path id)"

"$binary" --at "$project" project init dogfood >/dev/null
"$binary" --at "$project" project component add app --repo "$app" --mount app >/dev/null
"$binary" --at "$project" project component add assets --repo "$assets" --mount assets >/dev/null
pipeline="$("$binary" --json --at "$app" pipeline validate pipeline.toml | json_path pipeline)"
manifest="$("$binary" --json --at "$project" project manifest | json_path manifest_id)"
{
    printf 'required_pipeline = "%s"\n' "$pipeline"
    "$binary" --at "$project" project manifest
} >"$home/project.toml"
"$binary" --at "$project" project apply "$home/project.toml" --expect "$manifest" >/dev/null
proposal_run() {
    "$binary" --json --at "$project" pipeline run pipeline.toml --proposal "$1" --component app --trusted-host | json_path run.id
}
initial="$("$binary" --json --at "$project" project snapshot prepare | json_path intent.operation)"
initial_run="$(proposal_run "$initial")"
"$binary" --at "$project" project snapshot attest "$initial" --run "$initial_run" >/dev/null
baseline="$("$binary" --json --at "$project" project snapshot resume "$initial" | json_path snapshot.id)"
"$binary" --at "$project" project bundle-refs --into "$home/base.ravel" >/dev/null

"$binary" --at "$app" change create update --description 'Update application page' >/dev/null
"$binary" --at "$assets" change create update --description 'Update shared footer' >/dev/null
printf '%s\n' '<h1>Ravel verified update</h1>' >"$app/page"
printf '%s\n' '<p>coordinated assets revision</p>' >"$assets/footer"
"$binary" --at "$app" change revise update --path page -m 'Update page' --author-name 'Example User' --author-email 'example@example.test' >/dev/null
"$binary" --at "$assets" change revise update --path footer -m 'Update footer' --author-name 'Example User' --author-email 'example@example.test' >/dev/null
"$binary" --at "$project" project change-set create coordinated --description 'Exact app and assets revisions' --base "$baseline" --select app=update --select assets=update >/dev/null
test "$("$binary" --json --at "$project" project change-set diff coordinated | json_path review.paths)" = 2

draft_impact="$("$binary" --json --at "$project" project change-set impact coordinated pipeline.toml --component app)"
test "$(json_path impact.baseline <<<"$draft_impact")" = "$baseline"
test "$(json_path executed <<<"$draft_impact")" = False
proposal="$("$binary" --json --at "$project" project change-set prepare coordinated | json_path change_set.operation)"
impact="$("$binary" --json --at "$project" pipeline impact pipeline.toml --proposal "$proposal" --component app)"
test "$(json_path impact.target <<<"$impact")" = "$(json_path impact.target <<<"$draft_impact")"
test "$(json_path executed <<<"$impact")" = False
printf '%s\n' '<h1>uncommitted working edit</h1>' > "$app/page"
"$binary" --at "$app" pack from-revision "$app_base" --compact --into "$home/app-archive.pack" >/dev/null
"$binary" pack verify "$home/app-archive.pack" >/dev/null
"$binary" --at "$app" git export --from "$app_base" --branch handoff --into "$home/handoff.git" >/dev/null
test "$("$binary" --json git check "$home/handoff.git" --branch handoff --scratch "$home" | json_path check.exact_ref_roundtrip)" = True
test "$("$binary" --json --at "$app" git compare "$home/handoff.git" --branch handoff --against "$app_base" --scratch "$home" | json_path compare.relation)" = equal
"$binary" git import "$home/handoff.git" --branch handoff --into "$home/handoff-native" >/dev/null
"$binary" --at "$home/handoff-native" verify --deep >/dev/null
blame="$("$binary" --json --at "$home/handoff-native" blame page)"
test "$(json_path blame.complete <<<"$blame")" = True
test "$(json_path blame.lines.0.origin.line <<<"$blame")" = 1
"$binary" --at "$home/handoff-native" materialize --into "$home/handoff-files" >/dev/null
printf '%s\n' '<h1>Ravel verified site</h1>' >"$home/original-page"
cmp "$home/original-page" "$home/handoff-files/page"
cmp "$app/pipeline.toml" "$home/handoff-files/pipeline.toml"
"$binary" --at "$app" remote init "$home/handoff-remote" >/dev/null
"$binary" --at "$app" remote push "$home/handoff-remote" --from "$app_base" >/dev/null
"$binary" --at "$app" remote clone "$home/handoff-remote" --into "$home/remote-clone" >/dev/null
"$binary" --at "$home/remote-clone" verify --deep >/dev/null
cmp "$home/original-page" "$home/remote-clone/page"
mkdir "$home/isolated-ci"
"$binary" --at "$home/isolated-ci" init >/dev/null
cat >"$home/isolated-ci/dag.toml" <<'DAG'
schema=1
name='local-dag'
isolated_jobs=2
[[tasks]]
name='alpha'
argv=['/bin/sh','-c','cat seed > alpha.txt']
inputs=['seed']
outputs=['alpha.txt']
deterministic_host_cache=true
[[tasks]]
name='beta'
argv=['/bin/sh','-c','printf beta > beta.txt']
outputs=['beta.txt']
[[tasks]]
name='join'
needs=['alpha','beta']
argv=['/bin/sh','-c','cat alpha.txt beta.txt > combined.txt']
outputs=['combined.txt']
DAG
printf alpha >"$home/isolated-ci/seed"
"$binary" --at "$home/isolated-ci" add dag.toml seed >/dev/null
"$binary" --at "$home/isolated-ci" commit -m 'Exact isolated DAG' --author-name 'Example User' --author-email 'example@example.test' >/dev/null
dag_run="$("$binary" --json --at "$home/isolated-ci" pipeline run dag.toml --trusted-host | json_path run.id)"
joined="$("$binary" --json --at "$home/isolated-ci" pipeline artifacts "$dag_run" | json_path artifacts.2.artifact.id)"
"$binary" --at "$home/isolated-ci" pipeline export-artifact "$joined" --into "$home/combined-artifact" >/dev/null
test "$(cat "$home/combined-artifact/combined.txt")" = alphabeta
dag_producer="$("$binary" --json --at "$home/isolated-ci" pipeline run dag.toml --trusted-host --host-cache-scope dogfood-local | json_path run.id)"
dag_cached="$("$binary" --json --at "$home/isolated-ci" pipeline run dag.toml --trusted-host --host-cache-scope dogfood-local)"
test "$(json_path run.full_coverage <<<"$dag_cached")" = False
test "$(json_path run.task_replays.0.task <<<"$dag_cached")" = alpha
test "$(json_path run.task_replays.0.producer <<<"$dag_cached")" = "$dag_producer"
dag_replayed="$(json_path run.id <<<"$dag_cached")"
test "$("$binary" --json --at "$home/isolated-ci" pipeline artifacts "$dag_replayed" | json_path artifacts.2.artifact.id)" = "$joined"

if "$binary" --at "$project" project snapshot resume "$proposal" >"$home/refusal" 2>&1; then
    printf '%s\n' 'Protected publication unexpectedly accepted a proposal without evidence.' >&2
    exit 1
fi
grep -F 'attest the Run before publishing' "$home/refusal" >/dev/null
if "$binary" --at "$project" project snapshot attest "$proposal" --run "$initial_run" >"$home/refusal" 2>&1; then
    printf '%s\n' 'Protected publication unexpectedly accepted the earlier successful Run.' >&2
    exit 1
fi
grep -F 'for this exact Snapshot' "$home/refusal" >/dev/null
test "$("$binary" --json --at "$project" project snapshot show | json_path snapshot.id)" = "$baseline"
run="$(proposal_run "$proposal")"
"$binary" --at "$project" project snapshot attest "$proposal" --run "$run" >/dev/null
snapshot="$("$binary" --json --at "$project" project snapshot resume "$proposal" | json_path snapshot.id)"
test "$("$binary" --json --at "$project" project change-set show coordinated | json_path change_set.published)" = "$snapshot"
test "$snapshot" != "$baseline"
published_diff="$("$binary" --json --at "$project" project snapshot diff "$baseline" "$snapshot" --patch)"
test "$(json_path diff.to <<<"$published_diff")" = "$snapshot"
test "$(json_path diff.paths.0.path <<<"$published_diff")" = 'app/page'
test "$(json_path diff.paths.1.path <<<"$published_diff")" = 'assets/footer'
published_blame="$("$binary" --json --at "$project" project snapshot blame app/page --from "$snapshot")"
test "$(json_path blame.complete <<<"$published_blame")" = True
test "$(json_path blame.lines.0.origin.snapshot <<<"$published_blame")" = "$snapshot"


test "$("$binary" --json --at "$app" query 'ancestors(@)' | json_path query.total)" = 1

watch_run() {
    "$binary" --json --at "$project" pipeline watch pipeline.toml --component app --pipeline "$pipeline" --trusted-host --once
}
watch_receipt="$(watch_run)"
watched="$(json_path watch.receipt.id <<<"$watch_receipt")"
test "$(json_path watch.receipt.history <<<"$watch_receipt")" = "$snapshot"
test "$(json_path watch.existing_receipt <<<"$watch_receipt")" = False
repeat="$(watch_run)"
test "$(json_path watch.receipt.id <<<"$repeat")" = "$watched"
test "$(json_path watch.existing_receipt <<<"$repeat")" = True

port="$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')"
"$binary" --at "$project" deploy --project init sample --port "$port" >/dev/null
generation="$("$binary" --json --at "$project" deploy --project promote sample --run "$run" --task page | json_path generation.id)"
"$binary" --at "$project" deploy --project serve sample --requests 1 >"$home/supervisor.log" 2>&1 &
pid=$!
observed=""
for _ in {1..60}; do
    observed="$("$binary" --json --at "$project" deploy --project status sample | json_path deployment.serving)"
    [[ "$observed" == "$generation" ]] && break
    sleep .05
done
if [[ "$observed" != "$generation" ]]; then
    cat "$home/supervisor.log"
    exit 1
fi
curl -fsS --noproxy '*' --max-time 5 "http://127.0.0.1:$port/" >"$home/served"
wait "$pid"
pid=""
printf '%s\n' '<h1>Ravel verified update</h1>' '<p>coordinated assets revision</p>' >"$home/expected"
cmp "$home/expected" "$home/served"

cat > "$home/release.toml" <<'TOML'
schema=1
migration='none'
[[services]]
name='site'
task='page'
[[services]]
name='footer'
task='footer'
requires=['site']
TOML
test "$("$binary" --json --at "$project" project release-plan "$home/release.toml" --snapshot "$snapshot" --run "$run" | json_path plan.evidence.snapshot)" = "$snapshot"
port="$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')"
"$binary" --at "$project" project rollout init release --port "$port" >/dev/null
coherent="$("$binary" --json --at "$project" project rollout promote release "$home/release.toml" --snapshot "$snapshot" --run "$run" | json_path generation.id)"
"$binary" --at "$project" project rollout serve release --requests 2 >"$home/rollout.log" 2>&1 &
pid=$!
observed=""
for _ in {1..60}; do
    observed="$("$binary" --json --at "$project" project rollout status release | json_path rollout.serving)"
    [[ "$observed" == "$coherent" ]] && break
    sleep .05
done
if [[ "$observed" != "$coherent" ]]; then
    cat "$home/rollout.log"
    exit 1
fi
curl -fsS --noproxy '*' --max-time 5 "http://127.0.0.1:$port/site/index.html" >"$home/rollout-site"
curl -fsS --noproxy '*' --max-time 5 "http://127.0.0.1:$port/footer/index.html" >"$home/rollout-footer"
wait "$pid"
pid=""
cmp "$home/expected" "$home/rollout-site"
cmp "$assets/footer" "$home/rollout-footer"


"$binary" --at "$project" project snapshot fork old --from "$baseline" >/dev/null
"$binary" --at "$project" remote init "$home/project-remote" >/dev/null
project_id="$("$binary" --json --at "$project" remote project-push "$home/project-remote" --from "$baseline" | json_path project_transfer.project)"
remote_project_update="$("$binary" --json --at "$project" remote project-push "$home/project-remote" --from "$snapshot" --expect "$baseline")"
test "$(json_path project_transfer.snapshot <<<"$remote_project_update")" = "$snapshot"
test "$(json_path project_transfer.object_transfer.verified_reused_records <<<"$remote_project_update")" -gt 0
test "$(json_path project_transfer.object_transfer.copied_records <<<"$remote_project_update")" -gt 0
if "$binary" --at "$project" remote project-push "$home/project-remote" --from "$baseline" --expect "$snapshot" >"$home/refusal" 2>&1; then
    printf '%s\n' 'Project remote unexpectedly accepted a non-fast-forward.' >&2
    exit 1
fi
test "$("$binary" --json remote project-refs "$home/project-remote" --project "$project_id" | json_path project_refs.0.snapshot)" = "$snapshot"
case "$(uname -s)" in
    Linux|Darwin)
        "$binary" --at "$project" project workspace provision review --from "$snapshot" --into "$home/local-review" >/dev/null
        cat "$home/local-review/app/page" "$home/local-review/assets/footer" >"$home/review-bytes"
        cmp "$home/expected" "$home/review-bytes"
        printf '%s\n' 'isolated review edit' >"$home/local-review/app/page"
        review_status="$("$binary" --json --at "$project" project workspace status review)"
        [[ "$(json_path components.0.checkout <<<"$review_status")" == */local-review/app ]]
        test "$(json_path components.0.paths.0.path <<<"$review_status")" = page
        "$binary" --at "$home/local-review/app" add page >/dev/null
        "$binary" --at "$home/local-review/app" commit -m 'Independent review change' --author-name 'Example User' --author-email 'example@example.test' >/dev/null
        isolated_intent="$("$binary" --json --at "$project" project workspace propose review --expect "$snapshot")"
        test "$(json_path intent.expected <<<"$isolated_intent")" = "$snapshot"
        test "$(json_path intent.phase <<<"$isolated_intent")" = prepared
        isolated_operation="$(json_path intent.operation <<<"$isolated_intent")"
        if "$binary" --at "$project" project snapshot resume "$isolated_operation" >"$home/refusal" 2>&1; then
            printf '%s\n' 'Isolated workspace proposal bypassed required CI evidence.' >&2
            exit 1
        fi
        "$binary" --at "$project" project snapshot abort "$isolated_operation" >/dev/null
        ;;
esac
"$binary" --at "$project" project bundle-delta-live "$home/base.ravel" --into "$home/target.delta" >/dev/null
test ! -e "$home/target.ravel"
"$binary" --at "$project" project bundle-refs --into "$home/target.ravel" >/dev/null
mv "$home/target.ravel" "$home/target-away"
mv "$app" "$home/source-away"
mv "$assets" "$home/assets-away"
"$binary" remote project-clone "$home/project-remote" --project "$project_id" --into "$home/project-clone" --reference imported >/dev/null
test "$("$binary" --json --at "$home/project-clone" project doctor --all-refs --deep | json_path verification.refs.imported)" = "$snapshot"
"$binary" project expand-bundle "$home/base.ravel" "$home/target.delta" --into "$home/reconstructed.ravel" >/dev/null
cmp "$home/target-away" "$home/reconstructed.ravel"
"$binary" project verify-bundle-refs "$home/target.delta" --base "$home/base.ravel" --scratch "$home" >/dev/null
"$binary" project restore-refs "$home/target.delta" --base "$home/base.ravel" --into "$home/restore" >/dev/null
verified="$("$binary" --json --at "$home/restore" project doctor --all-refs --deep)"
test "$(json_path verification.refs.main <<<"$verified")" = "$snapshot"
test "$(json_path verification.refs.old <<<"$verified")" = "$baseline"
"$binary" --at "$home/restore" project workspace create restored --from main >/dev/null
"$binary" --at "$home/restore" project workspace materialize restored --into "$home/files" >/dev/null
cat "$home/files/app/page" "$home/files/assets/footer" >"$home/recovered"
cmp "$home/expected" "$home/recovered"
printf 'Verified Project %s: protected Run %s, watched Run %s, static generation %s, coherent rollout %s, exact thin-backup restore.\n' "$snapshot" "$run" "$watched" "$generation" "$coherent"
