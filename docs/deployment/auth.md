---
icon: lucide/key-round
---

# Authentication

Every request to the API and `/mcp` needs a credential, except the health probes, the docs and the UI shell.
There are two kinds:

- **API keys** (`sk_…`) for scripts, CI and MCP clients. Create and revoke them with `skills-mcp keys`.
- **OIDC tokens** from an identity provider, for people. Clients can send the provider's JWT access token,
  and the [web UI](../skills/ui.md) signs users in with a "Sign in with" button.

A credential holds the `read` scope, the `write` scope, or both. `GET` and the MCP endpoint need `read`, and
any other request needs `write`. The server refuses to start unless at least one API key is active or an
identity provider is configured.

## API keys

```sh
skills-mcp keys create --name ci-deploy --scope read --scope write   # prints the key once
skills-mcp keys list                                                 # names and scopes, never keys
skills-mcp keys revoke ci-deploy                                     # refuses it, and sessions made from it
```

Clients send the key as `Authorization: Bearer <key>`. The server stores only a SHA-256 hash of each key.

## Identity provider

Set `AUTH_OIDC_ISSUER` and `AUTH_OIDC_AUDIENCE` to accept JWT access tokens. The audience is the absolute URL of the
MCP endpoint, such as `https://skills.example.com/mcp`. A token must be signed with an asymmetric algorithm, not be
expired, and carry the audience in `aud`. Its scopes come from the `scope` claim
(or the claim named by `AUTH_OIDC_SCOPE_CLAIM`), as `skills:read`, `skills:write` and `skills:admin` by default.
A token with the admin scope can manage API keys over the API.

**MCP clients.** The server publishes its protected-resource metadata (RFC 9728) at
`/.well-known/oauth-protected-resource/mcp`, and a request without a valid token gets a `401` whose
`WWW-Authenticate` header points there. A client reads the metadata to find the issuer in
`authorization_servers`, and requests the scopes it lists. The client must send the MCP URL as the `resource`
parameter (RFC 8707), so the token's `aud` matches `AUTH_OIDC_AUDIENCE`. The metadata is served only when an
identity provider is configured. It is public, so it needs no key. The metadata lists only the read scope used by
MCP tools. The HTTP management API's write and admin scopes are not advertised to MCP clients.

When browser sign-in is configured, skills-mcp also acts as an OAuth authorization server for CIMD clients.
It publishes `/.well-known/oauth-authorization-server`, accepts authorization-code with PKCE and refresh-token
grants, and fetches each CIMD document from its public HTTPS URL. Authorization codes are single-use and
short-lived. skills-mcp issues encrypted, scoped access tokens that wrap provider tokens, so a user's additional
provider permissions do not expand the client's consent. Refresh tokens are encrypted and bound to the CIMD
client, so harnesses refresh through `POST /oauth/token` without repeating interactive login.
The provider must issue refresh tokens and accept `<AUTH_PUBLIC_URL>/oauth/callback` as a redirect URI. Before
redirecting to the provider, skills-mcp shows the user only scopes needed by MCP tools. The current MCP tools are
read-only, so the consent screen offers only read access. The HTTP management API's write and admin permissions
are not MCP tool scopes and are not offered to MCP clients. Both `serve` and `api` expose the MCP OAuth endpoints;
`api` additionally serves the management API and UI.

For browser sign-in, also set these, and create a client for the UI at the provider:

- **Client:** authorization code flow with PKCE (S256). A public client needs no secret. For a confidential
  client, set `AUTH_OIDC_CLIENT_SECRET`.
- **Redirect URIs:** `<AUTH_PUBLIC_URL>/api/v1/auth/callback` for the web UI and
  `<AUTH_PUBLIC_URL>/oauth/callback` for MCP clients.
- **Scopes:** allow `openid offline_access`, the read, write and admin scopes. The provider must issue
  refresh tokens, so sessions can outlive one access token.

```sh
export AUTH_OIDC_ISSUER=https://login.example.com/realms/skills
export AUTH_OIDC_AUDIENCE=https://skills.example.com/mcp
export AUTH_OIDC_CLIENT_ID=skills-ui
export AUTH_PUBLIC_URL=https://skills.example.com
export AUTH_ENCRYPTION_KEY="$(openssl rand -base64 32)"
```

Every setting is in [Configuration](../reference/configuration.md#authentication).

## What the server keeps

- **Session cookie:** a random id. The server stores only its hash. The cookie is `HttpOnly`, `SameSite=Lax`,
  and `Secure` over HTTPS, so page scripts cannot read it.
- **Sign-in cookie:** during a browser sign-in, the server sets a short-lived `HttpOnly` cookie holding the hash of
  the sign-in's `state`. The callback is refused unless that cookie is present, so a sign-in another person started
  cannot be completed in your browser. It is cleared on return.
- **Provider tokens:** the server encrypts the refresh token and the sign-in verifier with AES-256-GCM, keyed by
  `AUTH_ENCRYPTION_KEY`. The key is never stored in the database. Changing it ends existing browser sessions.
- **Cross-site writes:** a browser write that carries the session cookie must send an `Origin` header matching
  `AUTH_PUBLIC_URL`. Other sites are refused.
- **Who made a change:** each skill records its creator and last writer as the key name or `oidc:<subject>`.
  The server also logs every write under the `audit` target.

## Setting up a deployment

**Compose.** The `api` service restarts until a key exists. Create one, then restart the service:

```sh
docker compose run --rm --no-deps api keys create --name admin --scope read --scope write
docker compose restart api
```

**Kubernetes.** Set the `auth` values in the chart. To create the first key on install, set
`bootstrapKey.enabled=true`, then read the key from the Job's log once and delete the Job. See
[Kubernetes](kubernetes.md).

**From source.** Run `cargo run -p skills-mcp -- keys create --name admin --scope read --scope write`
against the same database.

To rotate a key, create a new one, move the clients over, and revoke the old one.
