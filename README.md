# skills-mcp

skills-mcp stores [agent skills](docs/skills/skill-format.md) in Postgres and their file content in a directory or S3-compatible object storage, and serves them to agents over
[MCP](https://modelcontextprotocol.io) and to people and tools over a REST API.

It implements the MCP **Skills Extension, [SEP-2640](https://modelcontextprotocol.io/seps/2640-skills-extension)**
(extension ID `io.modelcontextprotocol/skills`): the `skills/list` and `skills/get` methods, with each skill file
readable as a `skill://` resource. See the [extension overview](https://modelcontextprotocol.io/extensions/skills/overview)
for the wider context.

A skill is a directory with a `SKILL.md` that tells an agent how to do something, plus any supporting files.
Skills can be reconciled from filesystem snapshots or Kubernetes `AgentSkill` resources. Source-managed skills
reject API writes by default; set `spec.editable: true` in an `AgentSkill` to allow edits and retain the skill if
its resource is later removed.

## Quick start

Start the stack, create an API key, and start the API with one command. The key is printed once, so keep it:

```sh
curl -LO https://raw.githubusercontent.com/exosomatic/skills-mcp/main/compose.yaml && test -f .env || printf "POSTGRES_PASSWORD=%s\nS3_ACCESS_KEY_ID=GK%s\nS3_SECRET_ACCESS_KEY=%s\n" "$(openssl rand -hex 16)" "$(openssl rand -hex 12)" "$(openssl rand -hex 32)" > .env && docker compose run --rm migrate && KEY=$(docker compose run --rm --no-deps -T api keys create --name me --scope read --scope write) && docker compose up -d --wait && echo "API key: $KEY"
```

Run the command once, on the first install. To start the stack again later, run `docker compose up -d`. It keeps the same volumes and `.env`.

The first run writes the S3 key to `.env`, and `garage-init` creates the Garage bucket from it.

The API is at <http://localhost:8080> and the MCP endpoint at `http://localhost:8080/mcp`. For the
full walkthrough, which creates a skill and connects Claude Code, Codex or another MCP client, see
[Getting started](docs/getting-started.md).

The compose file listens on `127.0.0.1` only. The API and `/mcp` require an API key (`Authorization: Bearer`),
created with `skills-mcp keys create`. Put the server behind a proxy before exposing it; see
[Docker](docs/deployment/docker.md).

## Documentation

Start with [Getting started](docs/getting-started.md). The full index is in [docs/](docs/index.md).

## Development

```sh
just check    # fmt, clippy and unit tests; no database needed
```

[CONTRIBUTING.md](CONTRIBUTING.md) covers setup, the integration tests and the workflow. To report a
vulnerability, see [SECURITY.md](SECURITY.md).
