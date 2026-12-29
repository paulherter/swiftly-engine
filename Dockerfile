# syntax=docker/dockerfile:1
# Swiftly Engine image: Rust binary + jellyfin-ffmpeg in one container.
#   podman build --platform linux/amd64 -t swiftly-engine:dev .
#   podman build --target runtime-base ...   (runtime without the server binary)
# Multi-arch (linux/amd64 + linux/arm64) from this one file: see "Multi-arch image" in DEVELOPING.md.
#   podman build --platform linux/arm64 -t swiftly-engine:dev-arm64 .
# The Rust build always runs natively on the build host (BUILDPLATFORM) and cross-compiles for the
# target (TARGETARCH); only the small runtime stage (apt + jellyfin-ffmpeg) runs per target platform.

ARG RUST_VERSION=1.99.0
ARG DEBIAN_RELEASE=bookworm
# Crate and binary names; the crate is built with `-p ${PKG}`.
ARG PKG=engine-server
ARG BIN=swiftly-engine
# Pinned jellyfin-ffmpeg package (repo.jellyfin.org) and the repo key fingerprint.
ARG FFMPEG_PACKAGE=jellyfin-ffmpeg7
ARG FFMPEG_VERSION=7.1.4-3-bookworm
ARG JELLYFIN_KEY_FPR=4918AABC486CA052358D778D49023CD01DE21A7B

# ---- web: the browser UI, built here so a clean checkout needs no local npm step -------
FROM --platform=$BUILDPLATFORM docker.io/library/node:22-${DEBIAN_RELEASE}-slim AS web
WORKDIR /src
# The build reads design/tokens.json and writes ../crates/engine-web/dist (web/scripts/*.mjs).
COPY design/tokens.json design/tokens.json
COPY web/package.json web/package-lock.json web/
RUN cd web && npm ci --no-audit --no-fund
COPY web web
RUN cd web && npm run build \
 && test -f /src/crates/engine-web/dist/index.html \
 && test -d /src/crates/engine-web/dist/_app

# ---- builder -------------------------------------------------------------
FROM --platform=$BUILDPLATFORM docker.io/library/rust:${RUST_VERSION}-${DEBIAN_RELEASE} AS builder
ARG TARGETARCH
ARG PKG
ARG BIN
# The image tag becomes the version the server reports (`/System/Info`, logs).
ARG VERSION=dev
ENV SWIFTLY_VERSION=${VERSION}
# The ed25519 public key that self-updates are checked against, 64 hex characters. Empty: the key
# built into the source (none, so no download is accepted and updates come as a new image).
ARG UPDATE_PUBKEY=
# The GitHub account whose releases the server looks at once a day. Empty: the server does not look.
ARG REPO_OWNER=
# 1: the build stops when the TMDB key is missing or a placeholder (release builds). It is part of the cache key on purpose:
# BuildKit leaves a secret out of it, so a layer built without the key could otherwise pass for one with it.
ARG REQUIRE_TMDB_KEY=
WORKDIR /src
COPY . .
# The embedded web UI comes from the web stage, never from files in the checkout.
COPY --from=web /src/crates/engine-web/dist crates/engine-web/dist
# amd64: native build. arm64: cross-compile with the Debian aarch64 gcc (the C deps aws-lc, ring,
# sqlite, zstd, libwebp are compiled by it), so the Rust build never runs under qemu.
# The TMDB key built into the release comes in as a BuildKit/podman secret (`--secret
# id=tmdb_key,src=<file>`), lives only in this step's environment (never in an ARG, ENV or layer;
# tracing is off while it is read) and is compiled into the binary by `option_env!`. Without the
# secret the build says so and TMDB stays off until the user gives a key; REQUIRE_TMDB_KEY=1 stops it instead.
# The build cache is shared by every checkout, and cargo tells changes by file time only: sources get a fresh time
# once the cache is ours (sharing=locked), else crates built from another branch pass for this one's.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target,id=swiftly-target-${TARGETARCH},sharing=locked \
    --mount=type=secret,id=tmdb_key,required=false \
    set -eu; \
    if [ -s /run/secrets/tmdb_key ]; then \
      SWIFTLY_TMDB_BUILTIN_KEY="$(head -n 1 /run/secrets/tmdb_key | tr -d '[:space:]')"; \
      export SWIFTLY_TMDB_BUILTIN_KEY; \
    fi; \
    if ! why="$(printf '%s\n' "${SWIFTLY_TMDB_BUILTIN_KEY:-}" | sh scripts/check-tmdb-key.sh 2>&1)"; then \
      if [ "${REQUIRE_TMDB_KEY}" = 1 ]; then echo "ERROR: build secret tmdb_key: ${why}" >&2; exit 1; fi; \
      echo "WARNING: build secret tmdb_key: ${why}. On this build titles and pictures need a key of the user" >&2; \
    fi; \
    if [ -n "${REPO_OWNER}" ]; then export SWIFTLY_REPO_OWNER="${REPO_OWNER}"; fi; \
    if [ -n "${UPDATE_PUBKEY}" ]; then export SWIFTLY_UPDATE_PUBKEY="${UPDATE_PUBKEY}"; fi; \
    set -x; \
    case "${TARGETARCH:-amd64}" in \
      amd64) triple=x86_64-unknown-linux-gnu ;; \
      arm64) triple=aarch64-unknown-linux-gnu ;; \
      *) echo "unsupported TARGETARCH=${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    if [ "$triple" = aarch64-unknown-linux-gnu ] && [ "$(uname -m)" != aarch64 ]; then \
      apt-get update; \
      apt-get install -y --no-install-recommends gcc-aarch64-linux-gnu g++-aarch64-linux-gnu libc6-dev-arm64-cross; \
      rm -rf /var/lib/apt/lists/*; \
      rustup target add "$triple"; \
      export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
             CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++ \
             AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar \
             CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc; \
    fi; \
    find . -path ./target -prune -o -type f -exec touch {} +; \
    cargo build --release --locked -p "${PKG}" --target "$triple"; \
    if grep -qa swiftly-lab-delete "target/$triple/release/${BIN}"; then echo "ERROR: this is an engine of the lab" >&2; exit 1; fi; \
    install -D "target/$triple/release/${BIN}" "/out/${BIN}"; \
    install -D "target/$triple/release/swiftly-launcher" /out/swiftly-launcher

# ---- runtime-base: everything except our binary --------------------------
FROM docker.io/library/debian:${DEBIAN_RELEASE}-slim AS runtime-base
ARG DEBIAN_RELEASE
ARG FFMPEG_PACKAGE
ARG FFMPEG_VERSION
ARG JELLYFIN_KEY_FPR
ENV DEBIAN_FRONTEND=noninteractive
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends ca-certificates curl gnupg tini fonts-dejavu-core tzdata; \
    curl -fsSL https://repo.jellyfin.org/jellyfin_team.gpg.key -o /tmp/jellyfin.key; \
    got="$(gpg --show-keys --with-colons /tmp/jellyfin.key | awk -F: '/^fpr/{print $10; exit}')"; \
    [ "$got" = "${JELLYFIN_KEY_FPR}" ] || { echo "Jellyfin key fingerprint mismatch: $got" >&2; exit 1; }; \
    gpg --dearmor < /tmp/jellyfin.key > /usr/share/keyrings/jellyfin.gpg; \
    echo "deb [signed-by=/usr/share/keyrings/jellyfin.gpg] https://repo.jellyfin.org/debian ${DEBIAN_RELEASE} main" \
      > /etc/apt/sources.list.d/jellyfin.list; \
    apt-get update; \
    apt-get install -y --no-install-recommends "${FFMPEG_PACKAGE}=${FFMPEG_VERSION}"; \
    apt-get purge -y --auto-remove curl gnupg; \
    rm -rf /var/lib/apt/lists/* /tmp/jellyfin.key; \
    groupadd --gid 1000 swiftly; \
    useradd --uid 1000 --gid 1000 --no-create-home --shell /usr/sbin/nologin swiftly; \
    install -d -o 1000 -g 1000 -m 0700 /config; \
    install -d -o 1000 -g 1000 -m 0755 /cache

ENV SWIFTLY_FFMPEG=/usr/lib/jellyfin-ffmpeg/ffmpeg \
    SWIFTLY_FFPROBE=/usr/lib/jellyfin-ffmpeg/ffprobe \
    SWIFTLY_CONFIG_DIR=/config \
    SWIFTLY_CACHE_DIR=/cache \
    SWIFTLY_PORT=8096 \
    TZ=UTC \
    MALLOC_ARENA_MAX=2 \
    MALLOC_TRIM_THRESHOLD_=131072 \
    MALLOC_MMAP_THRESHOLD_=131072
# glibc malloc: two arenas instead of eight per core (the many short-lived threads of the
# image warm-up and the scans each kept their own freed pages), and big buffers (decoded pictures,
# above 128 KiB) are mapped and returned to the system when freed. Idle RSS after a start burst.
VOLUME ["/config", "/cache"]
EXPOSE 8096/tcp
# No USER line on purpose: the container starts as root only to give /config and /cache to PUID:PGID,
# add the render-node group, and drops all privileges before anything else runs (privdrop.rs).
# A `user:` in compose skips that phase and runs unprivileged from the first instruction.
ENV PUID=1000 \
    PGID=1000
STOPSIGNAL SIGTERM

# ---- runtime: final image ------------------------------------------------
FROM runtime-base AS runtime
ARG BIN
ARG VERSION=dev
ARG REVISION=unknown
ARG CREATED=unknown
LABEL org.opencontainers.image.title="Swiftly Engine" \
      org.opencontainers.image.description="Self-hosted media server in Rust with a Jellyfin-compatible API" \
      org.opencontainers.image.licenses="MPL-2.0" \
      org.opencontainers.image.vendor="Swiftly" \
      org.opencontainers.image.source="https://github.com/paulherter/swiftly-engine" \
      org.opencontainers.image.documentation="https://github.com/paulherter/swiftly-engine#readme" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}" \
      org.opencontainers.image.created="${CREATED}" \
      org.opencontainers.image.base.name="docker.io/library/debian:bookworm-slim"
COPY --from=builder /out/${BIN} /usr/local/lib/swiftly/swiftly-engine
# `swiftly-engine` is the launcher: it starts the newest verified download from /config/updates when
# that is newer than the binary above, else that one, and goes back when a new version does not
# start. `swiftly-engine backup|admin` reach the version that runs.
COPY --from=builder /out/swiftly-launcher /usr/local/bin/swiftly-engine
# `swiftly-engine healthcheck` (ARCHITECTURE 2.14) probes the local port; no curl in the image.
HEALTHCHECK --interval=30s --timeout=5s --start-period=120s --retries=3 \
    CMD ["/usr/local/bin/swiftly-engine", "healthcheck"]
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/swiftly-engine"]
CMD ["serve"]
