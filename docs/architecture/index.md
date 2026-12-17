---
icon: lucide/blocks
---

# Architecture

skills-mcp keeps agent skills in Postgres and their file content in a directory or S3-compatible object
storage. It serves them through two interfaces: an MCP server over Streamable HTTP, which reads, and a
management HTTP API, which also writes. Both read through the same storage traits. Server instances hold no
state, so several can run against the same database and bucket.

```mermaid
flowchart LR
  MCP[MCP client] -- HTTP JSON-RPC at /mcp --> P[skills-mcp-server: rmcp server]
  HTTP[HTTP client] -- REST --> A[api]
  A -- auth --> AU[skills-auth: OIDC and sessions]
  P --> L[SkillSource trait]
  A --> L
  A -- API writes --> W[SkillWriter trait]
  G[Declarative sources] -- snapshots --> R[SkillReconciler trait]
  L --> S[PgSkillStore]
  W --> S
  R --> S
  AU --> SS[SessionStore trait]
  SS --> S
  S --> DB[(Postgres: metadata)]
  S --> OBJ[(File content: directory or S3)]
```

## Crates

| Crate | Role |
|-------|------|
| `skills-core` | Domain types, path and URI rules, `SKILL.md` parsing, write validation, and storage traits (`SkillSource`, `SkillWriter`, `SkillReconciler`, `SessionStore`, `Health`) and auth types. No I/O. |
| `skills-store` | Diesel schema, migrations, `PgSkillStore` (the Postgres implementation of the traits) and the `BlobStore` for file content: `FsBlobs` (a directory) and `S3Blobs`. |
| `skills-mcp-server` | The MCP server built on rmcp. It reads through a `SkillSource`, so it depends on no storage crate. |
| `skills-auth` | Trust in an identity provider: JWT verification and browser sign-in (`oidc`), the session service (`sessions`), and encryption of the provider tokens (`secrets`). It depends on the `SessionStore` trait, not on Postgres. |
| `skills-mcp` | The binary (package `skills-mcp`). `cli.rs` holds the options, `setup.rs` wires the services, `auth.rs` checks each request, `api/` is the HTTP API (axum with utoipa), and `api/ui.rs` embeds the web UI from `ui/build`. |
| `ui/` (not a crate) | The SvelteKit web UI. It calls the HTTP API, and its static build is embedded by `skills-mcp`. |

## Data model

- `skills`: one row per skill. `path` is unique (e.g. `acme/billing/refunds`), and `frontmatter` holds the
  parsed `SKILL.md` frontmatter as JSONB.
- `skill_files`: one row per file, unique on `(skill_id, file_path)`. It holds the MIME type, the `sha256:`
  digest, the size, and `object_key`, the object that holds the content.
- `skill_sources`, `skill_source_skills` and `skill_file_sources`: stable source identities and the skill and
  file contributions each source owns. Non-editable source-owned skills reject API writes and deletes.
- Content objects: `content/<uuid>`, one per upload.

- `skills` and `skill_files` also record who made each change: `created_by` and `updated_by` on skills, and
  `updated_by` on files. These hold the caller's API key name or `oidc:<subject>`. Rows from before this was
  recorded are empty.
- `api_keys`: one row per key, with a unique name, the SHA-256 of the key, its scopes, and its creator
  (`created_by`). Revoking sets `revoked_at`.
- `sessions` and `login_requests`: browser sessions and the sign-ins in progress. The session cookie's id is
  stored only as a hash. The provider tokens and the PKCE verifier are encrypted with `AUTH_ENCRYPTION_KEY`.

Migrations are embedded in the binary and applied by `skills-mcp migrate`.

## Storage

Metadata is in Postgres, and file content is in object storage, so skills can be many and large without
bloating the database. Skills are capped at 16 MiB and 512 files each.

Writes upload content first, then commit the metadata in one transaction. Garbage collection removes objects
that no row names. The [paths and writes](writes.md) page has the steps and the failure rules.

Object storage failures fail fast. Transient errors retry with backoff, and a circuit breaker stops calls to a
store that keeps failing. Writes and content reads then return 503 `storage_unavailable`. `/readyz` checks
only the database, so the rest of the API keeps serving.

The store is async. Metadata queries use `diesel-async` on a connection pool, sized by `DATABASE_POOL_SIZE`,
and S3 calls use the async client.

## Scaling

The server keeps no state between requests. MCP runs in stateless mode, so any replica can serve any request
and no session affinity is needed. To scale out, add replicas behind a load balancer. They all share the
database and content storage. Run `migrate` once per release, not per replica.

## Interfaces

- [MCP server](../skills/mcp.md): the endpoint and the read-only tools agents use.
- [Management API](../skills/api.md): the REST API that creates, changes and deletes skills.
- [Authentication](../deployment/auth.md): API keys, identity provider tokens and browser sessions. The
  server's `auth` module checks every request to the API and `/mcp` against them; `skills-auth` does the
  sign-in and session work behind it.
- [Web UI](../skills/ui.md): a Svelte app in `ui/` that uses the API. The `api` command embeds its build.
- [CLI](../reference/cli.md): the subcommands that start each interface, `sync` for directory snapshots, and the
  Kubernetes controller for `AgentSkill` resources. Both use `SkillReconciler`.

## Going deeper

- [Paths and writes](writes.md): how skill URIs resolve, the write path, and the limits.
- [Build and tests](testing.md): how the image is built and how the tests run.
