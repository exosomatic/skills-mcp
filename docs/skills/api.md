---
icon: lucide/git-branch
---

# Management API

`skills-mcp api` serves a JSON REST API for managing skills. It's documented as an OpenAPI 3.2 spec,
with interactive docs at `/docs`.

- Swagger UI: `/docs`
- OpenAPI document: `/api-docs/openapi.json`
- [Web UI](ui.md) at `/`, built on this API

## Paths and encoding

Skill paths and file paths contain slashes, so each one is percent-encoded as a single path segment:

```text
acme/billing/refunds            ->  acme%2Fbilling%2Frefunds
references/checklist.md         ->  references%2Fchecklist.md
```

## Endpoints

| Method | Path | Purpose |
|--------|------|---------|
| `GET` | `/api/v1/skills?cursor=&limit=` | List skills with metadata and file manifests. `limit` is 1–100, default 50. |
| `POST` | `/api/v1/skills` | Create a skill from files. `SKILL.md` is required. |
| `GET` | `/api/v1/skills/{path}` | Read one skill. |
| `GET` | `/api/v1/skills/{path}/archive` | Download the skill and its own files as a zip. The files sit at the zip's root. Nested skills are not included. |
| `DELETE` | `/api/v1/skills/{path}` | Delete a skill, all its files, and every skill nested below it. |
| `GET` | `/api/v1/skills/{path}/files/{file}` | Read one file, with its content. |
| `PUT` | `/api/v1/skills/{path}/files/{file}` | Create or replace a file from a raw request body. Replacing needs `If-Match`. |
| `DELETE` | `/api/v1/skills/{path}/files/{file}` | Delete a supporting file. Send its current digest in `If-Match`, which is required. |
| `GET` | `/api/v1/sources?prefix=` | List declarative source IDs under a prefix. Needs `admin`. |
| `PUT` | `/api/v1/sources/{source_id}` | Reconcile a complete source snapshot. Needs `admin`. |
| `DELETE` | `/api/v1/sources/{source_id}` | Remove a source. Skills marked `editable` are retained. Needs `admin`. |
| `GET` | `/api/v1/keys` | List API keys with their scopes and creator. Needs `admin`. Key values are never listed. |
| `POST` | `/api/v1/keys` | Create a key from `{name, scopes}` and return it once. Needs `admin`. You can grant only scopes you hold. |
| `DELETE` | `/api/v1/keys/{name}` | Revoke a key. Its sessions end with it. Needs `admin`. |

## Examples

The examples use an API key with the `write` scope, kept in `$SKILLS_KEY`. Create one with
[`skills-mcp keys create`](../deployment/auth.md#api-keys).

Create a skill:

```sh
curl -X POST http://127.0.0.1:8080/api/v1/skills \
  -H "Authorization: Bearer $SKILLS_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "path": "api-demo/tips",
    "files": [
      {"path": "SKILL.md", "content": "---\nname: tips\ndescription: Demo skill.\n---\nBody\n"}
    ]
  }'
```

Write a file by sending its raw content as the request body. The content is streamed to storage as it
arrives, so the server does not hold it in memory. Binary files work the same way. To replace a file,
send its current digest from a previous read in `If-Match`:

```sh
curl -X PUT 'http://127.0.0.1:8080/api/v1/skills/api-demo%2Ftips/files/notes.md' \
  -H "Authorization: Bearer $SKILLS_KEY" \
  -H 'If-Match: sha256:...' \
  --data-binary @notes.md
```

Omit `If-Match` only when creating the file. `SKILL.md` is the exception to streaming: the server reads
it whole, since its frontmatter defines the skill.

Read a file back with `GET`, which returns its content in JSON as text, or as base64 for binary files.

## Authentication

Every request needs an API key sent as `Authorization: Bearer <key>`. A key holds the `read` scope, the
`write` scope, the `admin` scope, or a mix: `GET` needs `read`, skill writes need `write`, and key and
declarative source routes need `admin`. A missing or unknown key
returns `401` with a `WWW-Authenticate: Bearer` challenge. A key without the needed scope returns `403`.

Declarative source snapshots are a privileged integration interface for filesystem and Kubernetes
adapters. Each snapshot contains `skills`, with `path`, `files`, and optional `editable` (default
`false`). `editable: true` allows ordinary API writes when no other source locks the skill; those edits persist while
the corresponding file declarations stay unchanged. If that source is removed, its skill and current files remain in
the store and become unmanaged. A contribution without `SKILL.md` can update an existing skill; removing it deletes
only its unshared files. See
[Kubernetes](../deployment/kubernetes.md#skills-from-agentskill-resources).

Skill responses include `managed`. When true, normal API edits and deletes return `409 conflict`; submit
an updated source snapshot to change the skill. MCP exposes only read operations regardless of this flag.

For example, a source can submit a complete skill snapshot with:

```json
{
  "skills": [{
    "path": "acme/refunds",
    "editable": true,
    "files": [{
      "path": "SKILL.md",
      "content": "---\nname: refunds\ndescription: Process refunds.\n---\n",
      "encoding": "utf8"
    }]
  }]
}
```

Send this to `PUT /api/v1/sources/{source_id}`. The source ID must be stable across updates; sending an empty
`skills` array to `PUT`, or deleting the source, releases its ownership. A skill whose `editable` value was true is
retained with its current content.

A token can be an API key (`sk_…`) or, when an identity provider is configured, a JWT access token from it.
See [Configuration](../reference/configuration.md#authentication) for the `AUTH_OIDC_*` settings.

The web UI uses a session cookie rather than a header. `GET /api/v1/auth/config` reports whether browser sign-in
is set up, and needs no key. `POST /api/v1/auth/key-session` exchanges an API key for a session, `GET /api/v1/auth/login`
starts a sign-in with the provider, `GET /api/v1/auth/me` returns the signed-in caller, and `POST /api/v1/auth/logout`
ends the session. A request that changes data and carries the
cookie must send an `Origin` header matching `AUTH_PUBLIC_URL`, so another site cannot make the browser write
on the user's behalf.

Create a key with `skills-mcp keys create --name <name> --scope read --scope write`. It is printed once.
List keys with `skills-mcp keys list`, and revoke one with `skills-mcp keys revoke <name>`. A service account is
a named key. Its creator is recorded, and a caller with `admin` can also create keys over the API, as long as it
holds each scope it grants. The health probes
(`/livez`, `/readyz`), the docs at `/docs` and the web UI shell need no key.

## Errors

Errors return a JSON body with a machine-readable code and a message:

```json
{"error": {"code": "conflict", "message": "conflict: expected digest sha256:..., but the file is now sha256:..."}}
```

| Status | Code | Meaning |
|--------|------|---------|
| 400 | `bad_request` | Malformed path, query or body, a file upload the client ended before it finished, or a delete without `If-Match`. |
| 404 | `not_found` | Unknown skill or file. |
| 409 | `conflict` | The skill already exists, the file changed or is declared with different content by another source, or the skill is source-managed. Writing or deleting an existing file sends its current digest in `If-Match`. |
| 422 | `invalid` | The write would make the skill invalid, for example a `name` that doesn't match the path, a `SKILL.md` delete, or a file over 16 MiB. |
| 500 | `internal` | Unexpected server error. The details are logged, not returned. |
| 500 | `content_missing` | The metadata lists a file whose content is not in storage. The message names the file and digest. Retrying won't help; delete and rewrite the file. |
| 503 | `storage_unavailable` | Object storage is unreachable or failing. Retry later. |

JSON request bodies, such as `POST /api/v1/skills`, can be up to 32 MiB. A file written with `PUT` is
streamed, so it is not limited by that. The content limits in [Skill format](skill-format.md#limits)
still apply.
