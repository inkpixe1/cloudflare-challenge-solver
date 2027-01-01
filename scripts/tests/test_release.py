"""Run on remote CI. External GitHub/registry writes are mocked."""
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import release


REPO = "inkpixe1/cloudflare-challenge-solver"
IMAGE = "ghcr.io/" + REPO
COMMIT = "a" * 40
ENGINE = "b" * 40
DIGEST = "sha256:" + "c" * 64
CHILDREN = {"amd64": "sha256:" + "d" * 64, "arm64": "sha256:" + "e" * 64}


def metadata(tag="v1.2.1"):
    return {"tag": tag, "version": tag[1:], "prerelease": "-" in tag,
            "repository": REPO, "image": IMAGE, "wrapper_revision": COMMIT,
            "engine_revision": ENGINE, "source_date_epoch": 1700000000}


def published(tag, **kwargs):
    return {"tag_name": tag, "draft": False, "prerelease": "-" in tag,
            "published_at": "2027-01-01T00:00:00Z", **kwargs}


def index(digest=DIGEST):
    return {"digest": digest, "manifest": {"manifests": [
        {"digest": CHILDREN[arch], "platform": {"os": "linux", "architecture": arch}}
        for arch in release.ARCHITECTURES]}}


def artifacts(directory, meta):
    for arch in release.ARCHITECTURES:
        path = Path(directory) / ("solver-image-" + arch)
        path.mkdir()
        (path / f"solver-{arch}.tar.gz").write_bytes(("fixture-" + arch).encode())
        release.write_json(path / "image-inspect.json", [{
            "Architecture": arch, "Os": "linux", "Id": CHILDREN[arch], "Config": {"Labels": {
                "org.opencontainers.image.version": meta["version"],
                "org.opencontainers.image.revision": meta["wrapper_revision"],
                "io.inkpixe1.solver.engine.revision": meta["engine_revision"],
            }}}])
        release.write_json(path / "version.json", {
            "wrapper_version": meta["version"], "wrapper_revision": meta["wrapper_revision"],
            "engine": {"revision": meta["engine_revision"], "architecture": arch,
                       "binary_sha256": "f" * 64}})


class VersionPolicyTests(unittest.TestCase):
    def test_valid_versions_and_prereleases(self):
        self.assertEqual(release.parse_tag("v1.10.0"), ((1, 10, 0), None))
        self.assertEqual(release.parse_tag("v2.0.0-rc.1"), ((2, 0, 0), "rc.1"))

    def test_invalid_versions_fail_before_external_operations(self):
        for tag in ("vfoo", "1.2.3", "v01.2.3", "v1.2.03", "v1.2.3-rc.01", "v1.2.3+build", "v1.2.3\ninjected=value", "v1.2", "v1.2.3-", "v1.2.3-" + "a" * 64):
            with self.subTest(tag=tag), patch.object(release, "git") as git:
                with self.assertRaises(ValueError):
                    release.prepare(tag, "unused.json")
                git.assert_not_called()

    def test_stable_selection_uses_semver_instead_of_date_or_current_tag(self):
        entries = [published("v1.9.0"), published("v1.10.0"), published("v9.0.0-rc.1"),
                   published("v5.0.0", draft=True), published("v8.0.0", prerelease=True),
                   published("v7.0.0", published_at=None), published("vbad")]
        self.assertEqual([item[1]["tag_name"] for item in release.stable_releases(entries)], ["v1.10.0", "v1.9.0"])

    def test_publication_refuses_local_execution(self):
        with patch.dict(os.environ, {"GITHUB_ACTIONS": "", "RUNNER_ENVIRONMENT": ""}), patch.object(release, "command") as command:
            with self.assertRaisesRegex(ValueError, "GitHub-hosted"):
                release.sync_latest()
            command.assert_not_called()

    def test_release_must_be_merged_into_main(self):
        with patch.object(release, "git", return_value=COMMIT), patch.object(release, "command", side_effect=subprocess.CalledProcessError(1, "git")), patch.object(release, "api") as api:
            with self.assertRaises(subprocess.CalledProcessError):
                release.prepare("v1.2.1", "unused.json")
            api.assert_not_called()

    def test_complete_published_release_skips_rebuilding(self):
        meta = metadata()
        assets = [{"name": name} for name in ("solver-amd64.tar.gz", "solver-arm64.tar.gz", "deployment.tar.gz", "release-manifest.json", "SHA256SUMS")]
        existing = published(meta["tag"], assets=assets)
        with tempfile.TemporaryDirectory() as directory, patch.object(release, "git", side_effect=[COMMIT, COMMIT, ENGINE, "1700000000"]), patch.object(release, "command"), patch.object(release, "repository", return_value=REPO), patch.object(release, "api", return_value=existing), patch.object(release, "release_manifest", return_value={**meta, "digest": DIGEST}), patch.object(release, "inspect_manifest", return_value=index()):
            path = Path(directory) / "meta.json"
            release.prepare(meta["tag"], path)
            self.assertTrue(json.loads(path.read_text())["already_published"])

    def test_changed_public_version_is_rejected(self):
        expected = metadata()
        for field in ("tag", "version", "image", "wrapper_revision", "engine_revision"):
            with self.subTest(field=field):
                changed = {**expected, "digest": DIGEST, field: "different"}
                with self.assertRaises(ValueError):
                    release.same_identity(changed, expected)


class RegistryTests(unittest.TestCase):
    def test_version_alias_cannot_be_overwritten(self):
        with patch.object(release, "inspect_manifest", return_value=index("sha256:" + "0" * 64)), patch.object(release, "command") as command:
            with self.assertRaisesRegex(ValueError, "overwrite"):
                release.alias(IMAGE, "v1.2.1", DIGEST)
            command.assert_not_called()

    def test_identical_alias_is_idempotent(self):
        with patch.object(release, "inspect_manifest", return_value=index()), patch.object(release, "command") as command:
            release.alias(IMAGE, "v1.2.1", DIGEST)
            command.assert_not_called()

    def test_new_alias_uses_index_digest_and_verifies_result(self):
        with patch.object(release, "inspect_manifest", side_effect=[None, index()]), patch.object(release, "command") as command:
            release.alias(IMAGE, "v1.2.1", DIGEST)
            command.assert_called_once_with("docker", "buildx", "imagetools", "create", "--tag", IMAGE + ":v1.2.1", IMAGE + "@" + DIGEST)

    def test_missing_or_duplicate_architecture_is_rejected(self):
        for platforms in (["amd64"], ["amd64", "amd64"], ["amd64", "arm64", "386"]):
            value = {"manifest": {"manifests": [{"platform": {"os": "linux", "architecture": arch}} for arch in platforms]}}
            with self.subTest(platforms=platforms), self.assertRaises(ValueError):
                release.verify_index(value)

    def test_registry_authentication_errors_are_not_treated_as_missing_tags(self):
        result = subprocess.CompletedProcess([], 1, "", "unauthorized: authentication required")
        with patch.object(subprocess, "run", return_value=result):
            with self.assertRaises(RuntimeError):
                release.inspect_manifest(IMAGE + ":latest", missing=True)

    def test_new_architecture_images_are_checked_and_combined_without_rebuilding(self):
        meta = metadata()
        images = {arch: {"archive": Path(f"solver-{arch}.tar.gz"), "config_digest": CHILDREN[arch]} for arch in release.ARCHITECTURES}
        states = []
        for arch in release.ARCHITECTURES:
            states.extend([None, {"digest": CHILDREN[arch], "manifest": {"config": {"digest": CHILDREN[arch]}}}])
        states.extend([None, index()])
        commands = []
        loaded = {}
        def command(*args):
            commands.append(args)
            if args[:2] == ("docker", "load"):
                loaded["architecture"] = Path(args[3]).name.removeprefix("solver-").removesuffix(".tar.gz")
            if args[:3] == ("docker", "image", "inspect"):
                return CHILDREN[loaded["architecture"]]
            return ""
        with patch.object(release, "inspect_manifest", side_effect=states), patch.object(release, "command", side_effect=command), patch.object(release, "alias") as alias:
            self.assertEqual(release.publish_images(meta, images), (DIGEST, CHILDREN))
        self.assertEqual(alias.call_count, 2)
        self.assertEqual(sum(args[:2] == ("docker", "load") for args in commands), 2)
        self.assertFalse(any("build" in args for args in commands))

    def test_conflicting_architecture_image_is_never_overwritten(self):
        images = {"amd64": {"archive": Path("solver-amd64.tar.gz"), "config_digest": CHILDREN["amd64"]}}
        conflict = {"digest": CHILDREN["amd64"], "manifest": {"config": {"digest": "sha256:" + "0" * 64}}}
        with patch.object(release, "inspect_manifest", return_value=conflict), patch.object(release, "command") as command:
            with self.assertRaisesRegex(ValueError, "different content"):
                release.publish_images(metadata(), images)
            command.assert_not_called()


class LatestTests(unittest.TestCase):
    def sync(self, entries, current, manifest=True):
        chosen = release.stable_releases(entries)[0][1]["tag_name"]
        expected = {**metadata(chosen), "digest": DIGEST} if manifest else None
        with patch.object(release, "require_hosted_runner"), patch.object(release, "repository", return_value=REPO), patch.object(release, "releases", return_value=entries), patch.object(release, "release_manifest", return_value=expected), patch.object(release, "inspect_manifest", side_effect=[index(), current, index()]) as inspect, patch.object(release, "command") as command, contextlib.redirect_stdout(io.StringIO()):
            release.sync_latest()
            return inspect, command

    def test_old_run_promotes_highest_stable_instead_of_its_own_tag(self):
        with patch.dict(os.environ, {"GITHUB_REF_NAME": "v1.2.0"}):
            inspect, command = self.sync([published("v1.2.0"), published("v1.10.0"), published("v2.0.0-rc.1")], index("sha256:" + "0" * 64))
        self.assertEqual(inspect.call_args_list[0].args, (IMAGE + ":v1.10.0",))
        command.assert_called_once_with("docker", "buildx", "imagetools", "create", "--tag", IMAGE + ":latest", IMAGE + "@" + DIGEST)

    def test_existing_latest_needs_no_write(self):
        _, command = self.sync([published("v1.2.1")], index())
        command.assert_not_called()

    def test_legacy_release_can_bootstrap_latest_without_modifying_release(self):
        _, command = self.sync([published("v1.2.0")], None, manifest=False)
        self.assertEqual(command.call_count, 1)
        self.assertEqual(command.call_args.args[0], "docker")

    def test_release_manifest_must_match_registry(self):
        with patch.object(release, "require_hosted_runner"), patch.object(release, "repository", return_value=REPO), patch.object(release, "releases", return_value=[published("v1.2.1")]), patch.object(release, "release_manifest", return_value={**metadata(), "digest": "sha256:" + "0" * 64}), patch.object(release, "inspect_manifest", return_value=index()), patch.object(release, "command") as command:
            with self.assertRaisesRegex(ValueError, "differs"):
                release.sync_latest()
            command.assert_not_called()

    def test_only_prereleases_cannot_create_latest(self):
        with patch.object(release, "require_hosted_runner"), patch.object(release, "repository", return_value=REPO), patch.object(release, "releases", return_value=[published("v9.0.0-rc.1")]), patch.object(release, "inspect_manifest") as inspect:
            with self.assertRaisesRegex(ValueError, "No published stable"):
                release.sync_latest()
            inspect.assert_not_called()


class PublicationTests(unittest.TestCase):
    def test_artifacts_must_match_version_commit_and_architecture(self):
        meta = metadata()
        with tempfile.TemporaryDirectory() as directory:
            artifacts(directory, meta)
            self.assertEqual(set(release.artifact_images(meta, directory)), {"amd64", "arm64"})
            path = Path(directory) / "solver-image-arm64/version.json"
            value = json.loads(path.read_text())
            value["wrapper_revision"] = "0" * 40
            release.write_json(path, value)
            with self.assertRaisesRegex(ValueError, "Runtime wrapper"):
                release.artifact_images(meta, directory)

    def test_interrupted_upload_resumes_without_replacing_valid_assets(self):
        meta = metadata("v1.3.0-rc.1")
        state = {"release": None, "uploads": [], "failed": False}

        def api(path, payload=None, method=None, missing=False):
            if path.endswith("generate-notes"):
                return {"body": "Generated changes"}
            if "/releases/tags/" in path:
                return state["release"]
            if path.endswith("/releases"):
                state["release"] = {**payload, "id": 123, "assets": []}
                return state["release"]
            if method == "PATCH":
                if payload.get("draft") is False:
                    self.assertEqual(len(state["release"]["assets"]), 5)
                    self.assertEqual(payload["make_latest"], "false")
                state["release"].update(payload)
            return state["release"]

        def command(*args, **kwargs):
            self.assertEqual(args[:3], ("gh", "release", "upload"))
            if len(state["uploads"]) == 1 and not state["failed"]:
                state["failed"] = True
                raise RuntimeError("Simulated interrupted upload")
            path = Path(args[4])
            state["uploads"].append(path.name)
            state["release"]["assets"].append({"name": path.name, "state": "uploaded", "size": path.stat().st_size, "digest": release.file_digest(path)})
            return ""

        with tempfile.TemporaryDirectory() as directory, patch.object(release, "require_hosted_runner"), patch.object(release, "api", side_effect=api), patch.object(release, "releases", return_value=[]), patch.object(release, "publish_images", return_value=(DIGEST, CHILDREN)), patch.object(release, "command", side_effect=command), contextlib.redirect_stdout(io.StringIO()):
            source = Path(directory) / "artifacts"
            source.mkdir()
            artifacts(source, meta)
            output = Path(directory) / "dist"
            with self.assertRaisesRegex(RuntimeError, "interrupted"):
                release.publish(meta, source, output)
            self.assertTrue(state["release"]["draft"])
            before = (output / "deployment.tar.gz").read_bytes()
            release.publish(meta, source, output)
            self.assertFalse(state["release"]["draft"])
            self.assertEqual(len(set(state["uploads"])), 5)
            self.assertEqual(before, (output / "deployment.tar.gz").read_bytes())
            for line in (output / "SHA256SUMS").read_text().splitlines():
                checksum, name = line.split("  ", 1)
                self.assertEqual(hashlib.sha256((output / name).read_bytes()).hexdigest(), checksum)
            with tarfile.open(output / "deployment.tar.gz", "r:gz") as archive:
                self.assertEqual(set(archive.getnames()), {
                    "compose.yaml", "LICENSE", ".env.example", "openapi.json", "README.md",
                })
                env = archive.extractfile(".env.example").read().decode()
                self.assertIn("SOLVER_IMAGE=" + IMAGE + ":v1.3.0-rc.1", env)
                self.assertEqual(json.load(archive.extractfile("openapi.json"))["info"]["version"], "1.3.0-rc.1")
                readme = archive.extractfile("README.md").read().decode()
                self.assertNotIn("](docs/", readme)
                self.assertIn("https://github.com/" + REPO + "/blob/v1.3.0-rc.1/docs/", readme)

    def test_corrupt_existing_asset_is_not_overwritten(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "SHA256SUMS"
            path.write_text("expected")
            draft = {"draft": True, "id": 1, "tag_name": "v1.2.1", "assets": [{"name": path.name, "state": "uploaded", "size": 8, "digest": "sha256:" + "0" * 64}]}
            with patch.object(release, "command") as command:
                with self.assertRaisesRegex(ValueError, "differs"):
                    release.upload_assets(REPO, draft, [path])
                command.assert_not_called()

    def test_incomplete_draft_asset_is_removed_and_reuploaded(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "SHA256SUMS"
            path.write_text("expected")
            draft = {"draft": True, "id": 1, "tag_name": "v1.2.1", "assets": [{"id": 99, "name": path.name, "state": "starter", "size": 0}]}
            complete = {**draft, "assets": [{"name": path.name, "state": "uploaded", "size": 8, "digest": release.file_digest(path)}]}
            with patch.object(release, "api", side_effect=[None, complete]) as api, patch.object(release, "command") as command:
                release.upload_assets(REPO, draft, [path])
                self.assertEqual(api.call_args_list[0].kwargs, {"method": "DELETE"})
                self.assertTrue(api.call_args_list[0].args[0].endswith("/assets/99"))
                command.assert_called_once_with("gh", "release", "upload", "v1.2.1", str(path), "--repo", REPO)


if __name__ == "__main__":
    unittest.main()
