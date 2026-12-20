#!/bin/bash
# Fills in the Homebrew formula template for a release.
# Usage: scripts/render-formula.sh <version> <arm64 sha256> <intel sha256> [owner/repo]
set -euo pipefail

if [ $# -lt 3 ]; then
  echo "usage: $0 <version> <arm64-sha256> <intel-sha256> [owner/repo]" >&2
  exit 1
fi

version="$1"
arm_sha="$2"
intel_sha="$3"
repo="${4:-ariqmbrilian/tabgate}"

for sha in "$arm_sha" "$intel_sha"; do
  if ! [[ "$sha" =~ ^[0-9a-f]{64}$ ]]; then
    echo "not a sha256: $sha" >&2
    exit 1
  fi
done
if ! [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.]+)?$ ]]; then
  echo "not a version: $version" >&2
  exit 1
fi

template="$(dirname "$0")/../packaging/homebrew/tabgate.rb.template"
sed -e "s|@VERSION@|${version}|g" \
    -e "s|@ARM_SHA@|${arm_sha}|g" \
    -e "s|@INTEL_SHA@|${intel_sha}|g" \
    -e "s|@REPO@|${repo}|g" \
    "$template"
