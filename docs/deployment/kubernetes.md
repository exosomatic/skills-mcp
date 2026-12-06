---
icon: lucide/anchor
---

# Kubernetes

The chart in `charts/skills-mcp` deploys the API. It runs `migrate` as a Helm hook before each upgrade, so
a failed migration stops the upgrade and the old pods keep running. The chart never holds credentials:
create the Secrets first, then reference them. Every value is listed in `charts/skills-mcp/values.yaml`,
and Helm checks it against `values.schema.json`, so an unknown key fails the install.

Migrations run while the previous pods still serve, so every schema change must work with the previous image
as well as the new one. Add columns and tables in one release, and remove old ones in a later release once
nothing reads them.

The publish workflow also pushes the chart to `oci://ghcr.io/exosomatic/charts/skills-mcp`, signed with
Sigstore. To check the signature before you install, run cosign with the same identity as the
[Docker](docker.md#verifying-the-image) page:

```sh
cosign verify \
  --certificate-identity-regexp '^https://github.com/exosomatic/skills-mcp/\.github/workflows/publish\.yml@refs/' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  ghcr.io/exosomatic/charts/skills-mcp:1.2.3
```

With an external database created by the same GitOps sync (for example a CloudNativePG `Cluster`), set
`migrations.afterInstall=true`. The first-install migration then runs after the release is created, not before,
so it can't wait forever for a database the release is about to make. Upgrades still migrate before the new pods start.

## Database

Use an external database, or the bundled one for evaluation.

External: create a Secret holding `DATABASE_URL`, and reference it:

```sh
kubectl create secret generic skills-db --from-literal=DATABASE_URL="$DATABASE_URL"

helm install skills-mcp charts/skills-mcp \
  --set database.existingSecret=skills-db \
  --set image.tag=1.2.3
```

Bundled: set `postgresql.enabled=true` instead. The chart runs one Postgres StatefulSet with a 10Gi volume and
generates its password on first install. It doesn't back itself up, and its volume survives an uninstall. The
migration runs after install in this mode, because the database doesn't exist until the release creates it.
Don't set `database.existingSecret` with it.

## File content

By default content lives on a PersistentVolumeClaim (`content.filesystem.size`, 10Gi), mounted at `/data`. The
chart creates the claim unless you set `content.filesystem.existingClaim`.

- With more than one replica, the claim must be `ReadWriteMany`, because every pod mounts it. Set
  `content.filesystem.accessMode` to match your storage class. The chart refuses more than one replica with a
  chart-created `ReadWriteOnce` claim.
- With `ReadWriteOnce`, run one replica. Upgrades replace the pod before starting the new one, so the volume is
  free in time. The `gc-content` job mounts the same claim, so it must run on the node that holds the volume.

For S3, set `content.backend=s3`, `s3.bucket` and `s3.endpoint` (empty for AWS). Credentials come from
`s3.existingSecret`, which holds `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`. Leave it empty to use the AWS
default credential chain, such as IAM roles for service accounts.

The chart runs `gc-content` as a daily CronJob (`gc.schedule`). It deletes content that no skill references,
and it uses the same volume or bucket as the API.

## Routing and telemetry

The chart can create an HTTPRoute (`httpRoute.enabled`). It expects an existing Gateway in
`httpRoute.parentRefs` and the Gateway API CRDs. It doesn't create the Gateway or TLS certificates, so
terminate TLS at the Gateway. Set `otel.endpoint` to export telemetry, as described in
[Observability](observability.md#kubernetes).

Set `allowedHosts` to the public host names clients use, such as `skills.example.com`. The pods bind to all
interfaces, so an empty list accepts any `Host` header. See [CLI](../reference/cli.md#api).

## Health checks

| Endpoint | Checks | Returns |
|----------|--------|---------|
| `GET /livez` | The process is serving HTTP. Doesn't touch the database. | `200` |
| `GET /readyz` | The database accepts a query, within 2 seconds. Object storage is not checked, so a bucket outage fails only the requests that use content. | `200`, or `503` when the database doesn't answer |

The chart uses `/readyz` for the startup and readiness probes, and `/livez` for liveness. Liveness ignores the
database on purpose, so a database outage stops traffic without restarting the API for something a restart
can't fix.

## Secrets and restarts

Changing a referenced Secret doesn't restart the pods. Run `kubectl rollout restart deployment/skills-mcp`
after you rotate one.

## Authentication

The server needs an API key or an identity provider before it starts. The `auth` values set the identity
provider, the public URL and the encryption key, which come from a Secret. `bootstrapKey.enabled` creates the
first API key on install, and prints it once to the Job's log. See [Authentication](auth.md).
