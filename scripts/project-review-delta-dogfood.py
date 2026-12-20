#!/usr/bin/env python3
"""Verify transport savings between real, exact repeated review capsules."""
import hashlib
import json
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

binary, ripgrep, opaque, scratch = (Path(path).resolve(strict=True) for path in sys.argv[1:5])
pin = "4ee6dbe422f05025a26388a8a863ba4b99e43bb7"
git = ["git", "--git-dir", ripgrep]
assert subprocess.check_output([*git, "rev-parse", "refs/heads/compat-holdout"]).decode().strip() == pin
BASE = subprocess.check_output([*git, "show", f"{pin}:Cargo.toml"])
author = ("--author-name","Fixture","--author-email","fixture@example.invalid")
magic = b"RAVEL-DRAFT-REVIEW\x01"


def call(at, *words):
    out = subprocess.run([binary,"--json","--at",at,*map(str,words)],capture_output=True)
    assert out.returncode == 0, (words,out.stderr.decode())
    return json.loads(out.stdout)


def native_sections(path):
    with path.open("rb") as stream:
        assert stream.read(len(magic)) == magic
        size, = struct.unpack("<I",stream.read(4))
        header = json.loads(stream.read(size))
        yield "base", header["base_bytes"], hashlib.file_digest(
            Limited(stream, header["base_bytes"]), "sha256").hexdigest()
        for member in header["members"]:
            yield member["component"], member["bytes"], hashlib.file_digest(
                Limited(stream, member["bytes"]), "sha256").hexdigest()
        assert len(stream.read()) == 32


class Limited:
    def __init__(self, stream, length):
        self.stream, self.remaining = stream, length

    def readable(self):
        return True

    def readinto(self, target):
        n = self.stream.readinto(memoryview(target)[:self.remaining])
        if n is None or (not n and self.remaining):
            raise ValueError("truncated verified fixture section")
        self.remaining -= n
        return n


with tempfile.TemporaryDirectory(dir=scratch,prefix="ravel-review-repeat-") as tmp:
    root = Path(tmp)
    app, asset, project = (root/name for name in ("app","asset","project"))
    asset.mkdir()
    project.mkdir()
    call(root,"git","import",ripgrep,"--branch","compat-holdout","--into",app)
    native = call(app,"log","--limit","400")["commits"]
    assert len(native)>=250
    archive = asset/"package.bin"
    shutil.copyfile(opaque,archive)
    call(asset,"init")
    call(asset,"add",archive.name)
    call(asset,"commit","-m","Original opaque package",*author)
    call(project,"project","init","review-repeat")
    for name,path in (("app",app),("asset",asset)):
        call(project,"project","component","add",name,"--mount",name,"--repo",path)
    base = call(project,"project","snapshot","create")["snapshot"]["id"]
    revisions = {name:call(path,"change","create","review","--description","Draft at exact base")["change"]["current"]["id"]
                 for name,path in (("app",app),("asset",asset))}

    used = set()
    previous = None
    results = []
    for i in range(1,4):
        (app/"Cargo.toml").write_bytes(BASE+f"\n# alternate draft {i}\n".encode())
        revisions["app"] = call(app,"change","revise","review","--path","Cargo.toml",
                               "--expect",revisions["app"],"-m","Edit app",*author)["revision"]["id"]
        if i in (1,3):
            with archive.open("r+b") as body:
                body.seek((4<<20)+i)
                old = body.read(1)
                body.seek(-1,1)
                body.write(bytes([old[0]^0xff]))
            revisions["asset"] = call(asset,"change","revise","review","--path",archive.name,
                                     "--expect",revisions["asset"],"-m","Edit opaque input",*author)["revision"]["id"]
        name = f"review-{i}"
        selected = call(project,"project","change-set","create",name,
                        "--description","Actual repeated review","--base",base,
                        "--select","app=review","--select","asset=review")["change_set"]
        into=root/f"{name}.rvreview"
        written = call(project,"project","change-set","export-review",name,"--into",into)["review_capsule"]
        review = call(root,"project","change-set","read-review",into)["review"]
        assert written["selection"]==review["selection"]==selected["selection"]
        novel=0
        sections=[]
        for part,size,digest in native_sections(into):
            entry=(part,size,digest)
            was_new=entry not in used
            novel+=size if was_new else 0
            sections.append({"role":part,"bytes":size,"sha256":digest,"new_exact_bytes":was_new})
            used.add(entry)
        observed = {"capsule_bytes":into.stat().st_size,
                    "first_seen_native_section_bytes":novel,"sections":sections}
        if previous is not None:
            delta, reconstructed = root/"next.delta", root/"reconstructed.rvreview"
            command = ("project","change-set")
            made = call(root,*command,"review-delta",previous,into,"--into",delta)["review_delta"]
            built = call(root,*command,"expand-review",previous,delta,"--into",reconstructed)["review_delta"]
            assert built == made and made["delta_bytes"]==delta.stat().st_size
            with into.open("rb") as wanted,reconstructed.open("rb") as got:
                assert hashlib.file_digest(wanted,"sha256").digest()==hashlib.file_digest(got,"sha256").digest()
            assert call(root,*command,"read-review",reconstructed)["review"]==review
            observed["transport"] = built
            delta.unlink()
            reconstructed.unlink()
            previous.unlink()
        results.append(observed)
        previous = into
    print(json.dumps({"classification":"exact_standalone_and_thin_review_roundtrip",
                      "source_commits":len(native),"git_pin":pin,"base":base,"results":results},indent=2))
