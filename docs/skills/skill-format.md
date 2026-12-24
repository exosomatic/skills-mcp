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
| `name` | Required, 1–64 characters. Lowercase ASCII letters, digits and single hyphens only; no leading/trailing or consecutive hyphens. Must equal the skill's last path segment. |
| `description` | Required, 1–1024 characters. Should say what the skill does and when to use it; shown to agents in listings. |
| `license` | Optional string: a license name or reference to a bundled license file. |
| `compatibility` | Optional, 1–500 character string describing environment requirements. |
| `metadata` | Optional mapping of non-empty string keys to string values. |
| `allowed-tools` | Optional space-separated string of pre-approved tools (experimental; consumers may ignore it). |
| other keys | Preserved and returned in listings; no validation beyond YAML/JSON representability. |

The web editor provides dedicated controls for the optional fields above and checks their types before saving. Custom fields can use any YAML-compatible value.

A leading byte-order mark is allowed. Frontmatter must be a YAML mapping of at most 16 KiB. Duplicate
keys and YAML merge keys (`<<`) are rejected. The closing delimiter must be a line containing `---`.
The body is stored as Markdown without further validation.

## Agent Skills specification coverage

The parser enforces the required frontmatter fields and the optional field types/limits above. The
following parts of the upstream specification are guidance or client behavior, not server-enforced
format rules: descriptions should include task-trigger keywords; `allowed-tools` is experimental;
body content has no prescribed structure; and the suggested `scripts/`, `references/`, and `assets/`
layouts, progressive-disclosure/token recommendations, and one-level-deep relative references are not
validated. skills-mcp stores and serves these files but does not interpret Markdown links or execute
scripts. The upstream recommendation to validate with `skills-ref` is not currently part of this
project's write path.

There is also a deliberate path-policy mismatch: skills-mcp currently permits `_` and `.` in path
segments, whereas the spec's skill `name` permits only lowercase letters, digits, and hyphens. Since
`name` must match the final path segment, names using those extra characters cannot pass frontmatter
validation. Tightening path validation (or changing existing path conventions) is a compatibility
change and should be handled separately; this is a known item to resolve for full spec compatibility.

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
