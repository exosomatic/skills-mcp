---
icon: lucide/book-open
---

# Glossary

**Skill**
: A directory holding a `SKILL.md` file and any supporting files. Created and deleted as a whole through the [management API](../skills/api.md).

**Skill path**
: The directory path that identifies a skill, such as `acme/billing/refunds`. Its last segment must match the `name` in `SKILL.md`.

**File path**
: A file's path inside its skill, such as `references/policy.md`. `SKILL.md` is the file at the skill's root.

**`SKILL.md`**
: The required file in every skill. It starts with YAML frontmatter that must include `name` and `description`. See [Skill format](../skills/skill-format.md).

**Skill URI**
: How a file is addressed over MCP: `skill://<skill-path>/<file-path>`.

**Nested skill**
: A skill whose path sits below another skill's path, such as `acme/billing/refunds` inside `acme/billing`. It is a skill in its own right, with its own `SKILL.md`, and the parent's resources include its files. See [Skill format](../skills/skill-format.md#nested-skills).

**Supporting file**
: Any file in a skill other than `SKILL.md`, such as a reference document or a script.

**Digest**
: A `sha256:` hash of a file's content. Each read returns one.

**Expected digest**
: The digest a client read before changing or deleting a file, sent in `If-Match`. Required for an existing file. If the stored file has changed since, the write fails with a conflict instead of overwriting it. See [Paths and writes](../architecture/writes.md).

**Conflict**
: A write rejected because the skill already exists, or because the digest in `If-Match` doesn't match the stored file. Returned as HTTP `409`.

**Frontmatter**
: The YAML block between the two `---` lines at the top of `SKILL.md`.

**MCP**
: The [Model Context Protocol](https://modelcontextprotocol.io), a JSON-RPC protocol agents use to call tools and read resources.

**Skills extension**
: The MCP extension (`io.modelcontextprotocol/skills`, [SEP-2640](https://modelcontextprotocol.io/seps/2640-skills-extension)) that lists and reads skills. See [MCP server](../skills/mcp.md).

**Migration**
: A schema change applied by `skills-mcp migrate`. Migrations only move forward. See [Operations](../deployment/operations.md#upgrades).
