# ── Build stage: UI ──
FROM node:26-alpine AS ui-build
WORKDIR /app/demo/s3-browser/ui
COPY demo/s3-browser/ui/package.json demo/s3-browser/ui/package-lock.json ./
RUN npm ci
COPY demo/s3-browser/ui/ ./
# docs/screenshots/ is synced into the UI by scripts/copy-screenshots.mjs
# (prebuild hook). The markdown itself is NOT bundled — see the Rust stage.
COPY docs/ /app/docs/
# Cargo.toml is the single source of truth for the version string. The
# bundle deliberately does NOT embed it (nor a build time): the fingerprint
# guard below reads it to prove the built dist/ carries neither. Copying it
# also makes a version bump invalidate this layer.
COPY Cargo.toml /app/Cargo.toml
# No frontend source maps: they are opt-in in vite.config.ts (DGP_UI_SOURCEMAP=1)
# because dist/ is embedded and served to anonymous callers.
RUN npm run build

# ── Build stage: Rust ──
# Pin the Rust toolchain (the floating `rust:1-bookworm` tag drifts and has
# caused reproducibility breaks). NOTE: we deliberately do NOT use cargo-chef
# here — cargo-chef 0.1.77's prepare/cook round-trip writes a recipe whose
# auto-discovered targets carry a target-level `edition`, which modern `cargo
# build` rejects as a hard error ("failed to parse manifest"), breaking the
# image build on every recent Rust. A plain single-stage build is correct and
# robust; dependency compilation is cached by buildx's GHA layer cache across
# release runs, so the lost cargo-chef dep-layer is not a meaningful regression.
FROM rust:1.100-bookworm AS rust-build
RUN apt-get -o Acquire::Retries=3 update && apt-get install -y --no-install-recommends \
    pkg-config xdelta3=3.0.11-dfsg-1.2 \
    && rm -rf /var/lib/apt/lists/* \
    # Pin xdelta3 so the delta FORMAT the proxy produces can't silently drift on
    # a base-image bump (newer xdelta3 armors by default — see codec.rs `-a`).
    # Assert it actually landed.
    && xdelta3 -V 2>&1 | grep -q "3.0.11"
WORKDIR /app
COPY Cargo.toml Cargo.lock build.rs ./
COPY src/ src/
# Product docs are embedded in the binary (rust-embed in src/demo.rs) and
# served session-gated at /_/api/docs.
COPY docs/product/ docs/product/
# Cargo.toml declares `[[bench]] name = "codec"` → cargo needs benches/codec.rs
# present to even PARSE the manifest (without it: "can't find `codec` bench …
# failed to parse manifest"). This was the real cause of the release build
# failure — the bench was added to Cargo.toml but never copied into the image.
COPY benches/ benches/
COPY --from=ui-build /app/demo/s3-browser/ui/dist demo/s3-browser/ui/dist
# Fingerprint guard on the dist this binary embeds. It runs HERE, not in the
# node:alpine UI stage: that image has no bash and its BusyBox grep has no
# --include, which would make the script fail (or, worse, pass vacuously).
COPY scripts/check-bundle-fingerprints.sh scripts/check-bundle-fingerprints.sh
COPY scripts/cargo-jobs.sh scripts/cargo-jobs.sh
RUN ./scripts/check-bundle-fingerprints.sh demo/s3-browser/ui/dist Cargo.toml
# Parallel jobs from the memory budget, not the CPU count: cargo alone starts
# one rustc per CPU and a build container with a modest memory limit is killed
# mid-build (scripts/cargo-jobs.sh has the measured per-job peaks).
RUN CARGO_BUILD_JOBS="$(./scripts/cargo-jobs.sh)" cargo build --profile dist --locked

# ── Runtime ──
# Security notes:
# - Runs as non-root user 'dg' (least privilege).
# - Only ca-certificates, curl, chrony/ntpstat and xdelta3 are installed.
#   curl is required for the HEALTHCHECK probe.
# - No secrets are embedded in the image — all credentials are provided at runtime
#   via environment variables or mounted config files.
#
# Kubernetes / container orchestrator hardening (apply in your deployment manifest):
#   securityContext:
#     runAsNonRoot: true
#     readOnlyRootFilesystem: true
#     allowPrivilegeEscalation: false
#     capabilities:
#       drop: [ALL]
#   # Mount a writable volume for the config DB and data directory:
#   volumeMounts:
#     - name: data
#       mountPath: /data
#     - name: tmp
#       mountPath: /tmp
FROM debian:bookworm-slim

LABEL org.opencontainers.image.title="DeltaGlider Proxy" \
      org.opencontainers.image.description="S3-compatible proxy with transparent delta compression" \
      org.opencontainers.image.vendor="DeltaGlider" \
      org.opencontainers.image.source="https://github.com/beshu-tech/deltaglider_proxy" \
      org.opencontainers.image.licenses="BUSL-1.1"

# Install ca-certificates (HTTPS) and curl (healthcheck).
# xdelta3 is copied from build stage to reduce apt dependency surface.
# `upgrade` takes the Debian security fixes that the base image does not
# have yet: the published debian:bookworm-slim can lag them by weeks
# (perl-base CVEs, October 2026), and a scanner reports them against us.
# Retries handle an unreliable deb.debian.org. A failure fails the build: an
# image without curl is always unhealthy, and one without ca-certificates
# cannot reach an HTTPS backend.
# CI sets APT_REFRESH to a new value per run, so a cached layer cannot hold old packages.
ARG APT_REFRESH=0
RUN echo "apt refresh ${APT_REFRESH}" && apt-get -o Acquire::Retries=5 update && apt-get upgrade -y --no-install-recommends \
    && apt-get install -y --no-install-recommends \
    ca-certificates curl ntpstat chrony \
    && rm -rf /var/lib/apt/lists/*
RUN groupadd --system dg && useradd --system --gid dg --no-create-home dg
COPY --from=rust-build /app/target/dist/deltaglider_proxy /usr/local/bin/
COPY --from=rust-build /usr/bin/xdelta3 /usr/bin/xdelta3
RUN mkdir -p /data && touch /data/.dg-root && chown -R dg:dg /data
USER dg
WORKDIR /data
EXPOSE 9000
ENV DGP_LISTEN_ADDR=0.0.0.0:9000
HEALTHCHECK --interval=15s --timeout=3s --retries=3 \
    CMD curl -f http://localhost:9000/_/health || exit 1
ENTRYPOINT ["deltaglider_proxy"]
