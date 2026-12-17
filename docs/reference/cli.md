---
icon: lucide/terminal
---

# CLI

The `skills-mcp` binary has these subcommands. Pass the database URL with `--database-url` or the
`DATABASE_URL` environment variable. Commands that touch file content also need the object storage
settings in [Configuration](configuration.md#file-content-storage).

```text
skills-mcp [--database-url URL] <command>
```

| Command | Needs database | Needs content storage | Purpose |
|---------|----------------|-----------------------|---------|
| `migrate` | yes | no | Apply pending schema migrations and print how many ran. |
| `gc-content [--min-age-secs N]` | yes | yes | Delete stored content that no file references. |
| `sync --dir DIR [--prefix PREFIX] [--prune]` | yes | yes | Make the store match a directory of skills, such as ConfigMaps. See [Skills from ConfigMaps](../deployment/kubernetes.md#skills-from-configmaps). |
| `controller [--interval-secs N]` | yes | yes | Poll and reconcile Kubernetes `AgentSkill` resources. |
| `api [--bind ADDR] [--allowed-host HOST] [--no-ui]` | yes | yes | Serve the [management API](../skills/api.md) and Swagger UI at `/docs`, [MCP](../skills/mcp.md) at `/mcp`, and the [web UI](../skills/ui.md) at `/`. |
| `serve [--bind ADDR] [--allowed-host HOST]` | yes | yes | Serve [MCP](../skills/mcp.md) at `/mcp` only. |
| `keys create --name NAME --scope read\|write\|admin ...` | yes | no | Create an API key and print it once. |
| `keys list` | yes | no | List keys with their scopes and status, never the keys. |
| `keys revoke NAME` | yes | no | Revoke a key, and end the browser sessions made from it. |
| `openapi` | no | no | Print the OpenAPI 3.2 document as JSON. |

## `migrate`

Run it before the first start and after each upgrade. It only applies migrations and never reverts them.

## `gc-content`

Deletes stored content that no skill file references. Objects are left alone for `--min-age-secs` (default
`3600`), so an upload whose write is still committing is not removed. Failed writes leave such objects
behind, and this command cleans them up. Run it on a schedule. The Helm chart runs it daily.

## `sync`

Makes the skills in a directory match the store. Each directory with a `SKILL.md` is a skill, at its path under
`--prefix`. A subdirectory with its own `SKILL.md` is a nested skill, as in the [skill format](../skills/skill-format.md).
New skills are created and changed files are written. Files owned by this sync source that are no longer present are
removed. Imported skills are marked managed, so ordinary API edits and deletes are refused. Running sync again with
the same directory changes nothing.

| Option | Default | Environment variable | Purpose |
|--------|---------|----------------------|---------|
| `--dir DIR` | none, required | `SYNC_DIR` | Directory to apply. Symlinks are followed. Entries whose names start with `..` are skipped. |
| `--prefix PREFIX` | empty | `SYNC_PREFIX` | Store path the skills live under, such as `acme`. Empty means the top of the store. |
| `--prune` | off | `SYNC_PRUNE` | Delete skills under the prefix that the directory no longer holds. |

The whole directory is checked before the first write, so one invalid skill changes nothing. `--prune` refuses a
directory with no skills, so an empty mount cannot empty the store. Pruning runs first, because deleting a skill
also deletes the skills nested below it. The source ID is stable for a given prefix and skill path.

## `controller`

Polls the namespaced `AgentSkill` custom resources (`skills-mcp.io/v1alpha1`) across the cluster. It needs the
service account token and CA mounted by Kubernetes, plus the `agentskills` list permission. The Helm chart installs
the CRD and can run the controller with `skills.controller.enabled=true`. See
[Skills from AgentSkill resources](../deployment/kubernetes.md#skills-from-agentskill-resources).

## `api`

| Option | Default | Environment variable | Purpose |
|--------|---------|----------------------|---------|
| `--bind ADDR` | `127.0.0.1:8080` | none | Address to listen on. Use `0.0.0.0:8080` in a container. |
| `--allowed-host HOST` | see below | `MCP_ALLOWED_HOSTS` | Host names MCP accepts in the `Host` header. Repeat, or comma-separate in the variable. |
| `--no-ui` | off | `SKILLS_NO_UI` | Do not serve the [web UI](../skills/ui.md) at `/`. |

Without `--allowed-host`, MCP accepts only loopback hosts when bound to loopback, and any host otherwise.
Set it when clients reach the server through a public name, so that name is accepted and others are refused.

## `serve`

Runs MCP alone, with the same options as `api`. Use it when the management API is not needed.
See [MCP server](../skills/mcp.md).

## `keys`

Manages the API keys that clients send as `Authorization: Bearer <key>`. Keys are random and stored as hashes,
so `create` prints the key once. `--scope` repeats. A key needs at least one of `read`, `write` and `admin`. See
[Authentication](../deployment/auth.md).

```sh
skills-mcp keys create --name ci-deploy --scope write --scope read
skills-mcp keys list
skills-mcp keys revoke ci-deploy
```

## `openapi`

```sh
skills-mcp openapi > openapi.json
```

This needs no database, so it works in build pipelines.
