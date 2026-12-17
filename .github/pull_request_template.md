## What and why

<!-- Describe the change and why it is needed. Note user-facing or operational behaviour changes. -->

## Related issue

<!-- Link the issue this PR addresses, for example: Closes #123. -->

## Verification

<!-- List the relevant checks run, or explain why they were not needed. -->

## Checklist

- [ ] `just check` passes (and `just ui-check` if `ui/` changed)
- [ ] Tests added or updated for new behaviour
- [ ] Docs updated in the same PR, if behaviour, config, routes or error codes changed (`docs/`, and `README.md` or `docs/architecture/index.md` if the design changed)
- [ ] `just ui-types` run and `ui/src/lib/api/schema.d.ts` committed, if the API changed
- [ ] `helm lint` run, if `charts/skills-mcp` changed
- [ ] The PR title is a conventional commit
