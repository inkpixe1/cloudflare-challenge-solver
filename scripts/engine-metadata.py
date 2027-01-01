#!/usr/bin/env python3
"""Generate data only; does not execute, compile or install the engine."""
import argparse
import hashlib
import json
import re
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("--binary", type=Path, required=True)
parser.add_argument("--output", type=Path, required=True)
parser.add_argument("--engine-revision", required=True)
parser.add_argument("--wrapper-revision", required=True)
parser.add_argument("--architecture", choices=["amd64", "arm64"], required=True)
args = parser.parse_args()
for revision in (args.engine_revision, args.wrapper_revision):
    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        parser.error("both revisions must be full lowercase commit SHAs")
with args.binary.open("rb") as binary:
    digest = hashlib.file_digest(binary, "sha256").hexdigest()
args.output.write_text(json.dumps({
    "repository": "https://github.com/proofofbots/cloudflare-challenge-solver",
    "revision": args.engine_revision,
    "wrapper_revision": args.wrapper_revision,
    "architecture": args.architecture,
    "binary_sha256": digest,
    "adapter_contract": "proofofbots-cli-v1",
}, indent=2) + "\n")
