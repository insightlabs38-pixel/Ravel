#!/usr/bin/env python3
"""Offline regression tests for exact release identity and draft reconciliation."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest
import zipfile
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("release_evidence", Path(__file__).with_name("release-evidence.py"))
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)
REPO = "insightlabs38-pixel/Ravel"
VERSION = "v0.1.0"
REVISION = "a" * 64
DIGEST = "b" * 64
ASSET = {"name":"SHA256SUMS", "id":8, "state":"uploaded", "size":3, "digest":"sha256:" + DIGEST}
EXPECTED = {"SHA256SUMS":{"bytes":3, "sha256":DIGEST}}


def draft(*, tag=VERSION, assets=()):
    return {"id": 712, "tag_name": tag, "name": f"Ravel {VERSION}",
            "body": f"Exact source: `{REVISION}`.", "draft": True,
            "assets": list(assets),
            "html_url": f"https://github.com/{REPO}/releases/tag/{VERSION}"}


class ReleaseProtocol(unittest.TestCase):
    def reconcile(self, directory):
        return release.reconcile_release(REPO, VERSION, REVISION, directory / "notes.md",
                                         directory, EXPECTED)

    def test_post_response_is_authoritative_when_draft_list_is_empty(self):
        pending = draft(tag="untagged-abc")
        complete = draft(tag="untagged-abc", assets=[ASSET])
        public = dict(complete, tag_name=VERSION, draft=False)
        with tempfile.TemporaryDirectory() as path, patch.object(release, "before_cutoff"), \
             patch.object(release, "find_release", return_value=None) as find, \
             patch.object(release, "command", side_effect=[
                 json.dumps(pending), json.dumps(public)]) as api, \
             patch.object(release, "release_by_id", return_value=complete) as read, \
             patch.object(release, "upload_one") as upload:
            root = Path(path)
            self.assertEqual(self.reconcile(root), public["html_url"])
            find.assert_called_once_with(REPO, VERSION, REVISION)
            read.assert_called_once_with(REPO, pending["id"])
            upload.assert_called_once_with(REPO, pending["id"], pending, root / ASSET["name"])
            self.assertIn(f"repos/{REPO}/releases/{pending['id']}", api.call_args_list[1].args)

    def test_mismatched_draft_cannot_be_taken_over(self):
        other = dict(draft(), body="different source")
        with tempfile.TemporaryDirectory() as path, \
             patch.object(release, "find_release", return_value=other), \
             patch.object(release, "upload_one") as upload:
            with self.assertRaisesRegex(ValueError, "exact version and source"):
                self.reconcile(Path(path))
            upload.assert_not_called()

    def test_published_version_is_immutable_and_requires_identical_assets(self):
        with tempfile.TemporaryDirectory() as path, \
             patch.object(release, "command") as api, \
             patch.object(release, "find_release", return_value=dict(draft(), draft=False)):
            with self.assertRaisesRegex(ValueError, "inventory differs"):
                self.reconcile(Path(path))
            api.assert_not_called()

    def test_reused_artifacts_must_come_from_exact_completed_workflow(self):
        with tempfile.TemporaryDirectory() as path, patch.object(release, "before_cutoff"), \
             patch.object(release, "check_source_version"), \
             patch.dict(os.environ, {
                 "GITHUB_REF":"refs/heads/main", "GITHUB_EVENT_NAME":"workflow_dispatch",
                 "GITHUB_REPOSITORY":REPO, "GITHUB_SHA":REVISION,
                 "REQUEST_VERSION":VERSION,"REQUEST_REVISION":REVISION,
                 "REQUEST_PACKAGE_RUN":"123", "GITHUB_OUTPUT":str(Path(path)/"outputs")}), \
             patch.object(release, "command", side_effect=["", REVISION, json.dumps({
                 "head_sha": "c"*64, "status":"completed", "event":"push",
                 "path":".github/workflows/release.yml", "head_repository":{"full_name":REPO}
             })]):
            with self.assertRaisesRegex(ValueError, "exact completed trusted release"):
                release.select()
            self.assertFalse((Path(path)/"outputs").exists())


    def test_expiry_during_draft_lookup_refuses_to_create_a_release(self):
        with tempfile.TemporaryDirectory() as path, \
             patch.object(release, "find_release", return_value=None), \
             patch.object(release, "before_cutoff", side_effect=ValueError("window closed")), \
             patch.object(release, "command") as api:
            with self.assertRaisesRegex(ValueError, "window closed"):
                self.reconcile(Path(path))
            api.assert_not_called()

    def test_expiry_after_checking_main_refuses_to_create_a_tag(self):
        ref = {"object": {"type": "commit", "sha": REVISION}}
        narrative = "Ravel v0.2.0\n" + ("Verified release notes. " * 80)
        with tempfile.TemporaryDirectory() as path, \
             patch.object(release, "before_cutoff", side_effect=[None, ValueError("window closed")]), \
             patch.object(release, "require_after_final_freeze"), \
             patch.object(release, "check_source_version"), \
             patch.object(release, "checked_package_set", return_value=({}, {})), \
             patch.object(release.subprocess, "run",
                          return_value=type("Probe", (), {"returncode": 1, "stderr": "HTTP 404"})()), \
             patch.object(release, "reconcile_release") as reconcile, \
             patch.object(release, "command", side_effect=["", narrative, json.dumps(ref)]) as api, \
             patch.dict(os.environ, {
                 "GITHUB_REF": "refs/heads/main", "GITHUB_REPOSITORY": REPO,
                 "GITHUB_SHA": REVISION, "GITHUB_RUN_ID": "123",
                 "RELEASE_VERSION": "v0.2.0", "SOURCE_REVISION": REVISION,
                 "RELEASE_REHEARSAL": "false", "PACKAGE_RUN": "",
             }):
            with self.assertRaisesRegex(ValueError, "window closed"):
                release.publish(Path(path))
            self.assertTrue((Path(path) / "release-notes.md").exists())
            self.assertEqual(api.call_count, 3)
            self.assertFalse(any("POST" in call.args for call in api.call_args_list))
            reconcile.assert_not_called()

    def test_rehearsal_is_selected_without_the_final_freeze_guard(self):
        with tempfile.TemporaryDirectory() as path, patch.object(release, "before_cutoff"), \
             patch.object(release, "check_source_version"), \
             patch.object(release, "require_after_final_freeze") as freeze, \
             patch.object(release, "command", side_effect=["", REVISION]), \
             patch.dict(os.environ, {
                 "GITHUB_REF":"refs/heads/main", "GITHUB_EVENT_NAME":"workflow_dispatch",
                 "GITHUB_SHA":REVISION, "REQUEST_VERSION":"v0.2.0",
                 "REQUEST_REVISION":REVISION, "REQUEST_REHEARSAL":"true",
                 "REQUEST_PACKAGE_RUN":"", "GITHUB_OUTPUT":str(Path(path) / "outputs")}):
            release.select()
            self.assertIn("rehearsal=true", (Path(path) / "outputs").read_text())
            freeze.assert_not_called()

    def test_rehearsal_can_never_use_the_publication_entry_point(self):
        with patch.object(release, "before_cutoff"), patch.object(release, "command") as api, \
             patch.dict(os.environ, {"GITHUB_REF":"refs/heads/main", "SOURCE_REVISION":REVISION,
                                     "RELEASE_VERSION":"v0.2.0", "RELEASE_REHEARSAL":"true"}):
            with self.assertRaisesRegex(ValueError, "cannot publish or create a tag"):
                release.publish(Path("unused"))
            api.assert_not_called()

    def test_rehearsal_admits_six_profiles_without_tag_or_release_calls(self):
        profiles = {name: {"name": name} for name in release.PROFILES}
        with patch.object(release, "before_cutoff"), patch.object(release, "command") as api, \
             patch.object(release, "check_source_version") as version, \
             patch.object(release, "checked_package_set", return_value=(profiles, {})) as package, \
             patch.object(release, "print", create=True) as report, \
             patch.dict(os.environ, {"GITHUB_REF":"refs/heads/main", "GITHUB_REPOSITORY":REPO,
                                     "SOURCE_REVISION":REVISION, "RELEASE_VERSION":"v0.2.0",
                                     "RELEASE_REHEARSAL":"true"}):
            release.rehearse(Path("dist"))
            version.assert_called_once_with("v0.2.0", REVISION)
            package.assert_called_once_with(Path("dist"), "v0.2.0", REVISION)
            self.assertFalse(json.loads(report.call_args.args[0])["published"])
            api.assert_not_called()


class PackageIdentity(unittest.TestCase):
    def assemble(self, target_dir, *, version="0.2.0", cli="ravel 0.2.0", reported="0.2.0",
                 incomplete=False, damaged=False):
        target = "x86_64-pc-windows-msvc"
        features = ["backend", "s3", "signing", "windows-host"]
        payload = {
            "ravel.exe": b"fixture bytes; not an executable",
            "LICENSE": (Path(__file__).parent.parent / "LICENSE").read_bytes(),
            "THIRD_PARTY_NOTICES.txt": b"fixture attribution",
            "QUICKSTART.md": b"fixture instructions",
            "portable_demo.py": b"# fixture demonstration",
            "build-info.json": json.dumps({
                "schema": 1, "version": reported, "revision": REVISION,
                "arch": "x86_64", "os": "windows", "features": features,
            }).encode(),
        }
        meta = {
            "schema": 2, "version": version, "cli_version": cli, "revision": REVISION,
            "target": target, "profile": "release-full", "features": features,
            "files": {name: {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
                      for name, data in payload.items()},
        }
        if incomplete:
            del payload["LICENSE"]
        if damaged:
            payload["THIRD_PARTY_NOTICES.txt"] += b" changed after manifest"
        with zipfile.ZipFile(target_dir / "ravel-v0.2.0-windows-x64-full.zip", "w") as f:
            for name, data in payload.items():
                f.writestr("ravel/" + name, data)
            f.writestr("ravel/manifest.json", json.dumps(meta))

    def inspect(self, folder):
        return release.evidence(folder, "v0.2.0", REVISION, "windows-x64-full")

    def test_versioned_inventory_needs_all_exact_package_evidence(self):
        cases = [
            ({"version": "0.1.0"}, "manifest and executable version"),
            ({"cli": "ravel 0.1.0"}, "manifest and executable version"),
            ({"reported": "0.1.0"}, "recorded executable build-info"),
            ({"incomplete": True}, "package inventory"),
            ({"damaged": True}, "entry exceeds recorded size"),
        ]
        for args, message in cases:
            with self.subTest(args=args), tempfile.TemporaryDirectory() as path:
                directory = Path(path)
                self.assemble(directory, **args)
                with self.assertRaisesRegex(ValueError, message):
                    self.inspect(directory)
        with tempfile.TemporaryDirectory() as path:
            directory = Path(path)
            self.assemble(directory)
            result = self.inspect(directory)
            self.assertEqual(result["package_manifest"]["version"], "0.2.0")
            self.assertEqual(result["target"], "x86_64-pc-windows-msvc")
            self.assertIn("windows-host", result["features"])

    def test_exact_source_version_must_match_both_toml_files(self):
        cargo = '[package]\nname = "ravel"\nversion = "0.2.0"\nlicense = "Apache-2.0"'
        old = '[[package]]\nname = "ravel"\nversion = "0.1.0"'
        current = old.replace("0.1.0", "0.2.0")
        with patch.object(release, "command", side_effect=[cargo, old]):
            with self.assertRaisesRegex(ValueError, "Cargo.lock"):
                release.check_source_version("v0.2.0", REVISION)
        with patch.object(release, "command", side_effect=[cargo, current]):
            with self.assertRaisesRegex(ValueError, "exact Cargo package"):
                release.check_source_version("v0.1.0", REVISION)
        with patch.object(release, "command", side_effect=[cargo, current]):
            release.check_source_version("v0.2.0", REVISION)


class FinalQualification(unittest.TestCase):
    def run_row(self, id, title, status="completed", conclusion="success"):
        return {"id": id, "display_title": title, "status": status,
                "conclusion": conclusion, "event": "workflow_dispatch"}

    def test_milestone_for_another_revision_does_not_authorize_receipt(self):
        packaging = self.run_row(3, "Versioned Ravel release")
        other = self.run_row(1, "Milestone final-v020 · " + "c" * 64)
        with patch.object(release, "exact_final_runs", side_effect=[[other], [packaging]]):
            self.assertIsNone(release.final_run_pair(REPO, REVISION))

    def test_pending_milestone_does_not_authorize_receipt(self):
        pending = self.run_row(1, f"Milestone final-v020 · {REVISION}", "in_progress", None)
        packaging = self.run_row(3, "Versioned Ravel release")
        with patch.object(release, "exact_final_runs", side_effect=[[pending], [packaging]]):
            self.assertIsNone(release.final_run_pair(REPO, REVISION))

    def test_two_successes_preserve_earlier_red_final_attempt(self):
        red = self.run_row(1, f"Milestone final-v020 · {REVISION}", conclusion="failure")
        green = self.run_row(2, f"Milestone final-v020 · {REVISION}")
        packaging = self.run_row(3, "Versioned Ravel release")
        with patch.object(release, "exact_final_runs", side_effect=[[green, red], [packaging]]):
            self.assertEqual(release.final_run_pair(REPO, REVISION), (green, packaging, [red]))


    def test_failed_lane_from_successful_rerun_stays_in_durable_record(self):
        main = dict(self.run_row(6, "Versioned Ravel release"), run_attempt=2)
        prior = {"id": 6, "run_attempt": 1, "head_sha": REVISION,
                 "status": "completed", "conclusion": "failure"}
        jobs = {"total_count": 3, "jobs": [
            {"name": "Windows ARM64", "run_id": 6, "head_sha": REVISION,
             "status": "completed", "conclusion": "failure"},
            {"name": "Expected downstream skip", "run_id": 6, "run_attempt": 1, "head_sha": REVISION,
             "status": "completed", "conclusion": "skipped"},
            {"name": "Unrelated revision", "run_id": 6, "run_attempt": 1, "head_sha": "c" * 64,
             "status": "completed", "conclusion": "failure"},
        ]}
        with patch.object(release, "command", side_effect=[json.dumps(prior), json.dumps(jobs)]) as api:
            attempts, unavailable = release.tracked_attempts(REPO, REVISION, [main])
        self.assertEqual(unavailable, [])
        self.assertEqual(attempts, [(6, 1, "failure",
                                    f"https://github.com/{REPO}/actions/runs/6/attempts/1",
                                    [("Windows ARM64", "failure")])])
        self.assertEqual(api.call_count, 2)
        self.assertTrue(all("attempts/1" in call.args[-1] for call in api.call_args_list))

    def test_missing_immutable_history_is_not_reported_as_green(self):
        main = dict(self.run_row(6, "Versioned Ravel release"), run_attempt=2)
        wrong = {"id": 6, "run_attempt": 1, "head_sha": "c" * 64,
                 "status": "completed", "conclusion": "failure"}
        with patch.object(release, "command", return_value=json.dumps(wrong)) as api:
            attempts, unavailable = release.tracked_attempts(REPO, REVISION, [main])
        self.assertEqual(attempts, [])
        self.assertEqual(unavailable, [f"https://github.com/{REPO}/actions/runs/6/attempts/1"])
        api.assert_called_once()

    def test_first_time_success_needs_no_attempt_api(self):
        with patch.object(release, "command") as api:
            self.assertEqual(release.tracked_attempts(REPO, REVISION, [self.run_row(6, "release")]), ([], []))
        api.assert_not_called()


if __name__ == "__main__":
    unittest.main()
