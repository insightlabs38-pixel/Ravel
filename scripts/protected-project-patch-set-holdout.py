#!/usr/bin/env python3
"""Author offline edits, then qualify both independent histories as one exact Project."""
import argparse
from hashlib import sha256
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
p.add_argument("--retarget", action="store_true")
p.add_argument("--reserve", action="store_true")
a = p.parse_args()
binpath, engine, qoi = (x.resolve(strict=True) for x in (a.ravel, a.engine_git, a.codec_git))


def run(at, *args, denied=False, pretty=False):
    out = subprocess.run(
        [binpath, "--at", at, *(() if pretty else ("--json",)), *args],
        capture_output=True, timeout=300,
    )
    if denied:
        assert out.returncode, args
        return None
    if out.returncode:
        raise RuntimeError(f"{args}: {out.stderr.decode(errors='replace')}")
    return out.stdout.decode() if pretty else json.loads(out.stdout)


author = ("--author-name", "Fixture", "--author-email", "fixture@example.test")


with tempfile.TemporaryDirectory(prefix="ravel-exact-patch-handoff-") as temp:
    root = Path(temp)
    app, codec, project, editing = (root / name for name in ("app", "codec", "project", "editor"))
    base_pins = {}
    for name, owner, git, head in (
        ("app", app, engine, a.engine_commit), ("codec", codec, qoi, a.codec_commit)
    ):
        run(root, "git", "import", git, "--from-commit", head, "--preserve-signed",
            "--compact-blobs", "--group-metadata", "--checkout", "--into", owner)
        (owner / "handoff.txt").write_text(f"{name} original version\n", encoding="utf-8")
        paths = ["handoff.txt"]
        if name == "app":
            (owner / "handoff-pipeline.toml").write_text(
                """schema=1
name='verify-handoff'
isolated_jobs=2
[[tasks]]
name='assembly'
argv=['/bin/sh','-ec','cat app/handoff.txt codec/handoff.txt > assembly.txt']
inputs=['app/handoff.txt','codec/handoff.txt']
inputs_only=true
outputs=['assembly.txt']
""", encoding="utf-8"
            )
            paths.append("handoff-pipeline.toml")
        run(owner, "add", *paths)
        base_pins[name] = run(owner, "commit", "-m", "Capture exact old handoff inputs", *author)["commit"]
    project.mkdir()
    editing.mkdir()
    run(project, "project", "init", "independent-patch-handoff")
    for name, owner in (("app", app), ("codec", codec)):
        run(project, "project", "component", "add", name, "--repo", owner, "--mount", name)
    initial = run(project, "project", "snapshot", "create")["snapshot"]
    prior = run(project, "project", "manifest")["manifest_id"]
    pipeline = run(app, "pipeline", "validate", "handoff-pipeline.toml")["pipeline"]
    layout = root / "protected.toml"
    manifest = run(project, "project", "manifest", pretty=True)
    layout.write_text(f'required_pipeline = "{pipeline}"\n{manifest}', encoding="utf-8")
    run(project, "project", "apply", layout, "--expect", prior)

    def qualify(intent):
        return run(project, "pipeline", "run", "handoff-pipeline.toml", "--proposal",
                   intent["operation"], "--component", "app", "--trusted-host")["run"]

    def publish(intent, qualified):
        assert qualified["state"] == "succeeded", qualified
        run(project, "project", "snapshot", "attest", intent["operation"], "--run", qualified["id"])
        return run(project, "project", "snapshot", "resume", intent["operation"])["snapshot"]

    start = run(project, "project", "snapshot", "prepare", "--expect", initial["id"])["intent"]
    old_run = qualify(start)
    protected_tip = publish(start, old_run)
    workspace = root / "portable-edit-slice"
    reserve = {"app": "src/exact_offline_addition.txt",
               "codec": "exact_offline_addition.txt"} if a.reserve else {}
    options = []
    if reserve:
        options.extend(("--allow-missing", "--scope", f"app:{reserve['app']}",
                        "--scope", f"codec:{reserve['codec']}"))
    selection = run(project, "patch", "project-slice", "--snapshot", protected_tip["id"],
                    "--scope", "app:handoff.txt", "--scope", "codec:handoff.txt",
                    *options, "--into", workspace)["project_edit_slice"]
    assert selection["schema"] == (2 if reserve else 1)
    for selected in selection["components"]:
        path = workspace / selected["component"] / "files/handoff.txt"
        path.write_text(f"{selected['name']} edited offline\n", encoding="utf-8")
    away = {}
    for owner in (app, codec, project):
        offline = root / (owner.name + "-offline")
        owner.rename(offline)
        away[offline] = owner
    for selected in selection["components"]:
        name = selected["name"]
        if name in reserve:
            assert selected["absent_paths"] == [reserve[name]]
            (workspace / selected["component"] / "files" / reserve[name]).write_text(
                f"{name} created with both owners offline\n", encoding="utf-8")
    patch_dir = root / "verified-handoff"
    patches = run(editing, "patch", "capture-project-slice", workspace, "--expect-slice",
                  selection["id"], "--compact", "--into", patch_dir)["project_patches"]
    assert len(patches["patches"]) == 2
    for offline, owner in away.items():
        offline.rename(owner)
    adoption_base = protected_tip
    prior_authority = old_run
    if a.retarget:
        support = root / "support"
        support.mkdir()
        run(support, "init")
        (support / "support.txt").write_text("preserve this new component\n", encoding="utf-8")
        run(support, "add", "support.txt")
        run(support, "commit", "-m", "Retain new support component", *author)
        run(project, "project", "component", "add", "support", "--repo", support, "--mount", "support")
        (app / "upstream.txt").write_text("keep this unrelated upstream change\n", encoding="utf-8")
        run(app, "add", "upstream.txt")
        base_pins["app"] = run(app, "commit", "-m", "Separate upstream application change", *author)["commit"]
        proposal = run(project, "project", "snapshot", "prepare", "--expect", protected_tip["id"],
                       "--pin", "app=@")["intent"]
        prior_authority = qualify(proposal)
        adoption_base = publish(proposal, prior_authority)
    for owner in (app, codec):
        (owner / "unpublished.txt").write_text("staged independent edit\n", encoding="utf-8")
        run(owner, "add", "unpublished.txt")
    statuses = [run(owner, "status", "--tracked-only") for owner in (app, codec)]
    (app / "handoff.txt").write_text("uncommitted local working bytes\n", encoding="utf-8")
    statuses[0] = run(app, "status", "--tracked-only")
    budget = sum(row["patch"]["payload_bytes"] for row in patches["patches"])
    opts = ("patch", "prepare-project-set", patch_dir, "--expect-set", patches["id"],
            "--expect", adoption_base["id"], "--message", "Adopt two independently received files",
            *author)
    if a.retarget:
        run(project, *opts, denied=True)
        opts += ("--retarget",)
    opts += ("--payload-byte-budget",)
    run(project, *opts, str(budget - 1), denied=True)
    assert run(project, "project", "snapshot", "show")["snapshot"]["id"] == adoption_base["id"]
    expected = run(project, *opts, str(budget))["intent"]
    assert expected["patch_set"] == patches["id"]
    assert expected["snapshot"]["manifest"] == adoption_base["manifest"]
    assert expected["snapshot"]["parents"] == [adoption_base["id"]]
    if a.retarget:
        assert expected["patch_source_snapshot"] == protected_tip["id"]
    reopened = run(project, "project", "snapshot", "pending", expected["operation"])["intent"]
    assert reopened["patch_set"] == patches["id"]
    run(project, "project", "snapshot", "resume", expected["operation"], denied=True)
    run(project, "project", "snapshot", "attest", expected["operation"], "--run",
        prior_authority["id"], denied=True)
    tested = qualify(expected)
    final = publish(expected, tested)
    assert final["id"] == expected["snapshot"]["id"]
    outputs = run(project, "pipeline", "artifacts", tested["id"], "--project")["artifacts"]
    assert len(outputs) == 1
    artifact = outputs[0]["artifact"]["id"]
    deployed_input = root / "checked-output"
    run(project, "pipeline", "export-artifact", artifact, "--project", "--into", deployed_input)
    bytes_ = (deployed_input / "assembly.txt").read_bytes()
    assert bytes_ == b"app edited offline\ncodec edited offline\n"
    old_pins = {r["component"]: r["commit"] for r in adoption_base["pins"]}
    new_pins = {r["component"]: r["commit"] for r in final["pins"]}
    owners = {row["component"]: app if row["name"] == "app" else codec for row in selection["components"]}
    for cmp, owner in owners.items():
        assert run(owner, "show", new_pins[cmp])["parents"] == [old_pins[cmp]]
    for cmp in new_pins.keys() - owners.keys():
        assert new_pins[cmp] == old_pins[cmp]
    if a.retarget:
        touched = run(project, "project", "snapshot", "diff", adoption_base["id"], final["id"],
                      "--name-only")["diff"]["paths"]
        assert touched == sorted(["app/handoff.txt", "codec/handoff.txt"] +
                                 [f"{name}/{path}" for name, path in reserve.items()])
    if reserve:
        mounted = root / "checked-new-files"
        run(project, "project", "workspace", "create", "new-files", "--from", final["id"])
        run(project, "project", "workspace", "materialize", "new-files",
            *[word for name, path in reserve.items() for word in ("--select", f"{name}/{path}")],
            "--into", mounted)
        for name, path in reserve.items():
            assert (mounted / name / path).read_text() == f"{name} created with both owners offline\n"
            assert not (root / name / path).exists()
    for (name, owner), status in zip((("app", app), ("codec", codec)), statuses):
        assert run(owner, "show", "@")["id"] == base_pins[name]
        assert run(owner, "status", "--tracked-only") == status
    run(project, "project", "doctor", final["id"], "--deep")
    print(json.dumps({
        "native_ravel_input": a.engine_commit, "native_qoi_input": a.codec_commit,
        "old_project_snapshot": protected_tip["id"], "adoption_base_snapshot": adoption_base["id"],
        "retargeted_verified_descendant": a.retarget, "patched_snapshot": final["id"],
        "exact_offline_patch_set": patches["id"], "retained_new_children": new_pins,
        "relay_payload_bytes": budget, "qualified_run": tested["id"], "artifact": artifact,
        "artifact_sha256": sha256(bytes_).hexdigest(),
        "offline_capture": True, "dirty_owner_worktree_and_staged_index_unchanged": True,
        "wrong_run_and_unqualified_refused": True,
        "created_exact_reserved_paths": reserve,
    }, sort_keys=True))
