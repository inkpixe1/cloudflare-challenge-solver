#!/usr/bin/env python3
"""Tag releases and registry aliases. Packaging/publication runs on hosted CI only."""
import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile


ROOT = Path(__file__).resolve().parents[1]
ARCHITECTURES = ("amd64", "arm64")
SHA = re.compile(r"[0-9a-f]{40}")
DIGEST = re.compile(r"sha256:[0-9a-f]{64}")
TAG = re.compile(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?")


def check(condition, message):
    if not condition:
        raise ValueError(message)


def parse_tag(tag):
    match = TAG.fullmatch(tag)
    check(match is not None and len(tag) <= 65, "Expected vX.Y.Z or a SemVer prerelease (maximum 64 version characters; no build metadata)")
    pre = match[4]
    check(not pre or all(not part.isdigit() or part == "0" or not part.startswith("0") for part in pre.split(".")), "Numeric prerelease identifiers must not have leading zeroes")
    return tuple(int(match[i]) for i in (1, 2, 3)), pre


def require_hosted_runner():
    check(os.environ.get("GITHUB_ACTIONS") == "true" and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted", "Packaging and publication require a GitHub-hosted runner")


def command(*args, input=None):
    return subprocess.run(args, input=input, text=True, capture_output=True, check=True).stdout.strip()


def git(*args):
    return command("git", "-C", str(ROOT), *args)


def repository():
    value = os.environ.get("GITHUB_REPOSITORY", "inkpixe1/cloudflare-challenge-solver")
    check(re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]*/[A-Za-z0-9_-][A-Za-z0-9_.-]*", value) is not None, "Invalid repository")
    return value


def api(path, payload=None, method=None, missing=False):
    args = ["gh", "api", path]
    if method and payload is None:
        args += ["--method", method]
    if payload is not None:
        args += ["--method", method or "POST", "--input", "-"]
    result = subprocess.run(args, input=None if payload is None else json.dumps(payload), text=True, capture_output=True)
    if result.returncode:
        if missing and "HTTP 404" in result.stderr:
            return None
        raise RuntimeError(f"GitHub API failed for {path}: {result.stderr.strip()}")
    return json.loads(result.stdout) if result.stdout.strip() else None


def releases(repo):
    pages = json.loads(command("gh", "api", "--paginate", "--slurp", f"repos/{repo}/releases?per_page=100"))
    return [release for page in pages for release in page]


def stable_releases(items):
    selected = []
    for release in items:
        if release.get("draft") or release.get("prerelease") or not release.get("published_at"):
            continue
        try:
            core, pre = parse_tag(release["tag_name"])
        except (ValueError, KeyError):
            continue
        if pre is None:
            selected.append((core, release))
    return sorted(selected, key=lambda item: item[0], reverse=True)


def download_asset(repo, tag, name, destination):
    command("gh", "release", "download", tag, "--repo", repo, "--pattern", name, "--output", str(destination))


def release_manifest(repo, release):
    if not any(asset["name"] == "release-manifest.json" for asset in release.get("assets", [])):
        return None
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "release-manifest.json"
        download_asset(repo, release["tag_name"], path.name, path)
        return json.loads(path.read_text())


def same_identity(actual, expected):
    for key in ("tag", "version", "image", "wrapper_revision", "engine_revision"):
        check(actual.get(key) == expected[key], f"Published metadata differs: {key}")
    check(DIGEST.fullmatch(actual.get("digest", "")) is not None, "Missing published manifest digest")


def write_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n")


def outputs(values):
    if path := os.environ.get("GITHUB_OUTPUT"):
        with open(path, "a") as stream:
            for key, value in values.items():
                if isinstance(value, bool):
                    value = str(value).lower()
                stream.write(f"{key}={value}\n")


def context(version=""):
    revision = git("rev-parse", "HEAD")
    engine = git("rev-parse", "HEAD:third_party/cf-engine")
    check(SHA.fullmatch(revision) is not None and SHA.fullmatch(engine) is not None, "Expected pinned full commits")
    if version:
        parse_tag("v" + version)
    else:
        version = "dev-" + revision[:12]
    values = {"version": version, "revision": revision, "engine": engine, "image": "ghcr.io/" + repository().lower()}
    outputs(values)
    if path := os.environ.get("GITHUB_ENV"):
        with open(path, "a") as stream:
            stream.write(f"SOLVER_VERSION={version}\nWRAPPER_REVISION={revision}\n")
    return values


def prepare(tag, path):
    _, pre = parse_tag(tag)
    revision = git("rev-parse", f"refs/tags/{tag}^{{commit}}")
    check(revision == git("rev-parse", "HEAD"), "Checkout must match the tag commit")
    command("git", "-C", str(ROOT), "merge-base", "--is-ancestor", revision, "origin/main")
    repo = repository()
    meta = {
        "tag": tag, "version": tag[1:], "prerelease": pre is not None,
        "repository": repo, "image": "ghcr.io/" + repo.lower(),
        "wrapper_revision": revision, "engine_revision": git("rev-parse", "HEAD:third_party/cf-engine"),
        "source_date_epoch": int(git("show", "-s", "--format=%ct", revision)),
    }
    release = api(f"repos/{repo}/releases/tags/{tag}", missing=True)
    published = bool(release and not release["draft"])
    if published:
        manifest = release_manifest(repo, release)
        check(manifest is not None, "An existing legacy release cannot be republished")
        same_identity(manifest, meta)
        check(release["prerelease"] == meta["prerelease"], "Published prerelease flag differs")
        for label in (meta["tag"], meta["version"]):
            index = verify_index(inspect_manifest(meta["image"] + ":" + label))
            check(index["digest"] == manifest["digest"], "Published version tag differs from its release manifest")
        check({"solver-amd64.tar.gz", "solver-arm64.tar.gz", "deployment.tar.gz", "release-manifest.json", "SHA256SUMS"} <= {asset["name"] for asset in release["assets"]}, "Published release is incomplete")
    meta["already_published"] = published
    write_json(path, meta)
    outputs(meta)


def inspect_manifest(reference, missing=False):
    result = subprocess.run(["docker", "buildx", "imagetools", "inspect", reference, "--format", "{{json .Manifest}}"], text=True, capture_output=True)
    if result.returncode:
        message = result.stderr.lower()
        if missing and ("manifest unknown" in message or "not found" in message):
            return None
        raise RuntimeError(f"Cannot inspect {reference}: {result.stderr.strip()}")
    descriptor = json.loads(result.stdout)
    check(DIGEST.fullmatch(descriptor.get("digest", "")) is not None, "Registry returned an invalid digest")
    image = reference.split("@", 1)[0]
    if ":" in image.rsplit("/", 1)[-1]:
        image = image.rsplit(":", 1)[0]
    raw = json.loads(command("docker", "buildx", "imagetools", "inspect", image + "@" + descriptor["digest"], "--raw"))
    return {"digest": descriptor["digest"], "manifest": raw}


def verify_index(index):
    check(index is not None, "Missing multi-platform image")
    entries = index["manifest"].get("manifests", [])
    platforms = [(item.get("platform", {}).get("os"), item.get("platform", {}).get("architecture")) for item in entries]
    check(len(platforms) == 2 and set(platforms) == {("linux", arch) for arch in ARCHITECTURES}, "Image must contain exactly linux/amd64 and linux/arm64")
    return index


def alias(image, tag, digest):
    current = inspect_manifest(image + ":" + tag, missing=True)
    if current is not None:
        check(current["digest"] == digest, f"Refusing to overwrite versioned image {tag}")
        return
    command("docker", "buildx", "imagetools", "create", "--tag", image + ":" + tag, image + "@" + digest)
    check(inspect_manifest(image + ":" + tag)["digest"] == digest, f"Digest mismatch after publishing {tag}")


def deployment(meta, destination):
    require_hosted_runner()
    files = {name: (ROOT / name).read_bytes() for name in ("compose.yaml", "compose.compat.yaml", "LICENSE")}
    env = (ROOT / ".env.example").read_text()
    env = re.sub(r"(?m)^SOLVER_IMAGE=.*$", "SOLVER_IMAGE=" + meta["image"] + ":" + meta["tag"], env)
    files[".env.example"] = env.encode()
    spec = json.loads((ROOT / "docs/openapi.json").read_text())
    spec["info"]["version"] = meta["version"]
    files["openapi.json"] = (json.dumps(spec, indent=2, ensure_ascii=False) + "\n").encode()
    readme = (ROOT / "README.md").read_text()
    blob = f"https://github.com/{meta['repository']}/blob/{meta['tag']}/"
    readme = readme.replace("](docs/", "](" + blob + "docs/").replace("](CHANGELOG.md)", "](" + blob + "CHANGELOG.md)")
    files["README.md"] = readme.encode()
    with open(destination, "wb") as raw:
        with gzip.GzipFile(fileobj=raw, mode="wb", filename="", mtime=0) as zipped:
            with tarfile.open(fileobj=zipped, mode="w") as archive:
                for name, content in sorted(files.items()):
                    info = tarfile.TarInfo(name)
                    info.size, info.mode, info.mtime = len(content), 0o644, meta["source_date_epoch"]
                    archive.addfile(info, io.BytesIO(content))


def file_digest(path):
    with open(path, "rb") as stream:
        return "sha256:" + hashlib.file_digest(stream, "sha256").hexdigest()


def artifact_images(meta, artifacts):
    images = {}
    for arch in ARCHITECTURES:
        directory = Path(artifacts) / ("solver-image-" + arch)
        inspect = json.loads((directory / "image-inspect.json").read_text())
        check(len(inspect) == 1, "Expected one image per architecture")
        image = inspect[0]
        labels = image.get("Config", {}).get("Labels", {})
        check(image["Architecture"] == arch and image["Os"] == "linux", "Artifact architecture differs")
        for label, key in (("org.opencontainers.image.version", "version"), ("org.opencontainers.image.revision", "wrapper_revision"), ("io.inkpixe1.solver.engine.revision", "engine_revision")):
            check(labels.get(label) == meta[key], f"Artifact metadata differs: {key}")
        version = json.loads((directory / "version.json").read_text())
        check(version["wrapper_version"] == meta["version"] and version["wrapper_revision"] == meta["wrapper_revision"], "Runtime wrapper metadata differs")
        check(version["engine"]["revision"] == meta["engine_revision"] and version["engine"]["architecture"] == arch, "Runtime engine metadata differs")
        check(re.fullmatch(r"[0-9a-f]{64}", version["engine"]["binary_sha256"]) is not None, "Missing engine binary checksum")
        archive = directory / f"solver-{arch}.tar.gz"
        check(archive.is_file(), "Missing validated image archive")
        check(DIGEST.fullmatch(image["Id"]) is not None, "Invalid image config digest")
        images[arch] = {"archive": archive, "config_digest": image["Id"], "engine_binary_sha256": version["engine"]["binary_sha256"]}
    return images


def publish_images(meta, images):
    image = meta["image"]
    source_tag = f"sha-{meta['wrapper_revision']}-{meta['version']}"
    children = {}
    for arch, data in images.items():
        reference = image + ":" + source_tag + "-" + arch
        current = inspect_manifest(reference, missing=True)
        if current is None:
            command("docker", "load", "--input", str(data["archive"]))
            loaded = image + ":" + meta["tag"]
            check(command("docker", "image", "inspect", loaded, "--format", "{{.Id}}") == data["config_digest"], "Loaded image differs from validated artifact")
            command("docker", "tag", loaded, reference)
            command("docker", "push", reference)
            current = inspect_manifest(reference)
        check(current["manifest"].get("config", {}).get("digest") == data["config_digest"], "Versioned architecture image already contains different content")
        children[arch] = current["digest"]
    index = inspect_manifest(image + ":" + source_tag, missing=True)
    if index is None:
        command("docker", "buildx", "imagetools", "create", "--tag", image + ":" + source_tag, *(image + "@" + children[arch] for arch in ARCHITECTURES))
        index = inspect_manifest(image + ":" + source_tag)
    verify_index(index)
    actual = {item["platform"]["architecture"]: item["digest"] for item in index["manifest"]["manifests"]}
    check(actual == children, "Versioned manifest already contains different architecture images")
    for tag in (meta["tag"], meta["version"]):
        alias(image, tag, index["digest"])
    return index["digest"], children


def asset_matches(repo, tag, asset, path):
    if asset.get("state") != "uploaded" or asset["size"] != path.stat().st_size:
        return False
    if asset.get("digest"):
        return asset["digest"] == file_digest(path)
    with tempfile.TemporaryDirectory() as directory:
        downloaded = Path(directory) / path.name
        download_asset(repo, tag, path.name, downloaded)
        return file_digest(downloaded) == file_digest(path)


def upload_assets(repo, release, paths):
    existing = {asset["name"]: asset for asset in release.get("assets", [])}
    for path in paths:
        asset = existing.get(path.name)
        if asset and asset.get("state") != "uploaded":
            check(release["draft"], "Cannot repair assets of a published release")
            api(f"repos/{repo}/releases/assets/{asset['id']}", method="DELETE")
            asset = None
        if asset:
            check(asset_matches(repo, release["tag_name"], asset, path), f"Existing release asset differs: {path.name}")
        else:
            check(release["draft"], "Cannot add assets to a published release")
            command("gh", "release", "upload", release["tag_name"], str(path), "--repo", repo)
    refreshed = api(f"repos/{repo}/releases/{release['id']}")
    existing = {asset["name"]: asset for asset in refreshed["assets"]}
    for path in paths:
        check(path.name in existing and asset_matches(repo, release["tag_name"], existing[path.name], path), f"Uploaded asset verification failed: {path.name}")


def notes(meta, digest):
    payload = {"tag_name": meta["tag"], "target_commitish": meta["wrapper_revision"]}
    current_core, _ = parse_tag(meta["tag"])
    for core, release in stable_releases(releases(meta["repository"])):
        if core >= current_core:
            continue
        result = subprocess.run(["git", "-C", str(ROOT), "merge-base", "--is-ancestor", f"refs/tags/{release['tag_name']}^{{commit}}", meta["wrapper_revision"]], capture_output=True)
        if result.returncode == 0:
            payload["previous_tag_name"] = release["tag_name"]
            break
    generated = api(f"repos/{meta['repository']}/releases/generate-notes", payload)
    return generated["body"] + f"\n\n镜像：\n\n{meta['image']}:{meta['tag']}\n\n固定 digest：\n\n{meta['image']}@{digest}\n\n支持 linux/amd64、linux/arm64。下载 deployment.tar.gz 可获取本版本部署配置；离线镜像使用 solver-<arch>.tar.gz，完整性见 SHA256SUMS。\n"


def publish(meta, artifacts, destination):
    require_hosted_runner()
    repo = meta["repository"]
    release = api(f"repos/{repo}/releases/tags/{meta['tag']}", missing=True)
    if release and not release["draft"]:
        manifest = release_manifest(repo, release)
        check(manifest is not None, "Published release is missing its manifest")
        same_identity(manifest, meta)
        print("Release already published; keeping existing artifacts")
        return
    if release:
        check(release["target_commitish"] == meta["wrapper_revision"] and release["prerelease"] == meta["prerelease"], "Existing draft belongs to different source metadata")
    images = artifact_images(meta, artifacts)
    digest, children = publish_images(meta, images)
    destination = Path(destination)
    destination.mkdir(parents=True, exist_ok=True)
    for arch, data in images.items():
        shutil.copyfile(data["archive"], destination / f"solver-{arch}.tar.gz")
    deployment(meta, destination / "deployment.tar.gz")
    manifest = {key: meta[key] for key in ("tag", "version", "repository", "image", "wrapper_revision", "engine_revision")}
    manifest.update({"digest": digest, "platforms": {"linux/" + arch: {"digest": children[arch], "engine_binary_sha256": images[arch]["engine_binary_sha256"]} for arch in ARCHITECTURES}})
    write_json(destination / "release-manifest.json", manifest)
    paths = sorted(path for path in destination.iterdir() if path.is_file() and path.name != "SHA256SUMS")
    checksums = destination / "SHA256SUMS"
    checksums.write_text("".join(f"{file_digest(path)[7:]}  {path.name}\n" for path in paths))
    paths.append(checksums)
    body = notes(meta, digest)
    if release is None:
        release = api(f"repos/{repo}/releases", {"tag_name": meta["tag"], "target_commitish": meta["wrapper_revision"], "name": meta["tag"], "draft": True, "prerelease": meta["prerelease"], "body": body})
    else:
        release = api(f"repos/{repo}/releases/{release['id']}", {"body": body}, method="PATCH")
    upload_assets(repo, release, paths)
    published = stable_releases(releases(repo))
    core, _ = parse_tag(meta["tag"])
    latest = not meta["prerelease"] and (not published or core >= published[0][0])
    api(f"repos/{repo}/releases/{release['id']}", {"draft": False, "make_latest": "true" if latest else "false"}, method="PATCH")
    print(f"Published {meta['tag']}: {meta['image']}@{digest}")


def sync_latest():
    require_hosted_runner()
    repo = repository()
    selected = stable_releases(releases(repo))
    check(selected, "No published stable release is available")
    release = selected[0][1]
    image = "ghcr.io/" + repo.lower()
    versioned = verify_index(inspect_manifest(image + ":" + release["tag_name"]))
    manifest = release_manifest(repo, release)
    if manifest is not None:
        check(manifest.get("tag") == release["tag_name"] and manifest.get("image") == image and manifest.get("version") == release["tag_name"][1:], "Release manifest identity differs")
        check(manifest.get("digest") == versioned["digest"], "Version tag differs from the published release manifest")
    else:
        # Bootstrap legacy stable releases without rewriting their historical assets.
        print("Using the verified multi-platform image of legacy release " + release["tag_name"])
    current = inspect_manifest(image + ":latest", missing=True)
    if current is None or current["digest"] != versioned["digest"]:
        command("docker", "buildx", "imagetools", "create", "--tag", image + ":latest", image + "@" + versioned["digest"])
    actual = verify_index(inspect_manifest(image + ":latest"))
    check(actual["digest"] == versioned["digest"], "latest digest verification failed")
    summary = f"latest -> {release['tag_name']} ({versioned['digest']}); linux/amd64, linux/arm64"
    print(summary)
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(path, "a") as stream:
            stream.write(summary + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="operation", required=True)
    ctx = commands.add_parser("context")
    ctx.add_argument("--version", default="")
    prep = commands.add_parser("prepare")
    prep.add_argument("--tag", required=True)
    prep.add_argument("--output", required=True)
    pub = commands.add_parser("publish")
    pub.add_argument("--metadata", required=True)
    pub.add_argument("--artifacts", required=True)
    pub.add_argument("--output", required=True)
    commands.add_parser("sync-latest")
    args = parser.parse_args()
    if args.operation == "context":
        context(args.version)
    elif args.operation == "prepare":
        prepare(args.tag, args.output)
    elif args.operation == "publish":
        publish(json.loads(Path(args.metadata).read_text()), args.artifacts, args.output)
    else:
        sync_latest()


if __name__ == "__main__":
    main()
