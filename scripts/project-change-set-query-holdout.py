#!/usr/bin/env python3
"""Query exact managed Change Set endpoints from a real composed history."""
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("fixture", Path(__file__).with_name(
    "project-compact-holdout.py"))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)
tool, donor, asset, scratch = [Path(path).resolve(strict=True) for path in sys.argv[1:5]]
pin = sys.argv[5]

with tempfile.TemporaryDirectory(dir=scratch, prefix="ravel-project-managed-history-") as tmp:
    root = Path(tmp)
    app, lib, project = fixture.setup(tool, donor, pin, asset, root, "history")

    def cli(at, *cmd):
        return fixture.cli(tool, at, *cmd)

    def query(expression, *, fail=False):
        args = ("project", "snapshot", "query", expression)
        if fail:
            p = subprocess.run(fixture.command(tool, project, *args), capture_output=True)
            assert p.returncode and not p.stdout, (p.stdout, p.stderr)
            return json.loads(p.stderr)["message"]
        return cli(project, *args)["query"]

    def show():
        return cli(project, "project", "snapshot", "show", "main")["snapshot"]

    base = show()["id"]
    who = ("--author-name", "Fixture", "--author-email", "fixture@example.test")
    for name, repo, path in [
        ("app", app, "exact-proposal.txt"), ("lib", lib, "stable")
    ]:
        current = cli(repo, "change", "create", "compose", "--description", name)["change"]["current"]["id"]
        (repo / path).write_text(f"frozen proposal for {name}\n")
        cli(repo, "change", "revise", "compose", "--expect", current,
            "--path", path, "-m", f"capture {name}", *who)
        (repo / path).write_text("different dirty bytes\n")

    created = cli(project, "project", "change-set", "create", "compose",
                  "--description", "two frozen component revisions",
                  "--select", "app=compose", "--select", "lib=compose")["change_set"]
    assert query("change_set_base(compose)")["snapshots"][0]["id"] == base
    assert "no published Snapshot" in query("change_set_result(compose)", fail=True)
    cli(project, "project", "change-set", "prepare", "compose")
    assert "no published Snapshot" in query("change_set_result(compose)", fail=True)
    settled = cli(project, "project", "change-set", "publish", "compose")["change_set"]["published"]
    assert show()["id"] == settled
    expression = f"range(change_set_base(compose),change_set_result({created['id']}))"
    expected = query(expression)
    assert expected["total"] == 1 and expected["snapshots"][0]["id"] == settled
    successor = cli(project, "project", "snapshot", "create", "--pin", "app=@")["snapshot"]["id"]
    assert successor != settled and show()["id"] == successor
    assert (app / "exact-proposal.txt").read_text() == "different dirty bytes\n"
    assert (lib / "stable").read_text() == "different dirty bytes\n"
    for repo in (app, lib):
        repo.rename(root / f"offline-{repo.name}")
    assert query(expression) == expected and show()["id"] == successor
    assert query("parents(change_set_result(compose))")["snapshots"][0]["id"] == base
    print(json.dumps({"source_git_pin": pin, "draft_and_prepared_refused": True,
                      "published_result": settled, "base": base, "later_ref": successor,
                      "retained_exact_result_with_both_owning_repositories_offline": True,
                      "dirty_files_ignored": True}, sort_keys=True))
