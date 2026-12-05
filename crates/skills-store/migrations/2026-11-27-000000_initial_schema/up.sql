CREATE TABLE skills (
    id          BIGSERIAL PRIMARY KEY,
    -- Slash-separated skill path, e.g. 'acme/billing/refunds'. Last segment is the name.
    path        TEXT NOT NULL UNIQUE,
    name        TEXT NOT NULL,
    description TEXT NOT NULL,
    -- Full SKILL.md frontmatter mapping, passed through verbatim.
    frontmatter JSONB NOT NULL,
    -- Who made each change, as the API key name or `oidc:<subject>` of the caller.
    created_by  TEXT,
    updated_by  TEXT
);

-- Prefix queries on skill paths (manifests, usage, delete) can use an index in any collation.
CREATE INDEX skills_path_pattern_idx ON skills (path text_pattern_ops);

CREATE TABLE skill_files (
    id         BIGSERIAL PRIMARY KEY,
    skill_id   BIGINT NOT NULL REFERENCES skills (id) ON DELETE CASCADE,
    -- Path relative to the skill root, e.g. 'references/checklist.md'.
    file_path  TEXT NOT NULL,
    mime_type  TEXT NOT NULL,
    digest     TEXT NOT NULL,
    size       BIGINT NOT NULL,
    -- Names the object that holds the file's content.
    object_key TEXT NOT NULL,
    updated_by TEXT,
    UNIQUE (skill_id, file_path)
);

-- Garbage collection looks up the rows that name each object.
CREATE INDEX skill_files_object_key_idx ON skill_files (object_key);

-- Clients authenticate with a bearer key. Only a SHA-256 hash of each key is stored, so a database
-- read does not reveal a usable key. Revoking sets `revoked_at`; the row stays for audit.
CREATE TABLE api_keys (
    id         BIGSERIAL PRIMARY KEY,
    -- Operator-chosen name for the client, unique so revoke can name it.
    name       TEXT NOT NULL UNIQUE,
    -- Hex SHA-256 of the full key. Keys are random and long, so a fast hash is sufficient.
    key_hash   TEXT NOT NULL UNIQUE,
    -- Any of 'read', 'write' and 'admin'.
    scopes     TEXT[] NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_at TIMESTAMPTZ,
    -- Who made the key.
    created_by TEXT
);

-- A sign-in in progress, from when the user is sent to the provider until the callback. Single use.
-- Times are Unix seconds.
CREATE TABLE login_requests (
    -- Hex SHA-256 of the `state` sent to the provider. The state itself is never stored.
    state_hash TEXT PRIMARY KEY,
    -- PKCE verifier kept by the server, which exchanges the code for tokens.
    verifier   TEXT NOT NULL,
    -- Path to return to after signing in.
    next       TEXT NOT NULL,
    expires_at BIGINT NOT NULL
);
CREATE INDEX login_requests_expires_at_idx ON login_requests (expires_at);

-- A signed-in browser session. The cookie holds a random id, and only its hash is stored, so a
-- database read does not yield a usable cookie. Tokens stay on the server; the browser never has them.
CREATE TABLE sessions (
    id_hash           TEXT PRIMARY KEY,
    principal_name    TEXT NOT NULL,
    scopes            TEXT[] NOT NULL,
    -- Set for sessions made from an API key, so revoking the key ends them.
    api_key_name      TEXT,
    -- Provider tokens, for sessions that signed in with OIDC.
    access_token      TEXT,
    refresh_token     TEXT,
    access_expires_at BIGINT,
    expires_at        BIGINT NOT NULL
);
CREATE INDEX sessions_api_key_name_idx ON sessions (api_key_name);
CREATE INDEX sessions_expires_at_idx ON sessions (expires_at);
