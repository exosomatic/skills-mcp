---
icon: lucide/layers
---

# Paths and writes

This page covers how skill paths resolve to files and how every change is checked before it is stored.

## Paths and URIs

A skill's path is its directory path, such as `acme/billing/refunds`. Files are addressed as `skill://<skill-path>/<file-path>`.

Skills can nest: `acme/billing` may contain `refunds/` as its own skill. A URI is resolved by
trying each split and preferring the longest matching skill path.

Each file is stored once, in the deepest skill whose directory holds it. A skill's resources are its
own files plus those of every skill nested below it, so the manifest is built from the skill's
subtree. Writes and deletes route to the owning skill.

## Writes

Every API change goes through `check_write` in `skills-core` first. It checks path segments and the
`SKILL.md` frontmatter (`name` must equal the directory that holds the file). The Postgres
implementation checks the request against the stored state before it uploads anything: a write to a
missing skill, a stale digest, or a create over the limits is refused with no content sent. It then
uploads each file's content to object storage under a new key, and runs one transaction for the
metadata:

1. Lock the skill row (`SELECT ... FOR UPDATE`) and the nested skill that owns the file, if any.
2. A `SKILL.md` in a directory with no skill yet creates a nested skill there, if the parent holds no
   files in that directory.
3. Compare the expected digest (the one a client sends in `If-Match`) with the stored digest. An existing
   file needs its current digest, and a new file needs none. Any other combination is a conflict.
4. Write the file, and update the owner's metadata if the file is its `SKILL.md`.
5. Enforce the per-skill limits on the owner and every skill above it, counting nested files.

A file written with `PUT` is streamed instead, through `PgSkillStore::write_file_stream`. Its content
is hashed and compressed as it goes to its object, so it is never held whole in memory. The transaction
then runs as above. A file over 16 MiB is refused while it streams, and its object is removed. `SKILL.md`
is always read whole.

Each upload gets its own key, so an object is written once and never overwritten. Identical content
uploaded twice is stored twice. If a transaction fails, its objects are removed on a best-effort basis.
Garbage collection removes whatever that misses, once the objects are older than its minimum age.

Each write records the caller as the actor: the creator on a new skill, and the last writer on the skill and
on the file. The API passes the caller in from its key or token, and logs each change under the `audit`
target. A deleted skill has no row left to record on, so only the log keeps who deleted it.

Declarative sources use `SkillReconciler`, separate from ordinary API writes. Postgres records source
ownership for each skill and file. A skill is managed while any owning source has `editable: false`; API
file writes and deletes and skill deletes then fail with `409 conflict`. MCP remains read-only for all
skills. Sources submit complete snapshots; conflicting content for a file already owned by another
source is rejected. Removing a source deletes its non-editable skills. If its skill has `editable: true`,
the source ownership is removed, the skill is retained, and API editing is enabled.

Because an existing file always needs its digest, a concurrent change is never silently overwritten or
deleted. Top-level skills are created and deleted through the API. Deleting a skill also deletes every
skill nested below it. Digests and sizes are computed from the stored content, not taken from the
caller.

## Limits

512 files and 16 MiB per skill, as in the skills-over-MCP extension. See [Skill format](../skills/skill-format.md#limits)
for the user-facing rules.
