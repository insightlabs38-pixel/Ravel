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
import tempfile
import time
import tomllib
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
ORIGINAL_APACHE_LICENSE = "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"
DISTRIBUTION_FILES = {"LICENSE", "THIRD_PARTY_NOTICES.txt", "portable_demo.py", "QUICKSTART.md", "build-info.json"}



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


def check_source_version(version, revision):
    package = tomllib.loads(command("git", "show", f"{revision}:Cargo.toml"))["package"]
    lock = tomllib.loads(command("git", "show", f"{revision}:Cargo.lock"))
    require(package["name"] == "ravel" and "v" + package["version"] == version,
            "release version disagrees with the exact Cargo package")
    selected = [p["version"] for p in lock["package"]
                if p["name"] == "ravel" and "source" not in p]
    require(selected == [package["version"]], "release version disagrees with the exact Cargo.lock")
    if version != "v0.1.0":
        require(package.get("license") == "Apache-2.0", "release source lacks the required license declaration")


def before_cutoff():
    bound = datetime.datetime(2026, 12, 21, 18, tzinfo=datetime.timezone.utc)
    require(datetime.datetime.now(datetime.timezone.utc) < bound,
            "release publication is outside the authorized competition window")


def honor_final_freeze(not_before, version):
    if not_before is None:
        return
    require(version == "v0.2.0" and not_before == "2026-12-21T17:30:00Z",
            "only the pinned competition release can wait for its final freeze")
    start = datetime.datetime.fromisoformat(not_before)
    remaining = (start - datetime.datetime.now(datetime.timezone.utc)).total_seconds()
    if remaining > 0:
        require(remaining <= 20 * 60, "stage the final release request closer to the freeze")
        time.sleep(remaining)
    before_cutoff()


def require_after_final_freeze():
    floor = datetime.datetime(2026, 12, 21, 17, 30, tzinfo=datetime.timezone.utc)
    require(datetime.datetime.now(datetime.timezone.utc) >= floor,
            "v0.2.0 publication must wait for the exact final freeze")


def select():
    before_cutoff()
    require(os.environ["GITHUB_REF"] == "refs/heads/main", "request must run from public main")
    package_run = ""
    not_before = None
    rehearsal = False
    if os.environ["GITHUB_EVENT_NAME"] == "push":
        req = json.loads(Path(".github/ravel-release-request.json").read_text())
        require({"version", "revision"} <= set(req) <= {"version", "revision", "package_run", "not_before"},
                "release request fields do not match schema")
        package_run = req.get("package_run", "")
        not_before = req.get("not_before")
        selected = os.environ["GITHUB_SHA"] if req["revision"] == "event" else req["revision"]
        version, revision = checked_identity(req["version"], selected)
    else:
        version, revision = checked_identity(os.environ["REQUEST_VERSION"], os.environ["REQUEST_REVISION"])
        package_run = os.environ.get("REQUEST_PACKAGE_RUN", "")
        flag = os.environ.get("REQUEST_REHEARSAL") or "false"
        require(flag in ("true", "false"), "invalid release rehearsal selector")
        rehearsal = flag == "true"
        require(not rehearsal or (version == "v0.2.0" and not package_run),
                "a rehearsal must build all v0.2.0 profiles from fresh exact source")
    command("git", "merge-base", "--is-ancestor", revision, os.environ["GITHUB_SHA"])
    require(command("git", "rev-parse", f"{revision}^{{commit}}") == revision, "selected source is not the exact Commit")
    check_source_version(version, revision)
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
    honor_final_freeze(not_before, version)
    if version == "v0.2.0" and not rehearsal:
        require_after_final_freeze()
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as outputs:
        outputs.write(f"version={version}\nrevision={revision}\npackage_run={package_run}\n"
                      f"rehearsal={str(rehearsal).lower()}\n")


def sha256(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def evidence(directory, version, revision, name):
    target, profile, suffix = PROFILES[name]
    archive = directory / (f"ravel-{version}-{name}" + suffix)
    require(archive.is_file() and not archive.is_symlink() and archive.stat().st_size,
            f"missing archive for {name}")
    def read_manifest(open_member):
        with open_member("ravel/manifest.json") as stream:
            raw = stream.read(65537)
        require(len(raw) <= 65536, "package manifest exceeds limit")
        return json.loads(raw)

    current_package = version != "v0.1.0"
    if suffix == ".zip":
        with zipfile.ZipFile(archive) as opened:
            meta = read_manifest(opened.open)
            if current_package:
                files = [member.filename for member in opened.infolist() if not member.is_dir()]
                check_package_inventory(meta, files, opened.open, version, revision, target, profile)
    else:
        with tarfile.open(archive, "r:gz") as opened:
            def open_member(path):
                member = opened.getmember(path)
                require(member.isfile(), f"release package entry is not an ordinary file: {path}")
                stream = opened.extractfile(member)
                require(stream is not None, f"package file is unreadable: {path}")
                return stream
            meta = read_manifest(open_member)
            if current_package:
                files = [member.name for member in opened.getmembers() if not member.isdir()]
                check_package_inventory(meta, files, open_member, version, revision, target, profile)
    if meta.get("version") is not None:
        require("v" + meta["version"] == version, f"package version disagrees with release tag for {name}")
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


def check_package_inventory(meta, actual_paths, open_member, version, revision, target, profile):
    bare = version[1:]
    executable = "ravel.exe" if "-windows-" in target else "ravel"
    expected = DISTRIBUTION_FILES | {executable}
    require(meta.get("schema") == 2 and meta.get("version") == bare and
            meta.get("cli_version") == "ravel " + bare,
            "package manifest and executable version evidence disagree with the tag")
    require(set(meta["files"]) == expected and
            sorted(actual_paths) == sorted("ravel/" + name for name in expected | {"manifest.json"}),
            "package inventory does not match the versioned distribution")
    for name, recorded in meta["files"].items():
        with open_member("ravel/" + name) as stream:
            checksum = hashlib.sha256()
            count = 0
            for body in iter(lambda: stream.read(1 << 20), b""):
                count += len(body)
                require(count <= recorded["bytes"], f"package entry exceeds recorded size: {name}")
                checksum.update(body)
        require(count == recorded["bytes"] and count > 0 and checksum.hexdigest() == recorded["sha256"],
                f"package entry size or digest disagrees for {name}")
    require(meta["files"]["LICENSE"]["sha256"] == ORIGINAL_APACHE_LICENSE,
            "package does not preserve the unmodified Apache-2.0 license")
    with open_member("ravel/build-info.json") as stream:
        payload = stream.read(8193)
    require(len(payload) <= 8192, "build-info evidence exceeds limit")
    build = json.loads(payload)
    arch, _, operating_system, *_ = target.split("-")
    if operating_system == "darwin":
        operating_system = "macos"
    require((build["schema"], build["version"], build["revision"], build["arch"], build["os"], build["features"])
            == (1, bare, revision, arch, operating_system, meta["features"]),
            f"recorded executable build-info disagrees with the release for {target}/{profile}")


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
        before_cutoff()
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


def checked_package_set(directory, version, revision):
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
    if version == "v0.2.0":
        require(set(proof) == set(PROFILES), "v0.2.0 requires all six qualified package profiles")
    return proof, assets


def rehearse(directory):
    before_cutoff()
    require(os.environ.get("RELEASE_REHEARSAL") == "true"
            and os.environ["GITHUB_REF"] == "refs/heads/main"
            and os.environ["GITHUB_REPOSITORY"] == "insightlabs38-pixel/Ravel",
            "rehearsal must use the read-only route on main")
    version, revision = checked_identity(os.environ["RELEASE_VERSION"], os.environ["SOURCE_REVISION"])
    require(version == "v0.2.0", "rehearsal expects the final version identity")
    check_source_version(version, revision)
    proof, _ = checked_package_set(directory, version, revision)
    print(json.dumps({"rehearsal": True, "revision": revision, "version": version,
                      "profiles": proof, "published": False}, sort_keys=True))


def publish(directory):
    before_cutoff()
    require(os.environ["GITHUB_REF"] == "refs/heads/main", "publication requires main")
    version, revision = checked_identity(os.environ["RELEASE_VERSION"], os.environ["SOURCE_REVISION"])
    require(os.environ.get("RELEASE_REHEARSAL") == "false",
            "a release rehearsal cannot publish or create a tag")
    if version == "v0.2.0":
        require_after_final_freeze()
    repo = os.environ["GITHUB_REPOSITORY"]
    require(repo == "insightlabs38-pixel/Ravel", "publication targets the wrong repository")
    command("git", "merge-base", "--is-ancestor", revision, os.environ["GITHUB_SHA"])
    check_source_version(version, revision)
    proof, assets = checked_package_set(directory, version, revision)
    manifest = directory / "release-manifest.json"
    manifest.write_text(json.dumps({"schema": 1, "revision": revision, "version": version,
                                     "github_actions_run": os.environ.get("PACKAGE_RUN") or os.environ["GITHUB_RUN_ID"],
                                     "profiles": proof}, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    assets[manifest.name] = {"bytes": manifest.stat().st_size, "sha256": sha256(manifest)}
    checksum = directory / "SHA256SUMS"
    checksum.write_text("".join(f"{info['sha256']}  {name}\n" for name, info in sorted(assets.items())),
                        encoding="ascii")
    assets[checksum.name] = {"bytes": checksum.stat().st_size, "sha256": sha256(checksum)}
    notes = directory / "release-notes.md"
    downloads = f"https://github.com/{repo}/releases/download/{version}"
    profiles = "".join(
        f"- [{name}]({downloads}/{data['archive']}): `{data['target']}`, {data['profile']} profile.\n"
        for name, data in proof.items()
    )
    if version == "v0.2.0":
        narrative = command("git", "show", f"{revision}:packaging/release-notes/v0.2.0.md")
        require("Ravel v0.2.0" in narrative and len(narrative) >= 800,
                "the final version needs its prepared release notes at the exact revision")
    else:
        narrative = ("Ravel combines an independent native VCS, exact multi-repository Snapshots, "
                     "local validation and coherent deployment, and verified offline exchange.")
    notes.write_text(
        f"## Code Olympics Winter 2026 · Endurance\n\nExact source: `{revision}`.\n\n"
        + narrative + "\n\n### Built and checked profiles\n" + profiles
        + f"\n[SHA256SUMS]({downloads}/SHA256SUMS) · "
          f"[Release manifest]({downloads}/release-manifest.json). "
          "The manifest binds each checked archive to its platform, exact version, compiled features, and source.\n",
        encoding="utf-8",
    )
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
        before_cutoff()
        command("gh", "api", "--method", "POST", f"repos/{repo}/git/refs", "-f", f"ref=refs/tags/{version}",
                "-f", f"sha={revision}")
    tag = json.loads(command("gh", "api", refs_path))
    require(tag["object"]["type"] == "commit" and tag["object"]["sha"] == revision,
            "existing release tag resolves to a different revision")
    before_cutoff()
    print(reconcile_release(repo, version, revision, notes, directory, assets))



def exact_final_runs(repo, workflow, revision):
    query = urlencode({"branch": "main", "head_sha": revision, "per_page": "50"})
    raw = json.loads(command("gh", "api", f"repos/{repo}/actions/workflows/{workflow}/runs?{query}"))
    return [
        row for row in raw["workflow_runs"]
        if row["head_sha"] == revision and row["head_branch"] == "main"
        and row["head_repository"]["full_name"].casefold() == repo.casefold()
        and row["path"].split("@", 1)[0] == f".github/workflows/{workflow}"
        and row["event"] in ("push", "workflow_dispatch")
    ]


def final_run_pair(repo, revision):
    milestone_all = exact_final_runs(repo, "milestone.yml", revision)
    milestone_all = [x for x in milestone_all
                     if x["event"] == "workflow_dispatch"
                     and x["display_title"] == f"Milestone final-v020 · {revision}"]
    release_all = exact_final_runs(repo, "release.yml", revision)
    completed = lambda rows: [x for x in rows if x["status"] == "completed"]
    first = lambda rows: next((x for x in completed(rows) if x["conclusion"] == "success"), None)
    milestone, release = first(milestone_all), first(release_all)
    if milestone is None or release is None:
        return None
    unsuccessful = [row for row in completed(milestone_all + release_all)
                    if row["conclusion"] != "success"]
    return milestone, release, unsuccessful


# A successful rerun replaces the run-level conclusion in the listing.
# Retrieve immutable earlier attempts only after the final pair has passed.
FINAL_FAILURES = {"failure", "cancelled", "timed_out", "action_required",
                  "startup_failure", "stale", "skipped", "neutral"}


def tracked_attempts(repo, revision, runs):
    failures, unavailable = [], []
    for row in sorted(runs, key=lambda entry: entry["id"]):
        run = row["id"]
        latest = row.get("run_attempt", 1)
        for attempt in range(1, latest + 1):
            base = f"repos/{repo}/actions/runs/{run}/attempts/{attempt}"
            link = f"https://github.com/{repo}/actions/runs/{run}/attempts/{attempt}"
            if attempt == latest:
                status, result = row["status"], row["conclusion"]
            else:
                try:
                    detail = json.loads(command("gh", "api", base))
                except (subprocess.SubprocessError, ValueError):
                    unavailable.append(link)
                    continue
                if (detail.get("id"), detail.get("run_attempt"), detail.get("head_sha")) != (
                    run, attempt, revision
                ):
                    unavailable.append(link)
                    continue
                status, result = detail.get("status"), detail.get("conclusion")
            if status != "completed":
                unavailable.append(link)
                continue
            if result == "success":
                continue
            if result not in FINAL_FAILURES:
                unavailable.append(link)
                continue
            lanes = []
            try:
                job_list = json.loads(command("gh", "api", base + "/jobs?per_page=100"))
                jobs = job_list["jobs"]
                if job_list["total_count"] != len(jobs):
                    unavailable.append(link)
                for job in jobs:
                    if (job.get("run_id") == run and job.get("run_attempt", attempt) == attempt
                            and job.get("head_sha") == revision
                            and job.get("status") == "completed"
                            and job.get("conclusion") in FINAL_FAILURES - {"skipped", "neutral"}):
                        name = job["name"].translate({10: 32, 13: 32, 96: 32}).strip()
                        lanes.append((name, job["conclusion"]))
            except (subprocess.SubprocessError, ValueError, KeyError):
                unavailable.append(link)
            failures.append((run, attempt, result, link, lanes))
    return failures, unavailable


def published_fixture(repo, version, revision):
    tag = json.loads(command("gh", "api", f"repos/{repo}/git/ref/tags/{version}"))
    require(tag["object"]["sha"] == revision and tag["object"]["type"] == "commit",
            "published tag does not bind the frozen source")
    release = json.loads(command("gh", "api", f"repos/{repo}/releases/tags/{version}"))
    require(not release["draft"] and release["tag_name"] == version
            and f"Exact source: `{revision}`." in release["body"],
            "public release does not identify the frozen source")
    with tempfile.TemporaryDirectory() as scratch:
        target = Path(scratch)
        command("gh", "release", "download", version, "--repo", repo, "--dir", scratch,
                "--pattern", "release-manifest.json", "--pattern", "SHA256SUMS")
        manifest_path = target / "release-manifest.json"
        checksum_path = target / "SHA256SUMS"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        require(manifest["revision"] == revision and manifest["version"] == version
                and set(manifest["profiles"]) == set(PROFILES),
                "public package manifest does not identify all six frozen profiles")
        expected = {}
        for profile, value in manifest["profiles"].items():
            rust_target, build_profile, suffix = PROFILES[profile]
            name = f"ravel-{version}-{profile}{suffix}"
            require(value["archive"] == name and value["target"] == rust_target
                    and value["profile"] == build_profile
                    and value["package_manifest"]["version"] == version[1:],
                    "public manifest contains a mismatched package identity")
            expected[name] = {"sha256": value["sha256"], "bytes": value["bytes"]}
        expected[manifest_path.name] = {
            "sha256": sha256(manifest_path), "bytes": manifest_path.stat().st_size}
        actual = checksum_path.read_text(encoding="ascii").splitlines()
        require(actual == [f"{value['sha256']}  {name}" for name, value in sorted(expected.items())],
                "public checksum file disagrees with the complete manifest")
        expected[checksum_path.name] = {
            "sha256": sha256(checksum_path), "bytes": checksum_path.stat().st_size}
        validate_assets(repo, release, expected)
    return release, manifest


def record_final_qualification():
    before_cutoff()
    repo = os.environ["GITHUB_REPOSITORY"]
    require(repo == "insightlabs38-pixel/Ravel", "qualification record targets the wrong repository")
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8"))["workflow_run"]
    revision = command("git", "rev-parse", "HEAD")
    if (event["head_sha"] != revision or event["head_branch"] != "main"
            or event["head_repository"]["full_name"].casefold() != repo.casefold()):
        return
    request = json.loads(Path(".github/ravel-release-request.json").read_text(encoding="utf-8"))
    version = request["version"]
    if version != "v0.2.0" or request["revision"] not in ("event", revision):
        return
    checked_identity(version, revision)
    check_source_version(version, revision)
    pair = final_run_pair(repo, revision)
    if pair is None:
        # The other authorized workflow's completion will produce its own
        # event. Do not wait on, restart, or repeatedly query a running job.
        return
    milestone, packaging, rejected = pair
    record, manifest = published_fixture(repo, version, revision)
    begin = "<!-- ravel-final-qualification:start -->"
    if begin in record["body"]:
        return
    archive_run = manifest["github_actions_run"]
    require(re.fullmatch(r"[1-9][0-9]{0,19}", str(archive_run)), "invalid recorded package run ID")
    lines = [
        begin, "### Final qualification record", "",
        f"- Exact frozen source: `{revision}`.",
        f"- [Integrated Linux milestone](https://github.com/{repo}/actions/runs/{milestone['id']}): passed.",
        f"- [Release publication](https://github.com/{repo}/actions/runs/{packaging['id']}): passed.",
        f"- [Qualified package outputs](https://github.com/{repo}/actions/runs/{archive_run}): all six downloadable profiles matched their manifest and checksums.",
        "",
        "| Qualified profile | Native target | Build |", "| --- | --- | --- |",
    ]
    for name, info in manifest["profiles"].items():
        lines.append(f"| `{name}` | `{info['target']}` | {info['profile']} |")
    lines.append("")
    attempts, unavailable = tracked_attempts(repo, revision, [milestone, packaging, *rejected])
    if attempts:
        lines.append("Earlier unsuccessful attempts of this exact source remain available:")
        for run, attempt, outcome, link, lanes in attempts:
            labels = ", ".join(f"`{name}` ({status})" for name, status in lanes)
            suffix = f"; affected lanes: {labels}." if labels else "."
            lines.append(f"- [Run {run}, attempt {attempt}]({link}): {outcome}{suffix}")
    elif not unavailable:
        lines.append("No unsuccessful final milestone or package workflow attempts were recorded at publication.")
    if unavailable:
        lines.append("GitHub did not provide complete attempt or lane details for "
                     + ", ".join(f"[one attempt]({link})" for link in sorted(set(unavailable))) + ".")
    lines.extend(["", "<!-- ravel-final-qualification:end -->", ""])
    main = json.loads(command("gh", "api", f"repos/{repo}/git/ref/heads/main"))
    require(main["object"]["sha"] == revision, "main changed after the release freeze")
    current = release_by_id(repo, release_id(record))
    require(current["tag_name"] == version and not current["draft"] and current["body"] == record["body"],
            "release notes changed before qualification reconciliation")
    before_cutoff()
    # Update only the already-authorized release's public evidence, never
    # the asset bytes, tag, source commit, or another record.
    updated = json.loads(command(
        "gh", "api", "--method", "PATCH", f"repos/{repo}/releases/{release_id(record)}",
        "-f", "body=" + record["body"].rstrip() + "\n\n" + "\n".join(lines)))
    require(release_id(updated) == release_id(record) and begin in updated["body"],
            "GitHub did not confirm the durable qualification note")


if __name__ == "__main__":
    operation = sys.argv[1]
    if operation == "select":
        select()
    elif operation == "inspect":
        inspect(Path(sys.argv[2]))
    elif operation == "publish":
        publish(Path(sys.argv[2]))
    elif operation == "rehearse":
        rehearse(Path(sys.argv[2]))
    elif operation == "final-receipt":
        record_final_qualification()
    else:
        raise SystemExit("unknown release evidence operation")
