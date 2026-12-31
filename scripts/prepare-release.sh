#!/usr/bin/env bash
# Finish the release commit. `communique release start` runs this as
# release.after_version in communique.toml, in a temporary checkout that has the
# new version in Cargo.toml, Cargo.lock and CHANGELOG.md already.
#
# Environment:
#   COMMUNIQUE_VERSION  the new version, 1.2.3
set -euo pipefail

# A crate can't be published twice. If publishing stopped after it, the rest of
# that release has to be repeated, and its branch must not be replaced.
status=$(curl -sS --retry 3 -o /dev/null -w '%{http_code}' -A "jdx/packslip release" \
  "https://crates.io/api/v1/crates/packslip/$COMMUNIQUE_VERSION")
case $status in
404) ;;
200)
  echo "crates.io has $COMMUNIQUE_VERSION already. Repeat the failed jobs of its release run instead" >&2
  exit 1
  ;;
*)
  echo "crates.io answered $status for packslip $COMMUNIQUE_VERSION" >&2
  exit 1
  ;;
esac

# It has the digests of the last release. release-plz.yml adds the new ones in a
# commit of its own once the files are built.
rm -f action/release.json

# packslip.usage.kdl names the version.
mise run render
