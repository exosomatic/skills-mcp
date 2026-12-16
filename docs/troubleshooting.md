---
icon: lucide/life-buoy
---

# Troubleshooting

Find the symptom below. Every HTTP error body has a `code`. The codes are listed in
[Management API: Errors](skills/api.md#errors).

## Startup

**`error: DATABASE_URL is not set`**
: Set `DATABASE_URL` in the environment, or pass `--database-url`. Every command except `openapi` needs it.

**Skill calls fail because tables are missing**
: Migrations haven't run. Run `skills-mcp migrate` against the same database, before the first start and
after each upgrade.

## HTTP API

**`404 not_found` for a skill that exists**
: The skill path must be percent-encoded as one segment, so `acme/billing/refunds` becomes
`acme%2Fbilling%2Frefunds`. Without that, the path reads as a different route.

**`409 conflict` on a write or delete**
: The file changed after you read it. Read the file again for its current digest, merge your change, and
send the request again with that digest in `If-Match`.

**`503 storage_unavailable`**
: The bucket is unreachable or failing, and the server retried first. Check the S3 settings and the bucket,
then retry. `/readyz` still returns `200`. See [Configuration](reference/configuration.md#file-content-storage).

**`500 content_missing`**
: The database lists a file whose content isn't in storage. Retrying won't help. Check that the server uses
the same bucket or `CONTENT_DIR` the content was written to. To recover, delete the file and write it
again. For `SKILL.md`, delete the skill and create it again.

## MCP

**The client can't connect to `http://localhost:8080/mcp`**
: Check that the API is up with `curl http://localhost:8080/readyz`. Then check the URL, which must end in
`/mcp` and use the published port. The server speaks Streamable HTTP only, so a `command` (stdio) entry
won't work.

**The client is refused because of its `Host` header**
: When bound to a loopback address, the server accepts only loopback host names. If you reach it through a
public name and have set `--allowed-host` or `MCP_ALLOWED_HOSTS`, that name must be in the list. See the
[CLI reference](reference/cli.md#api).

**The client is refused with `401 unauthorized` or `403 forbidden`**
: Send the API key as `Authorization: Bearer <key>`. A `401` means no credential was sent or the supplied key
or OIDC token was rejected. A `403` means the credential is valid but lacks the scope the request needs:
`read` for `GET` and `/mcp`, and `write` for other changes. Check keys with `skills-mcp keys list`. For rejected
OIDC tokens, look for `OIDC access token rejected` in the server logs; its `reason` identifies the validation
failure without logging token contents. See [Authentication](deployment/auth.md).

**The skill I created doesn't show up for the agent**
: Confirm it exists with `curl http://localhost:8080/api/v1/skills`. Then start a new agent session, since
clients may cache the skill list for up to 30 seconds.

**A tool returns an error message**
: Failures such as an unknown skill come back as results with `isError: true`. An unknown tool name is a
JSON-RPC error instead.

## Deployment

**`/readyz` returns `503`**
: The database didn't answer within 2 seconds. Check that `DATABASE_URL` points at a reachable server, and
that the database accepts the TLS mode the URL asks for. `/livez` returns `200` in this case. `/readyz`
doesn't check object storage, so a bucket problem shows up as `503 storage_unavailable` on the requests
that use content.

**Pods never become ready after a Helm install**
: Check the migration job's logs. With the bundled database, the migration runs after install, so the first
start may need a moment. See [Kubernetes](deployment/kubernetes.md).

**Changed a Secret, but the pods still use the old value**
: Changing a referenced Secret doesn't restart the pods. Run `kubectl rollout restart deployment/skills-mcp`.

**Telemetry isn't exported**
: Nothing is exported unless `OTEL_EXPORTER_OTLP_ENDPOINT` is set. See [Observability](deployment/observability.md).
