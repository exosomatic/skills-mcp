# Agent guide

Notes for AI coding agents working in this repo. The README and `docs/architecture/index.md` describe the
behaviour; this file covers working here.

## Commands

- `just check`: fmt check, clippy (`-D warnings`) and unit tests. No database needed. Run it before
  finishing a change.
- `just test-integration`: the Postgres and S3 integration tests, `#[ignore]`d in `crates/skills-store/tests/`.
  Start the database with `just db-up`, and Garage with `just s3-up` then `just s3-setup`. The recipe's
  defaults match those services; `TEST_DATABASE_URL` overrides the database.
- `target/debug/skills-mcp openapi`: prints the OpenAPI spec (needs no database).
- `just ui-types`: regenerates `ui/src/lib/api/schema.d.ts` from the spec. Run it after any API change; CI fails when it's stale.
- `just ui-check`: the web UI's type check, lint and format check, as CI runs them.
- `just docs-build`: strict docs build, as CI runs it. `just docs-serve` previews the site.

## Layout

- `crates/skills-core`: domain types, validation, storage traits (`SkillSource`, `SkillWriter`, `SessionStore`, `Health`). Keep I/O out of here.
- `crates/skills-store`: Diesel schema, migrations, Postgres implementation of the traits (`read.rs`, `write.rs`), `BlobStore` for S3 content.
- `crates/skills-mcp-server`: the MCP server on rmcp. Reads through `SkillSource`; must not depend on `skills-store`.
- `crates/skills-auth`: OIDC verification and browser sessions (`oidc.rs`, `sessions.rs`, `secrets.rs`). Depends on `SessionStore`, not on Postgres.
- `crates/skills-mcp`: the binary (package `skills-mcp`). `cli.rs` (options), `setup.rs` (wiring), `auth.rs` (request checks), `api/` (HTTP handlers).
- `charts/skills-mcp`: Helm chart. `deploy/garage`: local and CI Garage config and setup script.
- `docs/`: the user docs site (Zensical). Its nav is in `zensical.toml`.

## Conventions

- Toolchain is pinned in `rust-toolchain.toml`; edition 2024.
- All skill writes go through `check_write` and the transactional store methods. Don't bypass them.
- Clippy warnings are errors. Fix them rather than adding `allow`.
- Keep docs short. When behaviour, config, or an error code changes, update the matching page in `docs/`
  in the same change. Update the README and `docs/architecture/index.md` when the design changes.
  Check claims against the code, not memory: the docs cite env vars, defaults, routes and error codes.
