# Security Policy

## Supported versions

Only the latest release and the `main` branch receive security fixes.

## Reporting a vulnerability

Report vulnerabilities privately through GitHub's *Report a vulnerability* button on the repository's
Security tab. Please don't open a public issue or pull request for a vulnerability.

Include the affected version or commit, steps to reproduce, and the impact you expect. We aim to
acknowledge reports within a few business days.

## Deployment notes

- The MCP server (`serve`) and the management API require an API key with the scope each request needs.
  Keys are created and revoked with `skills-mcp keys`. Still bind them to a trusted interface or put them
  behind a TLS-terminating proxy, since keys are sent as bearer tokens.
- Skill content is treated as trusted by agents so make sure to control who can create/edit skills.
