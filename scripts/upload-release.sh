#!/usr/bin/env bash
# Copy the files of a release and its signed packslip to packslip.dev's download
# host. Run after scripts/describe-release.sh has written the packslip.
#
# Environment:
#   TAG  the release tag, v1.2.3
#   AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY  for the R2 bucket
# Expects the release files in dist/ and packslip/packslip.sigstore.json, both in
# the folder given as the argument, or else in the current one.
set -euo pipefail

bucket=jdx-releases
prefix=packslip
immutable="public, max-age=31536000, immutable"

export AWS_REGION=auto
export AWS_ENDPOINT_URL=https://6e243906ff257b965bcae8025c2fc344.r2.cloudflarestorage.com

cd "${1:-.}"
# The files first and the bundle last: a release is only discoverable once
# its list names the bundle, and the bundle only lands when everything it
# describes is already in place.
aws s3 cp dist/ "s3://${bucket}/${prefix}/${TAG}/" --recursive --cache-control "$immutable"
aws s3 cp packslip/packslip.sigstore.json "s3://${bucket}/${prefix}/${TAG}/packslip.sigstore.json" \
  --content-type application/json --cache-control "$immutable"
