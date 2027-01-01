#!/usr/bin/env bash
# Git-only operation; never installs dependencies or starts a build.
set -euo pipefail
if [ "$#" -ne 1 ]; then
  echo 'usage: scripts/update-upstream.sh <v-tag|full-commit-sha>' >&2
  exit 2
fi
candidate_ref="$1"
if [[ ! "$candidate_ref" =~ ^v[0-9][A-Za-z0-9._-]*$ && ! "$candidate_ref" =~ ^[0-9a-f]{40}$ ]]; then
  echo 'expected a release tag beginning with v or a full lowercase commit SHA' >&2
  exit 2
fi
project_root="$(git rev-parse --show-toplevel)"
engine_dir="$project_root/third_party/cf-engine"
expected_url='https://github.com/proofofbots/cloudflare-challenge-solver.git'
if [ "$(git -C "$engine_dir" remote get-url origin)" != "$expected_url" ]; then
  echo 'unexpected upstream remote' >&2
  exit 1
fi
if [ -n "$(git -C "$engine_dir" status --porcelain --untracked-files=all)" ]; then
  echo 'upstream has local changes; preserve them before updating' >&2
  exit 1
fi
if ! git -C "$project_root" diff --quiet -- third_party/cf-engine \
    || ! git -C "$project_root" diff --cached --quiet -- third_party/cf-engine; then
  echo 'a submodule update is already pending in the working tree' >&2
  exit 1
fi
old_revision="$(git -C "$engine_dir" rev-parse HEAD)"
git -C "$engine_dir" fetch origin "$candidate_ref"
new_revision="$(git -C "$engine_dir" rev-parse --verify 'FETCH_HEAD^{commit}')"
git -C "$engine_dir" checkout --detach "$new_revision"
git -C "$project_root" add -- third_party/cf-engine
echo "engine: $old_revision -> $new_revision"
git -C "$engine_dir" log --oneline "$old_revision..$new_revision"
