#!/usr/bin/env bash
# Publish the crate unless crates.io has this version, so it can be repeated.
#
# It must be exactly the one that was compiled before. Nothing is compiled here,
# because build scripts of dependencies could read the token.
#
#   publish-crate.sh toolchain  install the Rust that packed the crate
#   publish-crate.sh publish
#
# Environment:
#   CRATES                the output `sums` of communique's release-crates
#   CARGO_REGISTRY_TOKEN  for `publish`
#   GH_TOKEN              for `publish`, with write access to contents
#   GITHUB_REPOSITORY     as the runner sets it
set -euo pipefail

version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["package"]["version"])')
crate=packslip-$version.crate
expected=$(awk -v name="$crate" '$2 == name { print $1 }' <<<"$CRATES")
rust=$(sed -n 's/^# cargo \([0-9][0-9.]*\)$/\1/p' <<<"$CRATES")
if ! [[ $expected =~ ^[0-9a-f]{64}$ && $rust =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "::error::CRATES names no checksum for $crate, or not its version of cargo"
  exit 1
fi

if [[ $1 == toolchain ]]; then
  # Another cargo can pack the same crate to another checksum, and a release can
  # wait for days between the two jobs.
  if [[ $(cargo --version) != "cargo $rust "* ]]; then
    rustup toolchain install "$rust" --profile minimal --no-self-update
    echo "RUSTUP_TOOLCHAIN=$rust" >>"$GITHUB_ENV"
  fi
  exit
fi

body=$(mktemp)
trap 'rm -f "$body"' EXIT

# The checksum on crates.io, or nothing if it doesn't have this version.
published() {
  local status
  # Into a file: on stdout, a retry would leave the failed answer in front.
  status=$(curl -sS --retry 3 -o "$body" -w '%{http_code}' -A "jdx/packslip release" \
    "https://crates.io/api/v1/crates/packslip/$version")
  case $status in
  200) jq -er .version.checksum "$body" ;;
  404) ;;
  *)
    echo "::error::crates.io answered $status for packslip $version" >&2
    return 1
    ;;
  esac
}

sum=$(published)
if [[ -z $sum ]]; then
  cargo package --locked --no-verify --registry crates-io
  sha256sum --check --strict <<<"$expected  target/package/$crate"
  # While this ref exists, `communique release start` refuses to replace the
  # release. The version could never be finished from another commit.
  ref=communique/publishing/$version
  if [[ -z $(gh api "repos/$GITHUB_REPOSITORY/git/matching-refs/$ref" --jq ".[] | select(.ref == \"refs/$ref\") | .ref") ]]; then
    gh api "repos/$GITHUB_REPOSITORY/git/refs" -f "ref=refs/$ref" -f "sha=$(git rev-parse HEAD)" --silent
  fi
  cargo publish --locked --no-verify --registry crates-io
  sum=$(published)
fi
if [[ $sum != "$expected" ]]; then
  echo "::error::packslip $version on crates.io is '$sum', but $expected was tested"
  exit 1
fi
echo "crates.io has packslip $version as it was tested"
