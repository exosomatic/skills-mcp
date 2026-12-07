# syntax=docker/dockerfile:1@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183

# UI stage: builds the web UI as static files. The Rust build embeds them.
FROM docker.io/library/node:26-bookworm-slim@sha256:c54438ba7af5c051f986abcbd084d07111a0c442343f3c27941806a4dddcb57c AS ui
WORKDIR /ui
# pnpm is pinned to the version in ui/package.json (packageManager).
RUN npm install -g pnpm@12.26.0
COPY ui/package.json ui/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY ui/ ./
RUN pnpm run build

# Build stage: compiles the release binary. libpq and OpenSSL are built statically
# (pq-sys `bundled`), so the runtime image needs no shared libraries beyond glibc.
FROM docker.io/library/rust:1.100.1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS build
WORKDIR /src
# Compile the dependencies first, from stub sources, in a layer that stays cached while only
# the workspace's own code changes. CI exports these layers (`cache: true`); a BuildKit cache
# mount would not survive between runs. build.rs and the migrations are read by the real build only.
COPY --parents Cargo.toml Cargo.lock crates/*/Cargo.toml ./
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    for dir in crates/*/; do \
      mkdir -p "${dir}src" && echo 'pub fn stub() {}' > "${dir}src/lib.rs"; \
    done \
    && echo 'fn main() {}' > crates/skills-mcp/src/main.rs \
    && echo 'fn main() {}' > crates/skills-mcp/build.rs \
    && cargo build --release --locked -p skills-mcp
COPY . .
COPY --from=ui /ui/build /src/ui/build
# Touch the real sources so they are newer than the stub build artifacts, or Cargo would keep them.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    find crates -type f -exec touch {} + \
    && cargo build --release --locked -p skills-mcp \
    && mkdir -p /out/data \
    && cp target/release/skills-mcp /out/skills-mcp \
    && chown 65532:65532 /out/data

# Runtime stage: distroless, non-root, no shell or package manager.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:29ee70762214fe8190cea04ef1c0a84a8365879e047ce8f911ae5a5ab2355fa2
COPY --from=build /out/skills-mcp /usr/local/bin/skills-mcp
# Default content directory (CONTENT_BACKEND=filesystem). Owned by the nonroot user, so a new named
# volume mounted here is writable.
COPY --from=build --chown=65532:65532 /out/data /data
LABEL org.opencontainers.image.title="skills-mcp" \
      org.opencontainers.image.description="Serve agent skills over MCP and a management API, backed by Postgres." \
      org.opencontainers.image.licenses="Apache-2.0"
ENV RUST_BACKTRACE=0
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/skills-mcp"]
# Default: run the management API on all interfaces. Override the command to run
# `migrate` or `serve` (MCP alone) instead.
CMD ["api", "--bind", "0.0.0.0:8080"]
