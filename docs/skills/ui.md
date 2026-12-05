---
icon: lucide/layout-dashboard
---

# Web UI

`skills-mcp api` serves a small web UI at `/`, on the same address as the [management API](api.md). It can
list skills, show their metadata and files, create and delete skills, and edit, add and delete files. Its header links to the [management API](api.md)'s Swagger UI at `/docs`.

## Signing in

The UI asks you to sign in before it shows any skills. With `AUTH_OIDC_CLIENT_ID` set, it offers
"Sign in with" your identity provider, and the server runs the sign-in. You can also paste an API key,
which the server checks and then exchanges for a session. The browser never holds a token or a key: the
server sets an `HttpOnly` session cookie that page scripts cannot read. The UI ships a Content-Security-Policy
that allows scripts only from its own build (inline scripts by hash). The server adds `frame-ancestors 'self'`, so
only the UI's own site can frame it, and `X-Content-Type-Options: nosniff`, so browsers honour the declared content
types. See
[Configuration](../reference/configuration.md#authentication) for the setup.

## Edits and conflicts

Saving a file sends the digest the page loaded, so an edit cannot silently overwrite someone else's change.
If the file changed in the meantime, the UI shows a conflict. Reloading then loads the current version and
discards your unsaved text.

## Turning it off

Pass `--no-ui` to `skills-mcp api`, or set `SKILLS_NO_UI=true`. `/` then returns 404. The API, `/docs` and
`/mcp` are unaffected.

## Building

The UI is built from `ui/` and compiled into the binary. The container image builds it. To build it locally,
run `just ui-build` and then rebuild the binary. Until the UI is built, `/` returns a message saying so.

For development, `just ui-dev` starts a Vite dev server on port 5173. It forwards `/api` to
`127.0.0.1:8080`, so run `skills-mcp api` there first.
