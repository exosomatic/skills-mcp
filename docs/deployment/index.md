---
icon: lucide/ship
---

# Deployment

skills-mcp is one container image plus a Postgres database and a volume for file content (or an S3 bucket). The image holds no state:
skill metadata is in the database and file content is in the bucket. Back up both. The server
instances are stateless, so you can run several.

This page covers the image and its configuration. For the other topics, see:

- [Docker](docker.md): running the image with Docker or Compose.
- [Kubernetes](kubernetes.md): the Helm chart and health probes.
- [Operations](operations.md): TLS, upgrades and backups.
- [Observability](observability.md): traces, metrics and logs.

## Image

Published by `.github/workflows/publish.yml` to GitHub Container Registry:

```
ghcr.io/<owner>/<repo>
```

Tags:

| Tag | Published when |
|-----|----------------|
| `main` (branch name) | every push to `main` |
| `1.2.3`, `1.2` (semver) | a `v1.2.3` tag is pushed |
| `sha-<short commit>` (7 characters) | every publish |

There is no `latest` tag. Pin a version tag or a `sha-` tag in deployments.

The image is published for `linux/amd64` and `linux/arm64`. It is built on distroless
(`gcr.io/distroless/cc-debian13:nonroot`), runs as a non-root user, and has no shell.

## Configuration

The container needs `DATABASE_URL`. See [Configuration](../reference/configuration.md) for every variable.

The image's entrypoint is the `skills-mcp` binary, so pass a subcommand as the container command. The
default is `api --bind 0.0.0.0:8080`. See the [CLI reference](../reference/cli.md) for all subcommands.
