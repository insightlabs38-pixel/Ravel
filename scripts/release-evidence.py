#!/usr/bin/env python3
"""Admit an exact release request and verify package identity before publication."""
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import zipfile

PROFILES = {
    "linux-x86_64-static-full": ("x86_64-unknown-linux-musl", "full", ".tar.gz"),
    "linux-arm64-core": ("aarch64-unknown-linux-gnu", "core", ".tar.gz"),
    "windows-x64-full": ("x86_64-pc-windows-msvc", "full", ".zip"),
    "windows-arm64-core": ("aarch64-pc-windows-msvc", "core", ".zip"),
    "macos-apple-silicon-full": ("aarch64-apple-darwin", "full", ".zip"),
    "macos-intel-core": ("x86_64-apple-darwin", "core", ".zip"),
}
REQUIRED = "linux-x86_64-static-full"


def require(value, reason):
    if not value:
        raise ValueError(reason)


def command(*args):
    return subprocess.check_output(args, text=True, timeout=180).strip()


def checked_identity(version, revision):
    require(re.fullmatch(r"v(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]{0,4})(-[a-z0-9][a-z0-9.-]{0,29})?", version),
            "release tag must be a new, literal version")
    require(re.fullmatch("[0-9a-f]{64}", revision), "release needs the complete SHA-256 commit")
    return version, revision


def before_cutoff():
    bound = datetime.datetime(2026, 12, 21, 18, tzinfo=datetime.timezone.utc)
    require(datetime.datetime.now(datetime.timezone.utc) < bound,
            "release publication is outside the authorized competition window")


def select():
    before_cutoff()
    require(os.environ["GITHUB_REF"] == "refs/heads/main", "request must run from public main")
    if os.environ["GITHUB_EVENT_NAME"] == "push":
        req = json.loads(Path(".github/ravel-release-request.json").read_text())
        require(set(req) == {"version", "revision"}, "release request fields do not match schema")
        selected = os.environ["GITHUB_SHA"] if req["revision"] == "event" else req["revision"]
        version, revision = checked_identity(req["version"], selected)
    else:
        version, revision = checked_identity(os.environ["REQUEST_VERSION"], os.environ["REQUEST_REVISION"])
    command("git", "merge-base", "--is-ancestor", revision, os.environ["GITHUB_SHA"])
    require(command("git", "rev-parse", f"{revision}^{{commit}}") == revision, "selected source is not the exact Commit")
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as outputs:
        outputs.write(f"version={version}\nrevision={revision}\n")


def sha256(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def evidence(directory, version, revision, name):
    target, profile, suffix = PROFILES[name]
    archive = directory / (f"ravel-{version}-{name}" + suffix)
    require(archive.is_file() and not archive.is_symlink() and archive.stat().st_size,
            f"missing archive for {name}")
    if suffix == ".zip":
        with zipfile.ZipFile(archive) as opened:
            meta_member = opened.getinfo("ravel/manifest.json")
            require(meta_member.file_size <= 65536, "package manifest exceeds limit")
            meta = json.loads(opened.read(meta_member))
    else:
        with tarfile.open(archive, "r:gz") as opened:
            meta_member = opened.getmember("ravel/manifest.json")
            require(meta_member.isfile() and meta_member.size <= 65536, "package manifest exceeds limit")
            with opened.extractfile(meta_member) as wire:
                meta = json.load(wire)
    require(meta["revision"] == revision and meta["target"] == target and meta["profile"] == "release-" + profile,
            f"package identity disagrees with the pinned request for {name}")
    expected = set() if profile == "core" else {"backend", "s3", "signing"}
    if name == REQUIRED:
        require(meta.get("linkage") == "static-musl", "mandatory Linux package must be static musl")
        expected.add("linux-static-policy")
    if name == "windows-x64-full":
        expected.add("windows-host")
    observed = set(meta["features"])
    require(observed == expected, f"unexpected compiled features for {name}: {sorted(observed)}")
    return {"archive": archive.name, "bytes": archive.stat().st_size, "sha256": sha256(archive),
            "profile": profile, "target": target, "features": sorted(observed),
            "linkage": meta.get("linkage"), "package_manifest": meta}


def inspect(directory):
    version, revision = checked_identity(os.environ["RELEASE_VERSION"], os.environ["SOURCE_REVISION"])
    name = os.environ["RELEASE_PROFILE_ID"]
    proof = evidence(directory, version, revision, name)
    require(os.environ["RELEASE_TARGET"] == proof["target"] and os.environ["RELEASE_PROFILE"] == proof["profile"],
            "runner matrix disagrees with the artifact")
    (directory / f"evidence-{name}.json").write_text(json.dumps(proof, indent=2, sort_keys=True) + "\n",
                                                   encoding="utf-8")


def find_release(repo, version):
    # The authenticated list includes drafts; the public tag lookup is not
    # reliable until publication. Keep a draft separate while uploading.
    pages = json.loads(command("gh", "api", "--paginate", "--slurp",
                               f"repos/{repo}/releases?per_page=100"))
    matches = [item for page in pages for item in page if item["tag_name"] == version]
    require(len(matches) <= 1, "GitHub returned competing releases for one version")
    return matches[0] if matches else None


def validate_assets(repo, release, expected, allow_missing=False):
    uploaded = {x["name"]: x for x in release["assets"] if x["state"] == "uploaded"}
    require(set(uploaded) <= set(expected) and (allow_missing or set(uploaded) == set(expected)),
            "the release asset inventory differs")
    for name, user_asset in uploaded.items():
        proof = expected[name]
        require(user_asset["size"] == proof["bytes"], f"GitHub reports the wrong size for {name}")
        digest = user_asset.get("digest")
        if digest is not None:
            require(digest == "sha256:" + proof["sha256"], f"GitHub reports the wrong digest for {name}")
        else:
            with subprocess.Popen(
                ["gh", "api", "-H", "Accept: application/octet-stream",
                 f"repos/{repo}/releases/assets/{user_asset['id']}"],
                stdout=subprocess.PIPE,
            ) as child:
                fetched = hashlib.file_digest(child.stdout, "sha256").hexdigest()
                require(child.wait(timeout=90) == 0 and fetched == proof["sha256"],
                        f"download verification failed for {name}")
    return sorted(set(expected) - set(uploaded))


def publish(directory):
    before_cutoff()
    require(os.environ["GITHUB_REF"] == "refs/heads/main", "publication requires main")
    version, revision = checked_identity(os.environ["RELEASE_VERSION"], os.environ["SOURCE_REVISION"])
    repo = os.environ["GITHUB_REPOSITORY"]
    require(repo == "insightlabs38-pixel/Ravel", "publication targets the wrong repository")
    command("git", "merge-base", "--is-ancestor", revision, os.environ["GITHUB_SHA"])
    assets = {}
    proof = {}
    for name in PROFILES:
        file = directory / f"evidence-{name}.json"
        if not file.exists():
            continue
        release = evidence(directory, version, revision, name)
        require(json.loads(file.read_text()) == release, f"runner receipt disagrees for {name}")
        proof[name] = release
        assets[release["archive"]] = release
    require(REQUIRED in proof, "the qualified fallback package is missing")
    manifest = directory / "release-manifest.json"
    manifest.write_text(json.dumps({"schema": 1, "revision": revision, "version": version,
                                     "github_actions_run": os.environ["GITHUB_RUN_ID"],
                                     "profiles": proof}, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    assets[manifest.name] = {"bytes": manifest.stat().st_size, "sha256": sha256(manifest)}
    checksum = directory / "SHA256SUMS"
    checksum.write_text("".join(f"{info['sha256']}  {name}\n" for name, info in sorted(assets.items())),
                        encoding="ascii")
    assets[checksum.name] = {"bytes": checksum.stat().st_size, "sha256": sha256(checksum)}
    refs_path = f"repos/{repo}/git/ref/tags/{version}"
    # Never move a release tag. Only an unpublished exact tag may be reused.
    probe = subprocess.run(["gh", "api", refs_path], capture_output=True, text=True, timeout=30)
    if probe.returncode:
        require("HTTP 404" in probe.stderr, "cannot establish whether GitHub already has the release tag")
        # The native Actions token cannot create a tag at arbitrary older
        # workflow history. Require the actual public main tip before using
        # it to create a new tag; preserve an already existing exact tag.
        main = json.loads(command("gh", "api", f"repos/{repo}/git/ref/heads/main"))
        require(main["object"]["type"] == "commit" and main["object"]["sha"] == revision,
                "an untagged release must use the exact verified main tip; main has advanced")
        command("gh", "api", "--method", "POST", f"repos/{repo}/git/refs", "-f", f"ref=refs/tags/{version}",
                "-f", f"sha={revision}")
    tag = json.loads(command("gh", "api", refs_path))
    require(tag["object"]["type"] == "commit" and tag["object"]["sha"] == revision,
            "existing release tag resolves to a different revision")
    notes = directory / "release-notes.md"
    profiles = "".join(f"- `{name}`: `{data['archive']}`\n" for name, data in proof.items())
    notes.write_text(
        f"## Code Olympics Winter 2026 · Endurance\n\nExact source: `{revision}`.\n\n"
        "Ravel combines an independent native VCS, exact multi-repository Snapshots, "
        "local validation and coherent deployment, and verified offline exchange.\n\n"
        "### Built and checked profiles\n" + profiles +
        "\nCheck downloads with `SHA256SUMS`. The manifest records the compiled features and exact Git source. "
        "Docker, S3 credentials and host permissions are separate requirements. "
        "See the project README for the runnable examples and supported scope.\n", encoding="utf-8")
    before_cutoff()
    current = find_release(repo, version)
    if current is None:
        command("gh", "release", "create", version, "--repo", repo, "--verify-tag", "--draft",
                "--title", f"Ravel {version}", "--notes-file", str(notes))
        current = find_release(repo, version)
        require(current is not None and current["draft"], "GitHub did not retain the release draft")
    if not current["draft"]:
        validate_assets(repo, current, assets)
        print(current["html_url"])
        return
    missing = validate_assets(repo, current, assets, allow_missing=True)
    if missing:
        command("gh", "release", "upload", version, "--repo", repo,
                *(str(directory / name) for name in missing))
    draft = find_release(repo, version)
    require(draft is not None and draft["draft"], "refusing to alter an existing public release")
    validate_assets(repo, draft, assets)
    before_cutoff()
    command("gh", "release", "edit", version, "--repo", repo, "--draft=false", "--latest")
    published = find_release(repo, version)
    require(published is not None and not published["draft"], "the verified release is still not public")
    validate_assets(repo, published, assets)
    print(published["html_url"])



if __name__ == "__main__":
    operation = sys.argv[1]
    if operation == "select":
        select()
    elif operation == "inspect":
        inspect(Path(sys.argv[2]))
    elif operation == "publish":
        publish(Path(sys.argv[2]))
    else:
        raise SystemExit("unknown release evidence operation")
