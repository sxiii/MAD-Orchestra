# MAD-Orchestra — read-only control API + embedded UI.
# Multi-stage: build the release binary, ship it in a slim runtime with a
# non-root user. Compatible with Coolify (Dockerfile or Docker Compose),
# plain docker, and any orchestrator: config/db live under /data (volume).
# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS builder
WORKDIR /build
# Manifests first for layer caching; the release build needs lib+bin only.
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --bin mad-orchestra

FROM debian:bookworm-slim
# curl: container healthcheck; ca-certificates: outbound engine calls.
RUN apt-get update \
    && apt-get install -y --no-install-recommends curl ca-certificates \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --system --home /data --shell /usr/sbin/nologin madorch
COPY --from=builder /build/target/release/mad-orchestra /usr/local/bin/mad-orchestra
USER madorch
WORKDIR /data
# /data holds the workspace: project.toml, agents/, orchestra.db,
# PLAN.md/STATE.md. Mount it (or sub-mounts) as a volume.
VOLUME /data
EXPOSE 7878
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:7878/health || exit 1
ENTRYPOINT ["mad-orchestra"]
CMD ["serve", "--project", "/data/project.toml", "--addr", "0.0.0.0:7878"]