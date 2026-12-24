# Contributing

## Setup

Either:

- **Nix:** `nix develop` provides the pinned Rust toolchain, `just`, `uv` (for the docs), `prek`, Node.js,
  pnpm, Helm and Docker Compose. The flake must be tracked by git (or use `nix develop "path:$PWD"`).
- **Without Nix:** install the toolchain from `rust-toolchain.toml` with rustup, plus a C compiler,
  `perl` and `make`. libpq and OpenSSL are built from source, so no system libraries are needed. For the
  web UI, install Node.js 26 and pnpm 12.26.0 (the version in `ui/package.json`), and `uv` for the docs.

Postgres and Garage (S3-compatible storage) run in Docker: `just db-up` starts Postgres on
`localhost:5432`, and `just s3-up` followed by `just s3-setup` starts Garage on `localhost:3900` with a
bucket and dev key.

## Checks

```sh
just check              # fmt, clippy (warnings are errors) and unit tests; no database needed
just ui-check           # web UI: type check, lint and format check
just test-integration   # Postgres and S3 tests; needs the services above
```

The Postgres integration tests are `#[ignore]`d, so `cargo test` skips them. They fail with a clear
message if `TEST_DATABASE_URL` is unset. Run `just check` before pushing.

CI runs the same checks, plus the integration tests, the UI build, the docs build, the Helm chart checks,
the Dockerfile lint and a check that the generated API types are current. See `.github/workflows/ci.yml`.
To enable the git hooks in `prek.toml`, run `prek install`.

## Changing the Helm chart

After a change under `charts/skills-mcp`, run the checks CI runs:

```sh
helm lint charts/skills-mcp --set database.existingSecret=skills-db
helm lint charts/skills-mcp --set postgresql.enabled=true
```

## Pull requests

- Keep each change focused, and describe the behaviour change in the PR.
- Add or update tests for new behaviour, especially write-path rules in `skills-store`.
- Update the docs in the same PR when behaviour or design changes: the matching page in `docs/`, and
  `README.md` or `docs/architecture/index.md` when the change is user-facing or structural.
- The OpenAPI spec is generated from code. Change the handlers and DTOs, not the spec. Print it with
  `skills-mcp openapi`. The web UI's client types in `ui/src/lib/api/schema.d.ts` are generated from it: after
  an API change, run `just ui-types` and commit the result. CI fails if the file is out of date.
- Keep dependencies minimal and justify new ones.
- Use a conventional commit message as your PR title. Release Please uses conventional commits on `main` to open or update a release PR; merging it creates the version tag and GitHub release.

## Documentation

The docs live in `docs/` and build with [Zensical](https://zensical.org). Run `just docs-serve` to
preview them, and `just docs-build` for the strict build that CI runs. CI pins Zensical to 0.1.5, as `just docs-build` does.

- The site's navigation is in `zensical.toml`. A new page must be listed there, or it won't appear in
  the sidebar.
- Each page starts with front matter that sets its sidebar icon, for example `icon: lucide/rocket`.
- Link to other pages with relative paths, and to a heading with `#anchor`. The build runs in strict
  mode, so a broken link fails it.
- Keep each page to one topic. Put reference material (flags, variables, errors) in one place and link to
  it, rather than repeating it.
- Documentation reads from the code. Check the page against the code you change, and update it in the
  same change as the behaviour it describes.

## Reporting security issues

See [SECURITY.md](SECURITY.md). Don't open a public issue for a vulnerability.
