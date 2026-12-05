---
icon: lucide/flask-conical
---

# Build and tests

## Build and deploy

The `Dockerfile` compiles the release binary in a Rust stage. libpq and OpenSSL are statically
linked, and the binary is copied into a distroless image that runs as non-root. CI runs lints, tests,
the Helm chart checks and a container build on each change, and `publish.yml` pushes the image to GHCR on
`main` and `v*` tags. See [Deployment](../deployment/index.md) for running the image.

## Testing

- **Unit tests** need no database. They sit beside the code in `skills-core`, `skills-auth`, `skills-mcp-server` and `skills-mcp`.
  The MCP tests run the server over an in-memory stream and drive it with an rmcp client. They use an
  in-memory library that applies the same `check_write` validation as the store.
- **Integration tests** run against Postgres and Garage in `crates/skills-store/tests/`. They are
  `#[ignore]`d, so `cargo test` skips them. Run them with `just test-integration`; CI starts Garage with
  `deploy/garage/setup.sh`, which also creates `skills-test`, the bucket the tests use. The garbage
  collection tests sweep their bucket, so it must hold nothing else. Each test removes the skills it
  created when it ends, including when an assertion fails.
