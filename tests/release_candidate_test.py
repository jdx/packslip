"""Offline checks of the release script. No credentials or live releases needed."""

import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/release-candidate.py"
SPEC = importlib.util.spec_from_file_location("candidate", SCRIPT)
candidate = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(candidate)


class MetadataTests(unittest.TestCase):
    def setUp(self):
        self.data = {"schema": 2, "version": "1.6.0", "source_commit": "a" * 40, "run_id": 42,
                     "assets": {name: {"sha256": "b" * 64, "size": 17} for name in candidate.names("1.6.0")}}

    def test_exact_inventory_and_valid_metadata(self):
        self.assertEqual(len(self.data["assets"]), 18)
        self.assertEqual(candidate.validate(self.data, "1.6.0"), self.data)

    def test_bad_version_source_digest_size_and_missing_platform_fail(self):
        # Schema 1 is a map from before release branches. It never belongs to a
        # release that this script makes.
        for change in ({"version": "1.5.1"}, {"source_commit": "bad"}, {"run_id": True}, {"schema": 1}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                candidate.validate(self.data | change, "1.6.0")
        for change in ({"sha256": "B" * 64}, {"size": 0}, {"size": True}):
            data = copy.deepcopy(self.data)
            data["assets"][next(iter(data["assets"]))].update(change)
            with self.subTest(change=change), self.assertRaises(ValueError):
                candidate.validate(data, "1.6.0")
        self.data["assets"].pop("packslip-v1.6.0-windows-arm64.zip")
        with self.assertRaises(ValueError):
            candidate.validate(self.data, "1.6.0")

    def test_duplicate_metadata_keys_fail(self):
        with tempfile.TemporaryDirectory() as directory:
            file = Path(directory) / "release.json"
            file.write_text('{"schema": 2, "schema": 2}')
            with patch.object(candidate, "LOCK", file), self.assertRaisesRegex(ValueError, "duplicate"):
                candidate.load()

    def test_only_the_publishing_workflow_on_main_can_have_built_the_files(self):
        build = {"event": "workflow_dispatch", "head_branch": "main",
                 "head_repository": {"full_name": candidate.REPO}, "workflow_id": 3}
        workflow = {"path": ".github/workflows/release-plz.yml"}
        with patch.object(candidate, "api", side_effect=[build, workflow]):
            candidate.check_run(self.data)
        for change in ({"event": "pull_request"}, {"head_branch": "release/1.6.0"},
                       {"head_repository": {"full_name": "fork/packslip"}}):
            with self.subTest(change=change), self.assertRaises(ValueError), \
                    patch.object(candidate, "api", side_effect=[build | change, workflow]):
                candidate.check_run(self.data)
        with patch.object(candidate, "api", side_effect=[build, {"path": "other.yml"}]), self.assertRaises(ValueError):
            candidate.check_run(self.data)

    def test_local_bytes_are_checked_and_symlinks_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in self.data["assets"]:
                (root / name).write_bytes(b"candidate")
            original = candidate.files(root, "1.6.0")
            (root / "install.sh").write_bytes(b"tampered")
            self.assertNotEqual(original, candidate.files(root, "1.6.0"))
            (root / "install.sh").unlink()
            (root / "install.sh").symlink_to(root / "install.ps1")
            with self.assertRaises(ValueError):
                candidate.files(root, "1.6.0")

    def test_waiting_for_github_is_bounded_and_fails_closed(self):
        calls = []

        def check():
            calls.append(1)
            raise ValueError("wrong digest")

        with patch.object(candidate.time, "sleep") as delay, self.assertRaisesRegex(ValueError, "wrong digest"):
            candidate.eventually(check)
        self.assertEqual((len(calls), delay.call_count), (30, 29))


class ReleaseTests(unittest.TestCase):
    """Run the real script with real Git and a local fake forge.

    The script gets a made-up repository and an environment without the caller's
    credentials, so it can reach nothing even if another `gh` is found.
    """

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.checkout = self.root / "checkout"
        self.checkout.mkdir()
        self.script = self.root / "release-candidate.py"
        self.script.write_text(SCRIPT.read_text().replace('REPO = "jdx/packslip"', 'REPO = "example/widget"'))
        self.assertIn('REPO = "example/widget"', self.script.read_text())
        bin_dir = self.root / "bin"
        bin_dir.mkdir()
        shutil.copyfile(Path(__file__).parent / "fixtures/release-candidate/gh.py", bin_dir / "gh")
        (bin_dir / "gh").chmod(0o755)
        for tool in ("git", "python3"):
            (bin_dir / tool).symlink_to(sys.executable if tool == "python3" else shutil.which(tool))
        self.output = self.root / "output"
        self.state_file = self.root / "forge.json"
        self.environment = {
            "PATH": f"{bin_dir}:/usr/bin:/bin", "HOME": str(self.root), "GIT_CONFIG_NOSYSTEM": "1",
            "FAKE_GH_STATE": str(self.state_file), "GITHUB_RUN_ID": "42", "GITHUB_OUTPUT": str(self.output),
        }
        self.git("init", "--initial-branch=main", "-q")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.invalid")
        (self.checkout / "Cargo.toml").write_text('[package]\nversion = "1.5.1"\n')
        (self.checkout / "source.rs").write_text("build input")
        self.previous = self.commit("base")
        (self.checkout / "Cargo.toml").write_text('[package]\nversion = "1.6.0"\n')
        self.source = self.commit("chore: release v1.6.0")
        self.dist = self.root / "dist"
        self.dist.mkdir()
        for name in candidate.names("1.6.0"):
            (self.dist / name).write_bytes(f"original {name}".encode())
        self.bundle = self.root / "packslip.sigstore.json"
        self.bundle.write_text("signed")
        self.digest = hashlib.sha256(b"signed").hexdigest()
        self.notes = self.root / "notes"
        self.notes.mkdir()
        (self.notes / "title.txt").write_text("v1.6.0: a title\n")
        (self.notes / "notes.md").write_text("What changed\n")
        self.state_file.write_text(json.dumps({
            "calls": [], "release": None, "assets": {}, "published": ["v1.5.1"], "tags": {},
            "refs": {"heads/release/1.6.0": self.source, "tags/v1.5.1": self.previous,
                     "tags/v1": self.previous, "tags/v1.6.0-other": self.previous},
            "major_version": "1.5.1", "workflow": ".github/workflows/release-plz.yml",
            "run": {"event": "workflow_dispatch", "head_branch": "main", "workflow_id": 3,
                    "head_repository": {"full_name": "example/widget"}}}))

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.checkout, env=self.environment, text=True).strip()

    def commit(self, message):
        self.git("add", ".")
        self.git("commit", "-qm", message)
        return self.git("rev-parse", "HEAD")

    def state(self):
        return json.loads(self.state_file.read_text())

    def update(self, **changes):
        self.state_file.write_text(json.dumps(self.state() | changes))

    def cli(self, command, *args, success=True):
        result = subprocess.run([sys.executable, str(self.script), command, *args], cwd=self.checkout,
                                env=self.environment, text=True, capture_output=True)
        self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
        return result

    def pin(self):
        self.cli("pin", "--directory", str(self.dist))
        commit = self.commit("chore: pin the files of the release")
        self.update(refs=self.state()["refs"] | {"heads/release/1.6.0": commit})
        return commit

    def draft(self, **options):
        return self.cli("draft", "--directory", str(self.dist), "--bundle", str(self.bundle), **options)

    def publish(self, **options):
        return self.cli("publish", "--bundle-sha256", self.digest, "--notes", str(self.notes), **options)

    def writes(self):
        return [call for call in self.state()["calls"] if "-X" in call]

    def test_a_release_from_the_build_to_its_tags(self):
        self.assertEqual(self.cli("mode").stdout, "mode=build\n")
        commit = self.pin()
        self.assertEqual(self.cli("mode").stdout, "mode=ready\nrun-id=42\n")
        self.cli("files", "--directory", str(self.dist))
        self.assertFalse(self.writes())
        self.assertIn(f"bundle-sha256={self.digest}\n", self.draft().stdout)
        self.assertNotIn("tags/v1.6.0", self.state()["refs"])
        self.assertEqual(self.state()["release"]["target_commitish"], commit)
        self.assertEqual(len(self.state()["assets"]), 19)
        self.cli("ready", "--bundle-sha256", self.digest)
        self.cli("attested", "--directory", str(self.dist))
        verified = [call for call in self.state()["calls"] if call[:2] == ["attestation", "verify"]]
        self.assertEqual(len(verified), 18)
        # No tag may exist before the release is public.
        self.cli("tags", "--bundle-sha256", self.digest, success=False)
        self.publish()
        state = self.state()
        self.assertFalse(state["release"]["draft"])
        self.assertEqual((state["release"]["name"], state["release"]["body"]), ("v1.6.0: a title", "What changed\n"))
        self.assertEqual(state["make_latest"], "true")
        self.assertEqual(state["refs"]["tags/v1.6.0"], commit)
        self.cli("tags", "--bundle-sha256", self.digest)
        state = self.state()
        self.assertEqual(state["tags"][state["refs"]["tags/go/v1.6.0"]], commit)
        self.assertEqual(state["refs"]["tags/v1"], commit)

    def test_repeating_a_published_release_only_finishes_its_tags(self):
        commit = self.pin()
        self.draft()
        self.publish()
        self.update(fail_major_update=True)
        self.cli("tags", "--bundle-sha256", self.digest, success=False)
        self.assertEqual(self.state()["refs"]["tags/v1"], self.previous)
        assets = self.state()["assets"]
        self.update(calls=[])
        self.cli("ready", "--bundle-sha256", self.digest)
        self.publish()
        self.assertFalse(self.writes())
        self.cli("tags", "--bundle-sha256", self.digest)
        self.assertEqual(self.state()["refs"]["tags/v1"], commit)
        self.assertEqual(self.state()["assets"], assets)
        self.update(calls=[])
        self.cli("tags", "--bundle-sha256", self.digest)
        self.assertFalse(self.writes())
        self.draft(success=False)
        self.assertFalse(self.writes())

    def test_an_older_draft_of_this_version_is_filled_again(self):
        commit = self.pin()
        self.update(release={"id": 7, "tag_name": "v1.6.0", "draft": True, "target_commitish": "0" * 40},
                    assets={"install.sh": {"id": 99, "name": "install.sh", "size": 3, "digest": "sha256:old",
                                           "content": ""}}, asset_lag_after_upload=2)
        self.draft()
        state = self.state()
        self.assertEqual((state["release"]["id"], state["release"]["target_commitish"]), (7, commit))
        self.assertEqual(len(state["assets"]), 19)
        self.assertEqual(state["asset_lag_remaining"], 0)
        self.assertNotIn("tags/v1.6.0", state["refs"])

    def test_a_draft_that_answers_with_another_tag_keeps_its_files(self):
        self.pin()
        assets = {"preserved": {"id": 99}}
        self.update(release={"id": 7, "tag_name": "v1.6.0", "draft": True, "target_commitish": "0" * 40},
                    assets=assets, wrong_retarget_tag=True)
        self.assertIn("identity mismatch", self.draft(success=False).stderr)
        self.assertEqual(self.state()["assets"], assets)

    def test_a_wrong_map_stops_the_release_instead_of_building_again(self):
        self.pin()
        (self.checkout / "source.rs").write_text("changed after the build")
        self.commit("another commit")
        self.cli("mode", success=False)
        self.git("reset", "-q", "--hard", "HEAD^")
        (self.checkout / "source.rs").write_text("changed with the map")
        self.git("commit", "-qa", "--amend", "-m", "both")
        self.assertIn("ONLY", self.cli("mode", success=False).stderr)

    def test_a_commit_is_pinned_once(self):
        self.pin()
        self.cli("pin", "--directory", str(self.dist), success=False)

    def test_other_bytes_are_never_signed_or_published(self):
        self.pin()
        self.draft()
        (self.dist / "install.sh").write_bytes(b"tampered")
        for command in ("files", "attested"):
            self.cli(command, "--directory", str(self.dist), success=False)
        self.update(calls=[])
        self.draft(success=False)
        self.assertFalse(self.writes())
        assets = self.state()["assets"]
        assets["install.sh"]["digest"] = "sha256:" + hashlib.sha256(b"tampered").hexdigest()
        self.update(assets=assets)
        self.publish(success=False)
        self.assertTrue(self.state()["release"]["draft"])

    def test_another_packslip_or_a_missing_attestation_stops_the_release(self):
        self.pin()
        self.draft()
        self.cli("ready", "--bundle-sha256", "f" * 64, success=False)
        self.cli("ready", success=False)
        self.update(unattested="packslip-v1.6.0-darwin-arm64.tar.xz")
        self.cli("attested", "--directory", str(self.dist), success=False)

    def test_a_branch_that_moved_is_not_published(self):
        self.pin()
        self.draft()
        self.update(refs=self.state()["refs"] | {"heads/release/1.6.0": "e" * 40}, calls=[])
        self.draft(success=False)
        self.publish(success=False)
        self.assertFalse(self.writes())

    def test_an_existing_tag_is_never_reused(self):
        self.pin()
        self.draft()
        self.update(refs=self.state()["refs"] | {"tags/v1.6.0": self.previous}, calls=[])
        self.draft(success=False)
        self.publish(success=False)
        self.assertFalse(self.writes())
        self.update(release=self.state()["release"] | {"draft": False})
        self.assertIn("another commit", self.publish(success=False).stderr)

    def test_empty_notes_are_not_published(self):
        self.pin()
        self.draft()
        (self.notes / "notes.md").write_text("\n")
        self.publish(success=False)
        self.assertTrue(self.state()["release"]["draft"])

    def test_an_old_release_moves_no_alias_back(self):
        self.pin()
        self.draft()
        self.update(published=["v1.5.1", "v1.7.0"], major_version="1.7.0")
        self.publish()
        self.assertEqual(self.state()["make_latest"], "false")
        self.cli("tags", "--bundle-sha256", self.digest)
        self.assertEqual(self.state()["refs"]["tags/v1"], self.previous)
        self.assertIn("CURRENT_MAJOR=false\nCURRENT_LATEST=false\n", self.cli("freshness", "--tag", "v1.6.0").stdout)

    def test_freshness_is_asked_again_and_ignores_drafts(self):
        self.pin()
        self.draft()
        self.cli("freshness", "--tag", "v1.5.1")
        self.assertTrue(self.output.read_text().endswith("current-major=true\ncurrent-latest=true\n"))
        self.publish()
        self.cli("freshness", "--tag", "v1.5.1")
        self.assertTrue(self.output.read_text().endswith("current-major=false\ncurrent-latest=false\n"))

    def test_the_image_takes_only_the_published_executables(self):
        self.pin()
        self.draft()
        target = self.root / "image"
        target.mkdir()
        for arch in ("x64", "arm64"):
            shutil.copyfile(self.dist / f"packslip-v1.6.0-linux-{arch}", target / f"packslip-v1.6.0-linux-{arch}")
        self.cli("verify-image", "--directory", str(target), success=False)
        self.publish()
        self.cli("verify-image", "--directory", str(target))
        self.update(calls=[])
        (target / "packslip-v1.6.0-linux-x64").write_bytes(b"replaced")
        self.cli("verify-image", "--directory", str(target), success=False)
        self.assertFalse([call for call in self.state()["calls"] if call[0] == "attestation"])


if __name__ == "__main__":
    unittest.main()
