#!/usr/bin/env bash
# Fail when a built image holds a fixable HIGH or CRITICAL vulnerability.
# Usage: scripts/scan-image.sh <image-ref>   (the image must be in the local docker daemon)
# Release and nightly CI both run this file. Add a .trivyignore line (id + reason) only
# for a finding that the proxy cannot reach.
set -euo pipefail

image=${1:?usage: scan-image.sh <image-ref>}
cd "$(dirname "$0")/.."

# Pinned by digest; bump it with the version (aquasec/trivy).
TRIVY_IMAGE=${TRIVY_IMAGE:-aquasec/trivy:0.77.0@sha256:6c905f47039ccead7e05e9c452b9a880e02d5a410d7eb6b70fa71fd9f7f54a36}

docker_opts=(-v /var/run/docker.sock:/var/run/docker.sock -v dgp-trivy-cache:/root/.cache)
trivy_opts=(image --scanners vuln --ignore-unfixed --severity HIGH,CRITICAL --exit-code 1)
if [[ -f .trivyignore ]]; then
  docker_opts+=(-v "$PWD/.trivyignore:/work/.trivyignore:ro")
  trivy_opts+=(--ignorefile /work/.trivyignore)
fi

docker run --rm "${docker_opts[@]}" "$TRIVY_IMAGE" "${trivy_opts[@]}" "$image"
