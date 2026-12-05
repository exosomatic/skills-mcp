set dotenv-load := true

default: check

build:
    cargo build --release

check:
    cargo fmt --all -- --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked

# Unit tests only; no database needed.
test:
    cargo test --locked

# Postgres and S3 integration tests. Defaults point at the compose services (`just db-up`,
# `just s3-up`, `just s3-setup`). TEST_DATABASE_URL overrides the database. TEST_S3_BUCKET must be a
# bucket that holds nothing else: the GC tests sweep it.
test-integration:
    TEST_DATABASE_URL="${TEST_DATABASE_URL:-postgres://skills:${POSTGRES_PASSWORD:-skills}@localhost:5432/skills}" \
    TEST_S3_ENDPOINT="${TEST_S3_ENDPOINT:-http://127.0.0.1:3900}" \
    TEST_S3_BUCKET="${TEST_S3_BUCKET:-skills-test}" \
    TEST_S3_REGION="${TEST_S3_REGION:-garage}" \
    AWS_ACCESS_KEY_ID="${AWS_ACCESS_KEY_ID:-${S3_ACCESS_KEY_ID:-GK0123456789abcdef01234567}}" \
    AWS_SECRET_ACCESS_KEY="${AWS_SECRET_ACCESS_KEY:-${S3_SECRET_ACCESS_KEY:-0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef}}" \
    cargo test -p skills-store --tests -- --ignored

# Web UI (ui/): a SvelteKit app built to static files. The skills-mcp crate embeds ui/build,
# so rebuild the binary after `ui-build`.
ui-install:
    cd ui && pnpm install --frozen-lockfile

# Dev server on :5173. It forwards /api to a server on :8080 (`skills-mcp api`).
ui-dev: ui-install
    cd ui && pnpm run dev

ui-build: ui-install
    cd ui && pnpm run build

ui-check: ui-install
    cd ui && pnpm run check && pnpm run lint && pnpm run fmt:check

ui-fmt: ui-install
    cd ui && pnpm run fmt

# Regenerates ui/src/lib/api/schema.d.ts from the server's OpenAPI document.
ui-types:
    cargo build -q -p skills-mcp && target/debug/skills-mcp openapi > target/openapi.json && cd ui && pnpm run types

docs-serve:
    uvx zensical==0.1.5 serve

docs-build:
    uvx zensical==0.1.5 build --clean --strict

db-up:
    docker compose up -d db

db-down:
    docker compose down

# Object storage (Garage) for skill content. Run `s3-setup` once after `s3-up`.
s3-up:
    docker compose up -d garage

s3-setup:
    bash deploy/garage/setup.sh
