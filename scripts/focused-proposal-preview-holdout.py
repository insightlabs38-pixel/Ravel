#!/usr/bin/env python3
"""Build and serve real QOI from exact pins despite an unavailable unrelated task."""
import argparse
import http.client
import json
from pathlib import Path
from select import select
import subprocess
import tempfile
from urllib.parse import urlsplit


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("ravel", type=Path)
    p.add_argument("engine_git", type=Path)
    p.add_argument("engine_pin")
    p.add_argument("qoi_git", type=Path)
    p.add_argument("qoi_pin")
    p.add_argument("scratch", type=Path)
    args = p.parse_args()
    binary = args.ravel.resolve()
    expected = b"<!doctype html><title>Exact QOI preview</title>QOI round-trip: exact\n"

    def checkout_file(repo, pin, path):
        return subprocess.check_output(["git", "-C", repo, "show", f"{pin}:{path}"])

    def invoke(root, *argv, fail=False):
        result = subprocess.run([binary, "--json", "--at", root, *argv], capture_output=True,
                                check=False, timeout=55)
        if fail:
            if result.returncode == 0 or result.stdout:
                raise RuntimeError(f"Unexpected publication: {result!r}")
            return result.stderr.decode()
        if result.returncode:
            raise RuntimeError(result.stderr.decode())
        return json.loads(result.stdout)

    with tempfile.TemporaryDirectory(prefix="ravel-focused-proposal-", dir=args.scratch) as tmp:
        root = Path(tmp)
        engine, companion, project = [root / folder for folder in ("engine", "companion", "project")]
        for folder in (engine, companion, project):
            folder.mkdir()
        (engine / "Cargo.toml").write_bytes(checkout_file(args.engine_git, args.engine_pin, "Cargo.toml"))
        (companion / "qoi.h").write_bytes(checkout_file(args.qoi_git, args.qoi_pin, "qoi.h"))
        codec = engine / "preview.c"
        codec.write_text(
            "#define QOI_IMPLEMENTATION\n" '#include "qoi.h"\n'
            "#include <stdio.h>\n#include <string.h>\n"
            "int main(void) {\n"
            "  unsigned char pix[48]; for (unsigned i=0; i<48; ++i) pix[i]=(unsigned char)(i*3);\n"
            "  qoi_desc in={4,4,3,0}, out={0}; int len=0;\n"
            "  void *encoded=qoi_encode(pix,&in,&len); if (!encoded) return 1;\n"
            "  void *decoded=qoi_decode(encoded,len,&out,3);\n"
            "  int ok=decoded && out.width==4 && out.height==4 && !memcmp(pix,decoded,48);\n"
            "  free(decoded); free(encoded); if (!ok) return 2;\n"
            '  puts("<!doctype html><title>Exact QOI preview</title>QOI round-trip: exact");\n'
            "}\n"
        )
        optional = root / "independent-validator"
        optional.write_text("#!/bin/sh\nexit 0\n")
        optional.chmod(0o700)
        (engine / "build.toml").write_text(
            "schema=1\nname='exact-preview'\nisolated_jobs=2\n"
            "[[tasks]]\nname='compile'\n"
            "argv=['/bin/sh','-ec','test -s engine/Cargo.toml && "
            "cc -std=c11 -O2 -I companion engine/preview.c -o preview-qoi']\n"
            "outputs=['preview-qoi']\n[[tasks]]\nname='serve'\nneeds=['compile']\n"
            "argv=['/bin/sh','-ec','./preview-qoi > index.html']\noutputs=['index.html']\n"
            f"[[tasks]]\nname='independent'\nargv=[{json.dumps(str(optional))}]\n"
        )
        for repo, paths in [(engine, ("Cargo.toml", "preview.c", "build.toml")), (companion, ("qoi.h",))]:
            invoke(repo, "init")
            invoke(repo, "add", *paths)
            invoke(repo, "commit", "-m", "Exact build sources", "--author-name", "Fixture",
                   "--author-email", "fixture@example.test")
        invoke(project, "project", "init", "preview")
        for name, repo in [("engine", engine), ("companion", companion)]:
            invoke(project, "project", "component", "add", name, "--repo", repo, "--mount", name)
        proposed = invoke(project, "project", "snapshot", "prepare")["intent"]
        op = proposed["operation"]
        before = invoke(project, "project", "snapshot", "refs")
        command = ["project", "preview-proposal", op, "--pipeline", "build.toml",
                   "--component", "engine", "--task", "serve", "--trusted-host"]
        full = invoke(project, *command, "--requests", "0")["proposal_preview"]
        optional.rename(root / "offline-independent-validator")
        codec.write_text("dirty worktree bytes deliberately not used")
        refused = invoke(project, *command, "--requests", "0", fail=True)
        if "independent" not in refused:
            raise RuntimeError(refused)
        with subprocess.Popen(
            [binary, "--json", "--at", project, *command, "--requests", "1", "--focused"],
            stdout=subprocess.PIPE, text=True
        ) as process:
            try:
                if not select([process.stdout], [], [], 55)[0]:
                    raise TimeoutError("focused preview did not announce a listener")
                focused = json.loads(process.stdout.readline())["proposal_preview"]
                address = urlsplit(focused["url"])
                assert address.hostname == "127.0.0.1"
                client = http.client.HTTPConnection(address.hostname, address.port, timeout=5)
                client.request("GET", "/index.html")
                response = client.getresponse()
                assert response.status == 200 and response.read() == expected
                client.close()
                assert process.wait(timeout=5) == 0
            finally:
                if process.poll() is None:
                    process.kill()
        assert focused["artifact"] == full["artifact"]
        assert focused["snapshot"] == full["snapshot"]
        assert focused["selected_tasks"] == ["compile", "serve"] and not focused["full_coverage"]
        assert invoke(project, "project", "snapshot", "refs") == before
        print(json.dumps({
            "engine_pin": args.engine_pin, "qoi_pin": args.qoi_pin, "snapshot": focused["snapshot"],
            "matching_artifact": focused["artifact"], "executed_tasks": focused["selected_tasks"],
            "exact_http_bytes": len(expected), "independent_executable_offline": True,
            "full_preview_refused": True, "working_source_edit_excluded": True,
            "published_refs_unchanged": True, "publication_eligible": False,
        }))


if __name__ == "__main__":
    main()
