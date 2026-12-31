#!/usr/bin/env bash
# Describe one packslip release as packslip.dev: create and sign the bundle for
# the files in dist/, and verify it under release.yml's identity. Nothing is
# published; scripts/upload-release.sh does that. Run by release.yml for the
# release being made, and by its backfill job for a release that shipped before
# packslip.dev served its own.
#
# Environment:
#   TAG           the release tag, v1.2.3
#   COMMIT        the commit the release was built from
#   PUBLISHED_AT  RFC 3339 publication time; defaults to now
#   GITHUB_REPOSITORY, GITHUB_API_URL  as the runner sets them
# Expects `packslip` on PATH and the release files in dist/. Writes
# packslip/packslip.sigstore.json.
set -euo pipefail

host=packslip.dev
version="${TAG#v}"
# The install scripts (installer/render.sh) are published with the release
# but are not artifacts: nothing selects them for a host, and they pin the
# executables by digest themselves.
files=()
for f in dist/*; do
  case "${f##*/}" in
    install.sh | install.ps1) ;;
    *) files+=("$f") ;;
  esac
done
args=()
# The tag names the commit after the one that was built, which adds the digests
# of these files, and it doesn't exist yet while a release is signed. Give the
# build's own commit then, without a source.tag that contradicts it.
if [ "$(git rev-parse -q --verify "refs/tags/$TAG^{commit}")" = "$COMMIT" ]; then
  args+=(--tag "$TAG")
fi
if [ -n "${PUBLISHED_AT:-}" ]; then
  args+=(--published-at "$PUBLISHED_AT")
fi
# Every file was attested when it was built; GitHub serves that provenance
# by digest, so the link is the same whichever run made the file.
for f in "${files[@]}"; do
  digest=$(sha256sum "$f" | cut -d' ' -f1)
  args+=(--provenance "${f##*/}=${GITHUB_API_URL}/repos/${GITHUB_REPOSITORY}/attestations/sha256:${digest}")
done
# A repository skill must exist at the release commit, not just on the
# current branch from which a backfill is being run.
if git cat-file -e "${COMMIT}:skills/packslip/SKILL.md" 2>/dev/null; then
  args+=(--resource skill/packslip=repo:skills/packslip)
fi
# Older releases being backfilled may have only the CLI specification.
resource_artifacts=()
if [ -f dist/packslip.1 ]; then
  args+=(--resource man=asset:dist/packslip.1)
  resource_artifacts+=(--artifact dist/packslip.1)
fi
for shell in bash zsh fish powershell; do
  if [ -f "dist/packslip.$shell" ]; then
    args+=(--resource "completion/$shell=asset:dist/packslip.$shell")
    resource_artifacts+=(--artifact "dist/packslip.$shell")
  fi
done
# Releases from before the install scripts have no uncompressed executable.
executables=()
if [ -f "dist/packslip-v${version}-linux-x64" ]; then
  executables+=(--artifact "dist/packslip-v${version}-linux-x64")
fi
packslip create \
  --project "$host" \
  --version "$version" \
  --out packslip \
  --url-base "https://${host}/${TAG}" \
  --notes-url "https://github.com/${GITHUB_REPOSITORY}/releases/tag/${TAG}" \
  --source-repo "https://github.com/${GITHUB_REPOSITORY}" \
  --commit "$COMMIT" \
  --bin packslip \
  --resource cli-spec/usage=asset:dist/packslip.usage.kdl \
  "${args[@]}" \
  "${files[@]}"
packslip verify packslip/packslip.sigstore.json \
  --identity "https://github.com/${GITHUB_REPOSITORY}/.github/workflows/release.yml@refs/heads/main" \
  --issuer https://token.actions.githubusercontent.com \
  --artifact "dist/packslip-v${version}-linux-x64.tar.xz" \
  --artifact dist/packslip.usage.kdl \
  "${resource_artifacts[@]}" \
  "${executables[@]}"
