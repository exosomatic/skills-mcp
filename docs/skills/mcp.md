---
icon: lucide/plug
---

# MCP server

`skills-mcp api` and `skills-mcp serve` expose an [MCP](https://modelcontextprotocol.io) server at
`/mcp` over Streamable HTTP. Clients send JSON-RPC 2.0 messages with POST and receive responses as JSON
or server-sent events. The endpoint needs an API key with the `read` scope, sent as `Authorization: Bearer <key>`. See
[Management API](api.md#authentication). See [CLI](../reference/cli.md) for `--allowed-host`.

There is no stdio transport, so clients must support a remote HTTP server. To add the server to Claude
Code, Codex or another client, see [Getting started](../getting-started.md#4-connect-an-mcp-client).

## Protocol

- Protocol version `2026-07-28`. Clients on that version call `server/discover` and send the protocol
  version and client capabilities in `_meta` on each request. Responses include `resultType`, `ttlMs`
  and `cacheScope`.
- Capabilities: `resources`, `tools`, and the skills extension `io.modelcontextprotocol/skills`
  with `directoryRead: false`.

## Skills extension

Implements the MCP Skills Extension, [SEP-2640](https://modelcontextprotocol.io/seps/2640-skills-extension)
(extension ID `io.modelcontextprotocol/skills`). Its methods are:

| Method | Purpose |
|--------|---------|
| `skills/list` | Paginated list of skills (`cursor` in, `nextCursor` out). Each entry has the frontmatter and a file manifest with `uri`, `digest` and `size`. Pages hold up to 100 skills. |
| `skills/get` | One skill, given its `skill://<path>/SKILL.md` URI. |
| `resources/read` | The content of any `skill://` file, as `text`, or as base64 `blob` for binary files. |

`resources/directory/read` is not implemented.

## Tools

Agents can browse or search the catalog, then read a skill's instructions and supporting files. The server advertises this workflow in its initialization instructions and tool descriptions. Changes go through the [management API](api.md).

| Tool | When to use it | Arguments and result |
|------|---------------|---------------------|
| `list_skills` | Browse the catalog when you do not have a specific topic in mind. | `cursor`, `limit` (1–100, default 50; larger values are clamped to 100). Returns skill paths, descriptions, and file paths. Pass `nextCursor` to continue. |
| `search_skills` | Find skills for a specific task or topic without listing the whole catalog. | `query`, `cursor`, `limit` (1–100, default 50; larger values are clamped to 100). Searches paths, names, and descriptions, ordered by relevance. Pass `nextCursor` to continue. |
| `read_skill_file` | Read a relevant skill's instructions, or a supporting file referenced by them. | `skill` is the path returned by list/search; `file` is a path inside that skill and defaults to `SKILL.md`. Returns file content as text or base64, plus metadata including its digest. |

A useful sequence is: search for a task-relevant skill (or list skills to browse), read its `SKILL.md`, then read any supporting files it references. Follow the instructions when they apply to the task. Tool failures come back as results with `isError: true`; an unknown tool name is a JSON-RPC error.

## Limits

- MCP cannot create, edit or delete skills. Use the [management API](api.md).
