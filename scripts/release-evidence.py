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
from urllib.parse import urlencode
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
    package_run = ""
    if os.environ["GITHUB_EVENT_NAME"] == "push":
        req = json.loads(Path(".github/ravel-release-request.json").read_text())
        require({"version", "revision"} <= set(req) <= {"version", "revision", "package_run"},
                "release request fields do not match schema")
        package_run = req.get("package_run", "")
        selected = os.environ["GITHUB_SHA"] if req["revision"] == "event" else req["revision"]
        version, revision = checked_identity(req["version"], selected)
    else:
        version, revision = checked_identity(os.environ["REQUEST_VERSION"], os.environ["REQUEST_REVISION"])
        package_run = os.environ.get("REQUEST_PACKAGE_RUN", "")
    command("git", "merge-base", "--is-ancestor", revision, os.environ["GITHUB_SHA"])
    require(command("git", "rev-parse", f"{revision}^{{commit}}") == revision, "selected source is not the exact Commit")
    if package_run:
        require(isinstance(package_run, str) and re.fullmatch(r"[1-9][0-9]{0,19}", package_run),
                "artifact donor run ID must be a literal decimal ID")
        repo = os.environ["GITHUB_REPOSITORY"]
        require(repo == "insightlabs38-pixel/Ravel", "artifact donor must be in this repository")
        run = json.loads(command("gh", "api", f"repos/{repo}/actions/runs/{package_run}"))
        require(run["head_sha"] == revision and run["status"] == "completed" and
                run["path"].split("@", 1)[0] == ".github/workflows/release.yml" and
                run["event"] in ("push", "workflow_dispatch") and
                run["head_repository"]["full_name"].casefold() == repo.casefold(),
                "artifact donor is not the exact completed trusted release workflow")
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as outputs:
        outputs.write(f"version={version}\nrevision={revision}\npackage_run={package_run}\n")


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


def find_release(repo, version, revision):
    # List can omit a newly created draft. Use it only for discovery of an
    # earlier attempt; carry the exact ID in the creation API response forward.
    pages = json.loads(command("gh", "api", "--paginate", "--slurp",
                               f"repos/{repo}/releases?per_page=100"))
    marker = f"Exact source: `{revision}`."
    matches = [item for page in pages for item in page
               if item["tag_name"] == version or (
                   item["draft"] and item["tag_name"].startswith("untagged-") and
                   item["name"] == f"Ravel {version}" and marker in (item["body"] or ""))]
    require(len(matches) <= 1, "GitHub returned competing releases for one version")
    return matches[0] if matches else None


def release_id(release):
    ident = release["id"]
    require(type(ident) is int and ident > 0, "invalid GitHub release identity")
    return ident


def release_by_id(repo, ident):
    release = json.loads(command("gh", "api", f"repos/{repo}/releases/{ident}"))
    require(release_id(release) == ident, "GitHub returned a different release identity")
    return release


def upload_one(repo, ident, release, path):
    expected_url = f"https://uploads.github.com/repos/{repo}/releases/{ident}/assets"
    require(release["upload_url"].split("{", 1)[0].casefold() == expected_url.casefold(),
            "GitHub asset upload destination disagrees with the exact release")
    endpoint = expected_url + "?" + urlencode({"name": path.name})
    # Read the credential header from stdin so it is not in command errors
    # or exposed in the process argument list.
    upload = subprocess.run(
        ["curl", "--fail-with-body", "--silent", "--show-error", "--max-time", "150",
         "--request", "POST", "--header", "Content-Type: application/octet-stream",
         "--header", "X-GitHub-Api-Version: 2022-11-28", "--header", "@-",
         "--data-binary", "@" + str(path), endpoint],
        input="Authorization: Bearer " + os.environ["GH_TOKEN"] + "\n",
        capture_output=True, text=True, timeout=160,
    )
    require(upload.returncode == 0, f"GitHub rejected upload of {path.name}: {upload.stderr.strip()}")
    result = json.loads(upload.stdout)
    require(result["name"] == path.name and result["state"] == "uploaded",
            "GitHub did not finish the requested exact asset upload")


def reconcile_release(repo, version, revision, notes, directory, assets):
    current = find_release(repo, version, revision)
    if current is None:
        # REST creation returns the exact release ID including for a draft.
        # Do not depend on rediscovering it in the list or by a public tag.
        current = json.loads(command(
            "gh", "api", "--method", "POST", f"repos/{repo}/releases",
            "-f", f"tag_name={version}", "-f", f"target_commitish={revision}",
            "-f", f"name=Ravel {version}", "-F", f"body=@{notes}",
            "-F", "draft=true", "-F", "prerelease=false",
        ))
        require(current["draft"], "GitHub did not create a private release draft")
    ident = release_id(current)
    if not current["draft"]:
        require(current["tag_name"] == version, "GitHub returned a different public tag")
        validate_assets(repo, current, assets)
        return current["html_url"]

    require((current["tag_name"] == version or current["tag_name"].startswith("untagged-"))
            and current["name"] == f"Ravel {version}"
            and f"Exact source: `{revision}`." in (current["body"] or ""),
            "refusing to upload to a draft that does not name this exact version and source")
    for name in validate_assets(repo, current, assets, allow_missing=True):
        before_cutoff()
        upload_one(repo, ident, current, directory / name)

    draft = release_by_id(repo, ident)
    require(draft["draft"], "refusing to alter an existing public release")
    validate_assets(repo, draft, assets)
    before_cutoff()
    published = json.loads(command(
        "gh", "api", "--method", "PATCH", f"repos/{repo}/releases/{ident}",
        "-F", "draft=false", "-f", f"tag_name={version}", "-f", "make_latest=true"))
    require(release_id(published) == ident and not published["draft"] and
            published["tag_name"] == version, "the verified release is still not public")
    validate_assets(repo, published, assets)
    return published["html_url"]


def validate_assets(repo, release, expected, allow_missing=False):
    objects = release["assets"]
    uploaded = {x["name"]: x for x in objects if x["state"] == "uploaded"}
    require(len(uploaded) == len(objects), "release contains an unfinished or duplicate asset")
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
                                     "github_actions_run": os.environ.get("PACKAGE_RUN") or os.environ["GITHUB_RUN_ID"],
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
    print(reconcile_release(repo, version, revision, notes, directory, assets))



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
