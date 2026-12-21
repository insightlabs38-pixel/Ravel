#!/usr/bin/env python3
"""Review 2,200 explicit paths on real independent Ravel and QOI histories."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("ravel", type=Path)
p.add_argument("engine_git", type=Path)
p.add_argument("engine_commit")
p.add_argument("codec_git", type=Path)
p.add_argument("codec_commit")
mode = p.add_mutually_exclusive_group()
mode.add_argument("--offline-handoff", action="store_true")
mode.add_argument("--history-pages", action="store_true")
mode.add_argument("--named-workspaces", action="store_true")
a = p.parse_args()
binary, engine, codec_git = (x.resolve(strict=True) for x in (a.ravel, a.engine_git, a.codec_git))


def call(at, *args, source=None, denied=False):
    out = subprocess.run(
        [binary, "--at", at, "--json", *args], input=source, capture_output=True, timeout=300
    )
    if denied:
        assert out.returncode, args
        return out.stderr.decode(errors="replace")
    if out.returncode:
        raise RuntimeError(f"{args}: {out.stderr.decode(errors='replace')}")
    return json.loads(out.stdout)


def commit(repo, label):
    call(repo, "add", "--recursive", "review-grid")
    return call(repo, "commit", "-m", label, "--author-name", "Fixture",
                "--author-email", "fixture@example.test")["commit"]


with tempfile.TemporaryDirectory(prefix="ravel-wide-review-") as folder:
    root = Path(folder)
    app, codec, project = (root / name for name in ("app", "codec", "project"))
    owners = (("app", "source/app", app, engine, a.engine_commit),
              ("codec", "source/codec", codec, codec_git, a.codec_commit))
    originals = {}
    paths = [f"review-grid/{n:04}.txt" for n in range(1101)]
    for name, _, repo, source, head in owners:
        call(root, "git", "import", source, "--from-commit", head, "--preserve-signed",
             "--compact-blobs", "--group-metadata", "--checkout", "--into", repo)
        (repo / "review-grid").mkdir()
        for n, path in enumerate(paths):
            (repo / path).write_text(f"{name} released record {n}\n", encoding="utf-8")
        if name == "app" and a.offline_handoff:
            (repo / "wide-handoff.toml").write_text(
                """schema=1
name='wide-manifest-handoff'
isolated_jobs=2
[[tasks]]
name='verify'
argv=['/bin/sh','-ec','cat source/app/review-grid/0000.txt source/codec/review-grid/0000.txt > result.txt']
inputs=['source/app/review-grid/0000.txt','source/codec/review-grid/0000.txt']
inputs_only=true
outputs=['result.txt']
""", encoding="utf-8"
            )
            call(repo, "add", "wide-handoff.toml")
        originals[name] = commit(repo, f"Seed literal {name} review paths")
    project.mkdir()
    call(project, "project", "init", "literal-independent-review")
    updated = {}
    selected = paths[:1100]
    expected = []
    all_changes = []
    for name, mount, repo, _, _ in owners:
        call(project, "project", "component", "add", name, "--repo", repo, "--mount", mount)
    old = call(project, "project", "snapshot", "create")["snapshot"]["id"]
    for i, (name, mount, repo, git_source, _) in enumerate(owners):
        changed = paths[i * 13:1100:37] + [paths[-1]]
        for path in changed:
            (repo / path).write_text(f"{name} updated record {path}\n", encoding="utf-8")
        updated[name] = commit(repo, f"Advance selected and omitted {name} paths")
        expected.extend(f"{mount}/{path}" for path in changed[:-1])
        all_changes.extend(f"{mount}/{path}" for path in changed)
        fmt = subprocess.check_output(["git", "-C", git_source, "rev-parse", "--show-object-format"],
                                      text=True).strip()
        exact_git = root / f"review-{name}.git"
        call(repo, "git", "export", "--from", "@", "--algorithm", fmt, "--packed", "--into", exact_git)
        names = subprocess.check_output(
            ["git", "-C", exact_git, "diff-tree", "--no-commit-id", "-r", "--name-only",
             "-z", "HEAD^", "HEAD"]
        ).split(b"\0")
        assert sorted(data.decode() for data in names if data) == sorted(changed)
        one_owner = ("\r\n".join(selected) + "\r\n").encode()
        own = call(repo, "diff", "--from", originals[name], "--to", updated[name], "--name-only",
                   "--paths-from", "-", "--paths-byte-budget", str(len(one_owner)), source=one_owner)
        assert own["paths"] == sorted(changed[:-1]) and own["payload_verified"] is False
    now = call(project, "project", "snapshot", "create", "--pin", "app=@", "--pin", "codec=@")["snapshot"]["id"]
    split = {name: [f"{mount}/{path}" for path in selected] for name, mount, *_ in owners}
    picked = split["app"] + split["codec"]
    assert len(picked) == 2200 and len(set(picked)) == 2200
    manifest = root / "work-review-paths.txt"
    literal = ("\r\n".join(picked) + "\r\n").encode()
    manifest.write_bytes(literal)
    common = ("project", "snapshot", "diff", old, now, "--name-only")
    denied = call(project, *common, "--paths-from", manifest, "--paths-byte-budget",
                  str(len(literal) - 1), denied=True)
    assert "path manifest exceeds --paths-byte-budget" in denied
    assert call(project, *common)["diff"]["paths"] == sorted(all_changes)
    response = call(project, *common, "--paths-from", manifest, "--paths-byte-budget",
                    str(len(literal)))["diff"]
    assert response["paths"] == sorted(expected) and response["payload_verified"] is False
    named_receipt = None
    if a.named_workspaces:
        workspace = ("project", "workspace")
        for name, pin in (("Early", old), ("Later", now)):
            call(project, *workspace, "create", name, "--from", pin)
        common_named = (*workspace, "compare", "early", "LATER", "--name-only")
        named = call(project, *common_named, "--paths-from", manifest)["workspace_diff"]
        assert named["from"]["name"] == "Early" and named["to"]["name"] == "Later"
        assert named["files"] is None and named["path_diff"] == response
        assert len(named["pins"]) == 2
        manifest_id = call(project, "project", "manifest")["manifest_id"]
        current = subprocess.check_output([binary, "--at", project, "project", "manifest"], text=True)
        assert current.count('mount = "source/app"') == 1
        changed_layout = root / "moved.toml"
        changed_layout.write_text(current.replace('mount = "source/app"', 'mount = "product/editor"'),
                                  encoding="utf-8")
        call(project, "project", "apply", changed_layout, "--expect", manifest_id)
        call(project, "project", "snapshot", "fork", "moved", "--from", now)
        moved = call(project, "project", "snapshot", "create", "--ref", "moved", "--expect", now)["snapshot"]["id"]
        call(project, *workspace, "create", "Moved", "--from", moved)
        new_mount = [f"product/editor/{path}" for path in selected]
        mounted = sorted(split["app"] + new_mount)
        moved_manifest = ("\n".join(mounted) + "\n").encode()
        named_receipt = {"selected_paths": len(picked), "both_changed_pins_retained": True,
                         "changed_paths": len(named["path_diff"]["paths"]), "moved": moved}
    history_receipt = None
    if a.history_pages:
        history = ("project", "snapshot", "history-page")
        opts = ("--paths-from", manifest, "--paths-byte-budget", str(len(literal)),
                "--scan", "1", "--limit", "1")
        refused = call(project, *history, now, "--paths-from", manifest,
                       "--paths-byte-budget", str(len(literal) - 1), denied=True)
        assert "path manifest exceeds --paths-byte-budget" in refused
        call(project, "project", "snapshot", "fork", "omitted-edit", "--from", now)
        (app / paths[-1]).write_text("changed only a deliberately omitted file\n", encoding="utf-8")
        commit(app, "Advance the unselected file alone")
        skipped_tip = call(project, "project", "snapshot", "create", "--ref", "omitted-edit",
                           "--pin", "app=@")["snapshot"]["id"]
        skipped = call(project, *history, skipped_tip, *opts)["history_page"]
        assert skipped["rows"] == [] and skipped["next_anchor"] == now
        found = call(project, *history, skipped["next_anchor"], *opts)["history_page"]
        assert [row["snapshot"] for row in found["rows"]] == [now] and found["next_anchor"] == old
        base = call(project, *history, found["next_anchor"], *opts)["history_page"]
        assert [row["snapshot"] for row in base["rows"]] == [old] and base["next_anchor"] is None
        scope = skipped["path_scope"]
        assert found["path_scope"] == scope == base["path_scope"]
        assert scope["paths"] == 2200 and scope["payload_verified"] is False
        reverse = ("\n".join(reversed(picked)) + "\n").encode()
        reordered = call(project, *history, now, "--paths-from", "-", source=reverse)["history_page"]
        assert reordered["path_scope"] == scope
        assert [row["snapshot"] for row in reordered["rows"]] == [now, old]
        history_receipt = {"omitted_changed_tip": skipped_tip, "exact_matches": [now, old],
                           "canonical_scope": scope, "unrelated_change_skipped": True,
                           "continuations_remain_at_exact_snapshots": True}
    codec.rename(root / "codec-offline")
    one = ("\n".join(split["app"]) + "\n").encode()
    app_only = call(project, *common, "--paths-from", "-", source=one)["diff"]
    assert app_only["paths"] == sorted(path for path in expected if path.startswith("source/app/"))
    assert app_only["from"] == old and app_only["to"] == now
    assert call(project, "project", "snapshot", "show")["snapshot"]["id"] == now
    if history_receipt is not None:
        thin = call(project, "project", "snapshot", "history-page", now,
                    "--paths-from", "-", source=one)["history_page"]
        assert [row["snapshot"] for row in thin["rows"]] == [now, old]
        assert thin["path_scope"]["paths"] == 1100
        history_receipt["omitted_owner_offline"] = True
    if named_receipt is not None:
        offline = call(project, *common_named, "--paths-from", "-", source=one)["workspace_diff"]
        assert offline["path_diff"] == app_only and offline["pins"] == named["pins"]
        projected = call(project, *workspace, "compare", "Later", "Moved", "--name-only",
                         "--paths-from", "-", source=moved_manifest)["workspace_diff"]
        assert projected["path_diff"]["paths"] == mounted
        assert projected["manifest_change"]["components"][0]["fields"] == ["mount"]
        assert not projected["pins"] and projected["path_diff"]["payload_verified"] is False
        named_receipt.update({"omitted_changed_owner_offline": True,
                              "offline_scoped_paths": len(offline["path_diff"]["paths"]),
                              "moved_mount_paths": len(mounted)})
    handoff_receipt = None
    if a.offline_handoff:
        from hashlib import sha256
        (root / "codec-offline").rename(codec)
        standalone = root / "standalone-slice"
        local_paths = ("\n".join(selected) + "\n").encode()
        single = call(app, "patch", "slice", "--from", updated["app"], "--paths-from", "-",
                      "--into", standalone, "--portable", source=local_paths)["edit_slice"]
        assert len(single["paths"]) == 1100 and single["portable_metadata_bytes"] > 0
        assert not (standalone / "files" / paths[-1]).exists()
        prior = call(project, "project", "manifest")["manifest_id"]
        pipeline = call(app, "pipeline", "validate", "wide-handoff.toml")["pipeline"]
        cfg = subprocess.check_output([binary, "--at", project, "project", "manifest"], text=True)
        policy = root / "protected.toml"
        policy.write_text(f'required_pipeline = "{pipeline}"\n{cfg}', encoding="utf-8")
        call(project, "project", "apply", policy, "--expect", prior)

        def qualify(intent):
            return call(project, "pipeline", "run", "wide-handoff.toml", "--proposal",
                        intent["operation"], "--component", "app", "--trusted-host")["run"]

        def publish(intent, run):
            assert run["state"] == "succeeded", run
            call(project, "project", "snapshot", "attest", intent["operation"], "--run", run["id"])
            return call(project, "project", "snapshot", "resume", intent["operation"])["snapshot"]

        protected = call(project, "project", "snapshot", "prepare", "--expect", now)["intent"]
        original_run = qualify(protected)
        protected = publish(protected, original_run)
        authoring = root / "wide-authoring"
        slice_args = ("patch", "project-slice", "--snapshot", protected["id"], "--paths-from",
                      manifest, "--into", authoring)
        fail = call(project, *slice_args, "--paths-byte-budget", str(len(literal)-1), denied=True)
        assert "path manifest exceeds" in fail and not authoring.exists()
        selection = call(project, *slice_args, "--paths-byte-budget",
                         str(len(literal)))["project_edit_slice"]
        assert sum(len(row["paths"]) for row in selection["components"]) == 2200
        for row in selection["components"]:
            work = authoring / row["component"] / "files"
            assert not (work / paths[-1]).exists()
            (work / paths[0]).write_text(f"{row['name']} changed offline\n", encoding="utf-8")
        sealed = root / "sealed-wide-patch"
        sender_paths = {owner: owner.with_name(owner.name+"-absent") for owner in (app, codec, project)}
        for owner, offline in sender_paths.items():
            owner.rename(offline)
        portable = call(root, "patch", "capture-project-slice", authoring, "--expect-slice",
                        selection["id"], "--compact", "--into", sealed)["project_patches"]
        for owner, offline in sender_paths.items():
            offline.rename(owner)
        assert len(portable["patches"]) == 2
        assert all(row["patch"]["paths"] == 1 for row in portable["patches"])
        proposal = call(project, "patch", "prepare-project-set", sealed, "--expect-set", portable["id"],
                        "--expect", protected["id"], "-m", "Import exact wide-scoped offline edits",
                        "--author-name", "Fixture", "--author-email", "fixture@example.test")["intent"]
        call(project, "project", "snapshot", "attest", proposal["operation"], "--run",
             original_run["id"], denied=True)
        new_run = qualify(proposal)
        published = publish(proposal, new_run)
        artifact = call(project, "pipeline", "artifacts", new_run["id"], "--project")["artifacts"][0]["artifact"]["id"]
        out = root / "proof-output"
        call(project, "pipeline", "export-artifact", artifact, "--project", "--into", out)
        proof = (out / "result.txt").read_bytes()
        assert proof == b"app changed offline\ncodec changed offline\n"
        for name, _, repo, _, _ in owners:
            assert call(repo, "show", "@")["id"] == updated[name]
        handoff_receipt = {
            "single_repository_literal_paths": 1100, "project_literal_paths": 2200,
            "protected_base": protected["id"], "new_snapshot": published["id"],
            "selection": selection["id"], "patch_set": portable["id"],
            "owner_relative_patch_edits": 2, "qualified_run": new_run["id"], "artifact": artifact,
            "artifact_sha256": sha256(proof).hexdigest(),
            "offline_capture_with_all_owners_absent": True,
            "owner_branches_untouched": True,
        }
    print(json.dumps({
        "ravel_git": a.engine_commit, "qoi_git": a.codec_commit,
        "from": old, "to": now, "explicit_selected_paths": len(picked),
        "input_crlf_bytes": len(literal), "whole_changed_paths": len(all_changes),
        "selected_changed_paths": len(expected), "exact_scoped_with_other_owner_offline": len(app_only["paths"]),
        "independent_git_matched_both_histories": True, "standalone_manifest_matched_both": True,
        "one_byte_short_refused": True, "payload_verified": False,
        "offline_handoff": handoff_receipt,
        "history_pages": history_receipt,
        **({"named_workspaces": named_receipt} if named_receipt is not None else {}),
    }, sort_keys=True))
