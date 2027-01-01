#!/usr/bin/env python3
"""Read-only source boundary checks. Never installs, executes or builds project code."""
from pathlib import Path
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[1]
ENGINE = ROOT / "third_party/cf-engine"


def git(*args, cwd=ROOT):
    return subprocess.check_output(["git", *args], cwd=cwd, text=True).strip()


def main():
    config = tomllib.loads((ROOT / "upstream/engine.toml").read_text())
    assert config["path"] == "third_party/cf-engine"
    assert git("remote", "get-url", "origin", cwd=ENGINE) == config["repository"]
    mode, revision, _ = git("ls-files", "--stage", "third_party/cf-engine").split(maxsplit=2)
    assert mode == "160000", "engine must be a real Git submodule"
    assert git("rev-parse", "HEAD", cwd=ENGINE) == revision, "submodule differs from gitlink"
    assert not git("status", "--porcelain", "--untracked-files=all", cwd=ENGINE), "upstream must remain unmodified"
    workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())
    assert config["path"] in workspace["workspace"]["exclude"]
    assert (ROOT / "Cargo.lock").is_file(), "wrapper dependency lock is required"
    assert (ENGINE / "Cargo.lock").is_file(), "upstream keeps its own dependency lock"
    for member in workspace["workspace"]["members"]:
        assert member.startswith("crates/")
        manifest = tomllib.loads((ROOT / member / "Cargo.toml").read_text())
        for table in (manifest, workspace):
            dependencies = table.get("dependencies", table.get("workspace", {}).get("dependencies", {}))
            assert "research_cf" not in dependencies
            assert "cloudflare-challenge-solver" not in dependencies
            for dependency in dependencies.values():
                if isinstance(dependency, dict):
                    assert "third_party" not in dependency.get("path", "")
    print(f"source boundaries OK; engine={revision}")


if __name__ == "__main__":
    main()
