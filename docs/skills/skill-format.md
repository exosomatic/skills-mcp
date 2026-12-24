---
icon: lucide/file-text
---

# Skill format

A skill is a directory containing a `SKILL.md` file and any supporting files. skills-mcp stores the
directory's files as they are, and checks the rules below on every create and write.

## Layout

```text
acme/
└── billing/
    ├── refunds/            # skill: acme/billing/refunds
    │   ├── SKILL.md
    │   └── references/
    │       └── policy.md
    └── invoices/           # skill: acme/billing/invoices
        └── SKILL.md
```

Each skill is created on its own through the [management API](api.md). Its path is its directory
path, so `acme/billing/refunds` is created with the files `SKILL.md` and `references/policy.md`.

## SKILL.md

`SKILL.md` must begin with a YAML frontmatter block, a line containing only `---`, closed by another
`---` line:

```markdown
---
name: refunds
description: Process billing refunds within policy.
license: MIT
---

Instructions for the agent go here.
```

| Field | Rule |
|-------|------|
| `name` | Required, non-empty, at most 64 characters. Must equal the skill's last path segment (`refunds` above). |
| `description` | Required, non-empty, at most 1024 characters. Shown to agents when they list skills. |
| `license` | Optional string. |
| `compatibility` | Optional string, at most 500 characters. |
| `allowed-tools` | Optional space-delimited string of tool names. |
| `metadata` | Optional mapping of string keys to string values. |
| other keys | Kept as written and returned in listings. |

The web editor provides dedicated controls for these optional fields and checks their types before saving.
Custom fields can use any YAML-compatible value.

A leading byte-order mark is allowed. The frontmatter must be a YAML mapping of at most 16 KiB. Duplicate
keys and YAML merge keys (`<<`) are rejected, so each key has exactly one value.

## Paths

Each path segment (in skill paths and file paths) may contain only ASCII letters, digits, `-`, `_`
and `.`. Segments can't be empty or be `.` or `..`.

Supporting files can sit in any subdirectory, such as `references/policy.md`. Their MIME type comes
from the file extension, and each file is stored with a `sha256:` digest that clients use for
optimistic concurrency.

## Nested skills

A subdirectory that has its own `SKILL.md` is a nested skill, at any depth. Its path is the parent's
path plus the directory, and its `name` must match the directory name. In the layout above,
`acme/billing` isn't a skill, but `acme/billing/refunds` is.

- The nested skill is listed and read as its own skill, with its own files.
- The parent's file list includes the nested skill's files, such as `refunds/SKILL.md`, so the
  parent's `resources` is complete. Each file appears under the parent's path, relative to it.
- Writes and deletes under the nested directory go to the nested skill.
- A nested skill can be created with the parent, by including its `SKILL.md` in the request, or
  later, by writing its `SKILL.md` into the parent. Either way the parent can't already hold files in
  that directory.
- Deleting a nested skill removes its files from the parent. Deleting the parent also deletes every
  skill nested below it.
- A nested skill's `SKILL.md` can't be deleted through the parent or the nested skill.
- The 512-file and 16 MiB limits count a nested skill's files toward the parent too.

## Creating and deleting skills

- Creating a skill takes its path and all of its files in one request. `SKILL.md` is required, and
  the request fails with a conflict if a skill already exists at that path.
- Deleting a skill removes all of its files, and every skill nested below it. Other skills are untouched.

## Limits

A skill can have at most **512 files** and **16 MiB** of content in total. The API enforces these limits.
