---
icon: lucide/rocket
---

# Getting started

This runs skills-mcp on your machine: start the stack, check it is up, create a skill, then connect an
MCP client to it. It takes about five minutes.

You need Docker with Compose to run the published image. To build from source instead, see the end of this
page.

## 1. Start the stack

Download the compose file and start the stack with one command. It starts Postgres and Garage (S3-compatible
storage for skill files), runs the migrations, creates an API key, and starts the API. The key is printed
once at the end, so keep it:

```sh
curl -LO https://raw.githubusercontent.com/exosomatic/skills-mcp/main/compose.yaml && test -f .env || printf "POSTGRES_PASSWORD=%s\nS3_ACCESS_KEY_ID=GK%s\nS3_SECRET_ACCESS_KEY=%s\n" "$(openssl rand -hex 16)" "$(openssl rand -hex 12)" "$(openssl rand -hex 32)" > .env && docker compose run --rm migrate && KEY=$(docker compose run --rm --no-deps -T api keys create --name me --scope read --scope write) && docker compose up -d --wait && echo "API key: $KEY"
```

Run the command once, on the first install. To start the stack again later, run `docker compose up -d`. It keeps the same volumes and `.env`.

The stack has five services: `db` (Postgres on `localhost:5432`), `garage` (S3 on `localhost:3900`),
`migrate` (runs once and exits), and `api` (on `localhost:8080`). The `garage-init` service creates the bucket and imports the S3 key from `.env`, which the first run writes.
Both steps repeat safely. See [Docker](deployment/docker.md#deploying-with-compose).

The one command above creates the key before it starts the API, since the API refuses requests without one.
Save the printed key and export it for the steps below:

```sh
export SKILLS_KEY='sk_…'   # the key that was printed
```

## 2. Check it is running

```sh
curl http://localhost:8080/readyz
```

`/readyz` returns `200` once the API can reach the database. File reads and writes fail with
`storage_unavailable` until the bucket is set up in step 1. If `/readyz` returns `503`, or the command fails,
see [Troubleshooting](troubleshooting.md#deployment). Swagger UI is at <http://localhost:8080/docs>.

## 3. Create a skill

Skills are created through the management API. This creates `git-workflow`, a skill with one supporting file:

```sh
curl -X POST http://localhost:8080/api/v1/skills \
  -H "Authorization: Bearer $SKILLS_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "path": "git-workflow",
    "files": [
      {"path": "SKILL.md", "content": "---\nname: git-workflow\ndescription: Team git branching and commit conventions.\n---\n\n# Git workflow\n\nBranch from main, use short-lived feature branches, and rebase before merging.\n"},
      {"path": "references/checklist.md", "content": "# Checklist\n\n- Rebase before merging.\n"}
    ]
  }'
```

List the skills to confirm:

```sh
curl -H "Authorization: Bearer $SKILLS_KEY" http://localhost:8080/api/v1/skills
```

The rules for `SKILL.md`, paths and limits are in [Skill format](skills/skill-format.md).

## 4. Connect an MCP client

The MCP endpoint is `http://localhost:8080/mcp` (Streamable HTTP). Pick your client below. Each one needs the
URL and your key, and the commands add the server for the current user, so it is available in every project.

=== "Claude Code"

    ```sh
    claude mcp add --transport http --scope user skills http://localhost:8080/mcp \
      --header "Authorization: Bearer $SKILLS_KEY"
    ```

    Check it connected with `claude mcp list`, or run `/mcp` inside Claude Code. To share the server with
    a project instead, use `--scope project`, which writes a `.mcp.json` file in the project.

=== "Codex"

    ```sh
    codex mcp add skills --url http://localhost:8080/mcp
    ```

    This writes an entry to `~/.codex/config.toml`. Set the key in that entry, reading it from an environment
    variable, as your Codex version documents:

    ```toml
    [mcp_servers.skills]
    url = "http://localhost:8080/mcp"
    bearer_token_env_var = "SKILLS_KEY"
    ```

=== "Other clients"

    Any client that reads an `mcpServers` map, such as a project's `.mcp.json`, takes this entry. Where the
    file lives depends on the client, so check its documentation for how it takes headers:

    ```json
    {
      "mcpServers": {
        "skills": {
          "type": "http",
          "url": "http://localhost:8080/mcp",
          "headers": { "Authorization": "Bearer sk_…" }
        }
      }
    }
    ```

Once connected, agents can list skills with `list_skills` and read them with `read_skill_file`. Before
starting repository work, ask the agent to check for relevant workflow skills and read their `SKILL.md`
instructions. For example, ask it to list available skills and confirm `git-workflow` appears. See
[MCP server](skills/mcp.md) for every tool.

## Next steps

- [Authentication](deployment/auth.md) covers keys, identity providers and sign-in.
- [CLI](reference/cli.md) lists every command and flag.
- [Configuration](reference/configuration.md) lists every environment variable.
- [Deployment](deployment/index.md) covers running the container image beyond your machine.
- [Troubleshooting](troubleshooting.md) covers common errors.

To build from source, start only the database and storage, and run the binary with `cargo run` (setup
details are in [CONTRIBUTING](https://github.com/exosomatic/skills-mcp/blob/main/CONTRIBUTING.md)):

```sh
docker compose up -d db garage               # Postgres on 5432, Garage on 3900
just s3-setup                                # create the bucket and dev key (once)
export DATABASE_URL=postgres://skills:$POSTGRES_PASSWORD@localhost:5432/skills  # from .env
export S3_BUCKET=skills S3_ENDPOINT=http://127.0.0.1:3900 S3_REGION=garage
export AWS_ACCESS_KEY_ID=GK0123456789abcdef01234567
export AWS_SECRET_ACCESS_KEY=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
cargo run -p skills-mcp -- migrate        # apply schema migrations
cargo run -p skills-mcp -- keys create --name me --scope read --scope write   # prints the key once
cargo run -p skills-mcp -- api            # management API and MCP at /mcp on 127.0.0.1:8080
```

Use `serve` in place of `api` to run MCP alone. See [CLI](reference/cli.md).
