---
icon: lucide/wrench
---

# Operations

Running skills-mcp in production means handling TLS, upgrades and backups. The database and the bucket
hold all state, so most of the operational work is around Postgres and object storage.

## Network and TLS

The API speaks plain HTTP. Terminate TLS in front of it (a reverse proxy or load balancer) and
don't expose port 8080 directly. The API and MCP require API keys, but they are not a substitute for access control at the
edge. Let the proxy restrict who can reach them, and keep the MCP server (`serve`) off the network
unless its callers are trusted.

## Upgrades

1. Back up the database and the bucket.
2. Run `migrate` with the new image tag.
3. Replace the API containers with the new tag.

The binary only applies migrations; it never reverts them. Rolling back the image doesn't roll back the
schema, so restore from a backup if an upgrade needs undoing.

On Kubernetes the chart runs `migrate` as a hook, so steps 2 and 3 happen together. See
[Kubernetes](kubernetes.md).

## Backups

Back up both halves of the state:

- **Postgres** holds the skill metadata, file digests and manifests. Back it up with `pg_dump` or your
  provider's snapshots.
- **File content** is in the S3 bucket, or in the `CONTENT_DIR` volume with the filesystem backend. Back it
  up with your bucket's versioning or replication, or a copy of the volume.

Restore both to the same point in time, then start the API. A committed row always points at content that
was uploaded first, so a database backup taken with a content backup from the same time is consistent.
A content backup older than the database backup can leave rows with missing content, which the API reports
as `content_missing`.

## Telemetry

Set `OTEL_EXPORTER_OTLP_ENDPOINT` and `OTEL_SERVICE_NAME` on the container to export traces, metrics and
logs. See [Observability](observability.md) for the signals and metric names.
