"""Ravel ZeroS3 command-adapter interoperability in a disposable local store."""
import json
import os
from pathlib import Path
import subprocess
import sys
from urllib.parse import urlsplit
import uuid

tool, scratch, provider = [Path(arg).resolve(strict=True) for arg in sys.argv[1:4]]
endpoint = os.environ["RAVEL_ZS_FIXTURE_ENDPOINT"]
uri = urlsplit(endpoint)
assert (uri.scheme, uri.hostname, uri.username, uri.password) == ("http", "127.0.0.1", None, None)
assert uri.port
remote = ("remote", "zeros3", "--program", provider, "--endpoint", endpoint, "--bucket", "ravel-fixture",
          "--prefix", f"ravel-provider-proof/{uuid.uuid4()}")
build = subprocess.check_output([tool, "--json", "build-info"], text=True)


def run(at, *args):
    return subprocess.run([tool, "--json", "--at", at, *args], capture_output=True, text=True)


def cli(at, *args):
    proc = run(at, *args)
    assert proc.returncode == 0, (args, proc.returncode, proc.stderr)
    return json.loads(proc.stdout)


def commit(repo, value):
    (repo / "payload").write_bytes(value)
    cli(repo, "add", "payload")
    return cli(repo, "commit", "-m", "disposable interoperability input",
               "--author-name", "Fixture", "--author-email", "fixture@example.test")["commit"]



opened = run(scratch, *remote, "init")
if opened.returncode:
    print(json.dumps({"status":"not-qualified-at-init", "returncode":opened.returncode,
                      "diagnostic":opened.stderr.strip(), "ravel":json.loads(build)}, sort_keys=True))
    sys.exit(opened.returncode)
app = scratch / "app"
lib = scratch / "lib"
project = scratch / "project"
for root in (app, lib, project):
    root.mkdir()
for repo in (app, lib):
    cli(repo, "init")
first = commit(app, b"pinned app first\n")
library = commit(lib, b"independent library\n")
assert cli(app, *remote, "push")["transfer"]["commit"] == first
second = commit(app, b"pinned app second\n")
denied = run(app, *remote, "push", "--expect", second)
assert denied.returncode != 0 and not denied.stdout
assert cli(app, *remote, "list")["branches"] == [{"branch":"main","head":first}]
delta = cli(app, *remote, "push", "--expect", first)["transfer"]
assert delta["commit"] == second and delta["base"] == first
false_destination = scratch / "stale-clone"
wrong = run(scratch, *remote, "clone", "--expect-head", first, "--into", false_destination)
assert wrong.returncode != 0 and not false_destination.exists()
target = scratch / "restored-app"
native = cli(scratch, *remote, "clone", "--expect-head", second, "--into", target)["transfer"]
assert native["commit"] == second and (target/"payload").read_bytes() == b"pinned app second\n"
assert cli(target,"verify","--deep")["verification"]["objects"]["commits"] == 2

cli(project,"project","init","compatibility")
for name,path in (("app",app),("lib",lib)):
    cli(project,"project","component","add",name,"--repo",path,"--mount",name)
snapshot = cli(project,"project","snapshot","create")["snapshot"]["id"]
bank = cli(project,*remote,"project-push","--from",snapshot)["project_transfer"]
assert bank["snapshot"] == snapshot and bank["repositories"] == 2
project_target = scratch/"restored-project"
restore = cli(scratch,*remote,"project-clone","--project",bank["project"],"--expect-snapshot",snapshot,
              "--into",project_target)["project_transfer"]
assert restore["snapshot"] == snapshot and restore["repositories"] == 2
check = cli(project_target,"project","doctor","--deep","--all-refs")["verification"]
assert check["snapshots"] == 1
cli(project_target,"project","workspace","create","receipt","--from","main")
out = scratch/"files"
cli(project_target,"project","workspace","materialize","receipt","--into",out)
assert (out/"app/payload").read_bytes() == b"pinned app second\n"
assert (out/"lib/payload").read_bytes() == b"independent library\n"
print(json.dumps({"status":"qualified-small-native-exchange","ravel":json.loads(build),
                  "repo":native,"delta":delta,"project":restore,
                  "library_commit":library,"stale_ref_refused":True,
                  "deep_payload_and_pin_checks":True},sort_keys=True))
