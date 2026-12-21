#!/usr/bin/env python3
"""Offline regression tests for exact release identity and draft reconciliation."""
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest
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


if __name__ == "__main__":
    unittest.main()
