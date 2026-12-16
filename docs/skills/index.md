---
icon: lucide/library
---

# Using skills

A skill is a directory with a `SKILL.md` file and any supporting files. You manage skills through the
management API, and agents read them through MCP.

- **[Skill format](skill-format.md):** the directory layout, `SKILL.md` frontmatter, paths and limits.
- **[Management API](api.md):** create, read, update and delete skills over REST.
- **[MCP server](mcp.md):** let agents list and read skill files.
- **[Skills from ConfigMaps](../deployment/kubernetes.md#skills-from-configmaps):** declare skills in Kubernetes
  ConfigMaps and apply them with the chart.
