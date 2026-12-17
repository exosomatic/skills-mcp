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

## Skills from ConfigMaps

Skills can live in ConfigMaps, so a GitOps tool applies them with the rest of the release. Set
`skills.sync.enabled`, and the chart runs [`sync`](../reference/cli.md#sync) in a Job after install and upgrade.
The ConfigMaps are the source of truth. Imported skills are marked managed, so API writes and deletes are
refused; the next sync applies changes from the ConfigMaps. With `skills.sync.prune`, skills under
`skills.sync.prefix` that they no longer hold are deleted too.

Each ConfigMap key becomes a file. Keys can't contain `/`, so each item names the path of its file, relative to
the prefix:

```yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: acme-skills
data:
  SKILL.md: |
    ---
    name: acme
    description: Acme billing skills.
    ---
  refunds-SKILL.md: |
    ---
    name: refunds
    description: Process billing refunds within policy.
    ---
  refunds-policy.md: |
    Refunds are allowed within 30 days of purchase.
```

```yaml
skills:
  sync:
    enabled: true
    prefix: acme
    prune: true
    sources:
      - configMap: acme-skills
        items:
          - key: SKILL.md
            path: SKILL.md
          - key: refunds-SKILL.md
            path: refunds/SKILL.md
          - key: refunds-policy.md
            path: refunds/references/policy.md
```

This creates `acme` and the nested `acme/refunds`. The whole ConfigMap is limited to 1 MiB, so large skill files
don't fit. Store those in the API instead.

- A failed sync fails the release. Running it again with the same ConfigMaps changes nothing.
- Helm runs the Job on install and upgrade. When only a ConfigMap changes, the chart may not upgrade, so change
  `skills.sync.revision` in the same commit.
- With `content.backend=filesystem`, the Job mounts the content volume too. A `ReadWriteOnce` volume attaches to one
  node only. The Job prefers the node of an API pod, but it can't force it. If the Job waits in `ContainerCreating`,
  use S3 or a `ReadWriteMany` claim.

## Skills from AgentSkill resources

The chart installs the namespaced `AgentSkill` CRD (`agentskills.skills-mcp.io`). Each resource declares one skill
and its files. Include `SKILL.md` to own the skill itself; a resource without it can contribute supporting files to
an existing skill. Enable `skills.controller.enabled` to run the controller, which polls resources across namespaces
and reconciles them into the shared store. The controller needs list permission for `agentskills` and access to the
same database and content storage as the API.

```yaml
apiVersion: skills-mcp.io/v1alpha1
kind: AgentSkill
metadata:
  name: billing-refunds
  namespace: agents
spec:
  path: acme/billing/refunds
  editable: false
  files:
    - path: SKILL.md
      content: |
        ---
        name: refunds
        description: Process billing refunds.
        ---
        Check the refund policy before approving.
```

Set `spec.editable: true` to allow edits through the management API when no other source marks the same skill
non-editable. Those edits persist across controller polls while the corresponding file declarations in the CRD stay
unchanged. If an editable resource is later deleted, its ownership is detached and the skill and its current files
remain. With the default `false`, deleting a resource that owns `SKILL.md` deletes the whole skill; deleting a
supporting-file contribution removes only its files. A source update is validated before reconciliation; two
resources cannot declare different content for the same file. The controller polls every 30 seconds by default,
configurable with `skills.controller.intervalSecs`.

The same snapshot contract is available outside Kubernetes through the admin-only
[`/api/v1/sources`](../skills/api.md#endpoints) API. The filesystem `sync` command uses that ownership model too.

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
