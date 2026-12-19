#!/usr/bin/env bash
# Fail when a built image holds a fixable HIGH or CRITICAL vulnerability.
# Usage: scripts/scan-image.sh <image-ref>   (the image must be in the local docker daemon)
# Release and nightly CI both run this file. Add a .trivyignore line (id + reason) only
# for a finding that the proxy cannot reach.
set -euo pipefail

image=${1:?usage: scan-image.sh <image-ref>}
cd "$(dirname "$0")/.."

# Trivy runs as a pinned binary, not as a container: some runner docker daemons cannot
# unpack its image layers (whiteout mknod fails). Bump the version and both sums together
# (sums: trivy_<version>_checksums.txt of the GitHub release).
TRIVY_VERSION=0.77.0
case "$(uname -m)" in
  x86_64 | amd64)
    trivy_asset=Linux-64bit
    trivy_sha256=c9504e6ff8184b91e8e7266c84ad8538f76347f1e5488e07cb083855883cd9a6 ;;
  aarch64 | arm64)
    trivy_asset=Linux-ARM64
    trivy_sha256=fd74c0251b136a68532f1cdbe38c3a52c2da1b4f11b0b81f643babfbc36ca595 ;;
  *) echo "scan-image: unsupported architecture $(uname -m)" >&2; exit 1 ;;
esac

# Runner-local cache: the binary and the vulnerability DB survive between jobs.
cache=${DGP_TRIVY_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/dgp-trivy}
trivy="$cache/bin-$TRIVY_VERSION-$trivy_asset/trivy"

if [[ ! -x $trivy ]]; then
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  tarball="trivy_${TRIVY_VERSION}_${trivy_asset}.tar.gz"
  curl -fsSL --retry 3 -o "$tmp/$tarball" \
    "https://github.com/aquasecurity/trivy/releases/download/v${TRIVY_VERSION}/$tarball"
  echo "$trivy_sha256  $tmp/$tarball" | sha256sum -c - >&2
  mkdir -p "$tmp/x" "$(dirname "$trivy")"
  tar -xzf "$tmp/$tarball" -C "$tmp/x" trivy
  # Move into place last, so a half-written binary is never used.
  mv "$tmp/x/trivy" "$trivy.$$" && mv "$trivy.$$" "$trivy"
fi

trivy_opts=(image --cache-dir "$cache/data" --scanners vuln --ignore-unfixed --severity "HIGH,CRITICAL" --exit-code 1)
if [[ -f .trivyignore ]]; then
  trivy_opts+=(--ignorefile .trivyignore)
fi

"$trivy" "${trivy_opts[@]}" "$image"
