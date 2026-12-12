---
icon: lucide/sliders-horizontal
---

# Configuration

Every setting is an environment variable, and most have a matching command-line flag. Command-line
flags take precedence over the environment.

## Core settings

| Variable | Flag | Required | Purpose |
|----------|------|----------|---------|
| `DATABASE_URL` | `--database-url` | yes, except for `openapi` | Postgres connection URL, e.g. `postgres://user:pass@host:5432/skills`. Parsed by libpq. TLS to Postgres (`sslmode`) is built in but hasn't been tested against a managed database. |
| `DATABASE_POOL_SIZE` | `--database-pool-size` | optional | Connections each process keeps open to Postgres. Defaults to `8`. |
| `DATABASE_POOL_TIMEOUT_SECS` | `--database-pool-timeout-secs` | optional | Seconds a request waits for a free connection before it fails. Defaults to `5`. |
| `MCP_ALLOWED_HOSTS` | `--allowed-host` | optional | Host names MCP accepts in the `Host` header, comma-separated. Empty means loopback only when bound to loopback, and any host otherwise. See the [CLI reference](cli.md#api). |
| `SKILLS_NO_UI` | `api --no-ui` | optional | Set to `true` to stop serving the [web UI](../skills/ui.md) at `/`. |

## Authentication

Every request to the API and `/mcp` needs a key or a token, sent as `Authorization: Bearer <credential>`.
The server refuses to start when neither an active API key nor an identity provider is configured. Create
keys with `skills-mcp keys`; see [Management API](../skills/api.md#authentication).

| Variable | Flag | Required | Purpose |
|----------|------|----------|---------|
| `AUTH_OIDC_ISSUER` | `--oidc-issuer` | optional | Issuer URL of an OpenID Connect provider. Setting it accepts its JWT access tokens. Must be `https`, or `http` for localhost. The provider's discovery document must name this issuer. |
| `AUTH_OIDC_AUDIENCE` | `--oidc-audience` | yes with `AUTH_OIDC_ISSUER` | The absolute URL of the MCP endpoint, such as `https://skills.example.com/mcp`. Tokens must list it in `aud`, and it is the resource that the protected-resource metadata names. |
| `AUTH_OIDC_JWKS_URL` | `--oidc-jwks-url` | optional | Where the signing keys are. Defaults to the `jwks_uri` in the discovery document. |
| `AUTH_OIDC_SCOPE_CLAIM` | `--oidc-scope-claim` | optional | Claim that lists the token's scopes, as a space-separated string or an array. Defaults to `scope`. |
| `AUTH_OIDC_READ_SCOPE` | `--oidc-read-scope` | optional | Scope value that grants `read`. Defaults to `skills:read`. |
| `AUTH_OIDC_WRITE_SCOPE` | `--oidc-write-scope` | optional | Scope value that grants `write`. Defaults to `skills:write`. |
| `AUTH_OIDC_ADMIN_SCOPE` | `--oidc-admin-scope` | optional | Scope value that grants `admin`, which manages API keys. Defaults to `skills:admin`. |
| `AUTH_OIDC_CLIENT_ID` | `--oidc-client-id` | optional | Client ID the server uses to sign users in through the [web UI](../skills/ui.md) and broker MCP client sign-in. Unset means browser sign-in and the CIMD OAuth proxy are off. |
| `AUTH_OIDC_CLIENT_SECRET` | `--oidc-client-secret` | optional | Client secret, for a confidential client. Leave unset for a public client, which relies on PKCE. |
| `AUTH_PUBLIC_URL` | `--public-url` | yes with `AUTH_OIDC_CLIENT_ID` | The origin users open, such as `https://skills.example.com`. Browser sessions and CIMD OAuth use it for redirects and OAuth issuer metadata. It must be an origin, with no path, query or fragment; the server refuses to start otherwise. |
| `AUTH_ENCRYPTION_KEY` | `--encryption-key` | yes with `AUTH_OIDC_CLIENT_ID` | 32-byte key, base64, that encrypts provider tokens, OAuth grants and sign-in verifiers (AES-256-GCM). Generate with `openssl rand -base64 32`. Changing it ends existing browser sessions and invalidates active CIMD refresh tokens. |
| `AUTH_SESSION_TTL_SECS` | `--session-ttl-secs` | optional | How long a browser session lasts before the user signs in again. Defaults to `43200` (12 hours). |

Browser sign-in runs on the server. It uses the authorization code flow with PKCE, and the server holds the
provider's tokens, refreshing them as needed. The tokens are encrypted in the database with
`AUTH_ENCRYPTION_KEY`. Session ids and API keys are stored as SHA-256 hashes, which allows the lookup a
request needs; they are random 256-bit values, so a fast hash is enough. The browser gets only a session
cookie. Register
`<AUTH_PUBLIC_URL>/api/v1/auth/callback` and `<AUTH_PUBLIC_URL>/oauth/callback` as redirect URIs at the provider.
The first is for the web UI; the second brokers MCP client sign-in. The server makes the token requests, so the
provider needs no CORS setup. The cookie is `HttpOnly`, `SameSite=Lax`, and `Secure` over
HTTPS. The sign-in also sets a short-lived `skills_login_state` cookie (`__Host-skills_login_state` over HTTPS)
that the callback must receive, so the browser that starts a sign-in must finish it. The provider must issue refresh tokens: the server asks for `offline_access`.

Tokens must be signed with an asymmetric algorithm (ES256/384, RS256/384/512, PS256/384/512 or EdDSA).
They must not be expired, and the server allows no clock-skew leeway. The caller is recorded as
`oidc:<sub>`.

## File content storage

File content is stored in a directory by default, or in an S3 bucket. `serve`, `api` and `gc-content`
need one of them; `migrate` and `openapi` don't.

| Variable | Flag | Required | Purpose |
|----------|------|----------|---------|
| `CONTENT_BACKEND` | `--content-backend` | optional | `filesystem` (default) stores content in `CONTENT_DIR`. `s3` stores it in the bucket below. |
| `CONTENT_DIR` | `--content-dir` | yes with `filesystem` | Directory that holds content. It must be writable by the server's user and persist across restarts. Created if missing. |

With `filesystem`, writes go to a temporary file in `CONTENT_DIR/.tmp`, are synced, then renamed into place.
Listing walks the whole directory, so `gc-content` slows as the number of files grows. Use S3 for large
stores. `S3_*` settings are ignored with `filesystem`.

### S3 settings

These apply when `CONTENT_BACKEND=s3`.

| Variable | Flag | Required | Purpose |
|----------|------|----------|---------|
| `S3_BUCKET` | `--s3-bucket` | yes | Bucket that holds skill file content. |
| `S3_ENDPOINT` | `--s3-endpoint` | optional | Endpoint of an S3-compatible service, e.g. `http://garage:3900`. Empty uses AWS. |
| `S3_REGION` | `--s3-region` | optional | Region name. Defaults to `us-east-1`. Compatible services accept any name. |
| `S3_PATH_STYLE` | `--s3-path-style` | optional | Address buckets by path. Set automatically when `S3_ENDPOINT` is set. |
| `S3_REQUEST_TIMEOUT_SECS` | `--s3-request-timeout-secs` | optional | Longest one S3 request may take. Defaults to `10`. |
| `S3_RETRIES` | `--s3-retries` | optional | Retries for a transient S3 failure (network error, 5xx, 429), with exponential backoff. Defaults to `2`. |
| `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` | none | yes, unless IAM or an AWS profile supplies credentials | Access key pair. The standard AWS credential chain is also used. |

## Skill sync

Used by the [`sync`](cli.md#sync) command. The Helm chart sets these from `skills.sync`.

| Variable | Flag | Required | Purpose |
|----------|------|----------|---------|
| `SYNC_DIR` | `sync --dir` | yes | Directory of skills to apply. |
| `SYNC_PREFIX` | `sync --prefix` | optional | Store path the skills live under. Empty means the top of the store. |
| `SYNC_PRUNE` | `sync --prune` | optional | Set to `true` to delete skills under the prefix that the directory no longer holds. |

## Telemetry

| Variable | Default | Purpose |
|----------|---------|---------|
| `OTEL_EXPORTER_OTLP_ENDPOINT` | unset | Enables export of traces, metrics and logs. |
| `OTEL_SERVICE_NAME` | `skills-mcp` | Service name on exported telemetry. |
| `RUST_LOG` | `info,rmcp=warn` | Log filter. |

The other standard `OTEL_*` variables are also read. See [Observability](../deployment/observability.md)
for the full list and what is emitted.
