---
icon: lucide/library
---

# skills-mcp

skills-mcp stores agent skills in Postgres and serves them to agents over
[MCP](https://modelcontextprotocol.io) and to people and tools over a REST API.

A **skill** is a directory with a `SKILL.md` file that tells an agent how to do something, plus any
supporting files it needs. skills-mcp keeps skills in a database, so agents can read them, and
update them with optimistic concurrency.

## Start here

- **[Getting started](getting-started.md):** run Postgres, load a skill, and start both interfaces.
- **[Glossary](reference/glossary.md):** the terms used across these docs.

## Using skills

- **[Skill format](skills/skill-format.md):** the directory layout, `SKILL.md` frontmatter, and limits.
- **[MCP server](skills/mcp.md):** the MCP Skills Extension ([SEP-2640](https://modelcontextprotocol.io/seps/2640-skills-extension)) and the tools agents use to read skills.
- **[Management API](skills/api.md):** the REST API for creating, reading, updating and deleting skills.

## Running it

- **[Deployment](deployment/index.md):** the container image, configuration, and Kubernetes.
- **[Docker](deployment/docker.md):** running the image with Docker or Compose.
- **[Kubernetes](deployment/kubernetes.md):** the Helm chart and health probes.
- **[Operations](deployment/operations.md):** TLS, upgrades and backups.
- **[Observability](deployment/observability.md):** traces, metrics and logs over OpenTelemetry.
- **[Troubleshooting](troubleshooting.md):** common errors and what to do about them.

## Reference

- **[CLI](reference/cli.md):** every subcommand and flag.
- **[Configuration](reference/configuration.md):** every environment variable.
- **[Architecture](architecture/index.md):** how the crates fit together, with
  [paths and writes](architecture/writes.md) and [build and tests](architecture/testing.md).
