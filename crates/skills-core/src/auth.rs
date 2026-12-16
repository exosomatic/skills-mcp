//! Who is calling, and what they may do. Pure types: verifying a credential needs storage or a
//! key set, so that lives in the backends behind [`Authenticator`].

use std::sync::Arc;

use async_trait::async_trait;

use crate::BoxError;

/// A permission a caller may hold. The two are independent: a write-only key cannot read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    Read,
    Write,
    /// Manage API keys. Never implied by `read` or `write`.
    Admin,
}

impl Scope {
    /// The scope's name as stored and shown to operators.
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Read => "read",
            Scope::Write => "write",
            Scope::Admin => "admin",
        }
    }

    /// Parses `read` or `write`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "read" => Some(Scope::Read),
            "write" => Some(Scope::Write),
            "admin" => Some(Scope::Admin),
            _ => None,
        }
    }
}

/// An authenticated caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    /// Operator-chosen name for the client, such as `ci-deploy`. Recorded on writes.
    pub name: String,
    pub scopes: Vec<Scope>,
}

impl Principal {
    pub fn has(&self, scope: Scope) -> bool {
        self.scopes.contains(&scope)
    }
}

/// Why a credential was refused.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// No credential was sent, or it is not one this server accepts.
    #[error("missing or invalid credentials")]
    Unauthenticated,
    /// The credential is valid but the caller lacks the scope the request needs.
    #[error("the credentials do not grant the {0} scope")]
    Forbidden(&'static str),
    /// The credential could not be checked, such as the database being down.
    #[error("could not verify credentials: {0}")]
    Backend(BoxError),
}

/// Turns a bearer token into a [`Principal`]. Implemented by storage backends and identity
/// providers.
#[async_trait]
pub trait Authenticator: Send + Sync {
    async fn authenticate(&self, bearer: &str) -> Result<Principal, AuthError>;
}

/// Routes API keys, provider JWTs and server-minted OAuth tokens to their authenticators. With no
/// identity provider, only API keys are accepted.
pub struct Chain {
    pub keys: Arc<dyn Authenticator>,
    pub jwt: Option<Arc<dyn Authenticator>>,
    /// Opaque, server-minted access tokens for OAuth clients.
    pub oauth: Option<Arc<dyn Authenticator>>,
}

#[async_trait]
impl Authenticator for Chain {
    async fn authenticate(&self, bearer: &str) -> Result<Principal, AuthError> {
        if let Some(oauth) = &self.oauth
            && bearer.starts_with("sm_")
        {
            return oauth.authenticate(bearer).await;
        }
        match &self.jwt {
            Some(jwt) if !bearer.starts_with("sk_") => jwt.authenticate(bearer).await,
            _ => self.keys.authenticate(bearer).await,
        }
    }
}

/// The scope a request needs, from its method. Reads need `read`; anything that changes state
/// needs `write`.
pub fn scope_for_method(method: &str) -> Scope {
    match method {
        "GET" | "HEAD" | "OPTIONS" => Scope::Read,
        _ => Scope::Write,
    }
}

/// Hex SHA-256 of a secret, as stored. Used for API keys and browser session ids, which are random
/// values, so a fast hash is enough.
pub fn hash_key(key: &str) -> String {
    use sha2::{Digest as _, Sha256};
    Sha256::digest(key.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A signed-in browser session, as stored. The id is held only as its hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub principal_name: String,
    pub scopes: Vec<Scope>,
    pub api_key_name: Option<String>,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    /// When the access token expires, in Unix seconds. `None` when there is no provider token.
    pub access_expires_at: Option<i64>,
    pub expires_at: i64,
}

/// A new session to store.
#[derive(Debug, Clone)]
pub struct NewSession {
    pub principal_name: String,
    pub scopes: Vec<Scope>,
    pub api_key_name: Option<String>,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub access_expires_at: Option<i64>,
    pub expires_at: i64,
}

/// A sign-in that has started but not finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginRequest {
    pub verifier: String,
    pub next: String,
}

/// A key as listed to operators. The key itself is never stored, so it cannot be listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInfo {
    pub name: String,
    pub scopes: Vec<Scope>,
    /// Who created the key: the caller's name, or `cli` for keys made with the command line.
    pub created_by: Option<String>,
    pub revoked: bool,
}

/// Why a key could not be created.
#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    /// The name or the scopes are not allowed.
    #[error("{0}")]
    Invalid(String),
    #[error("a key named {0:?} already exists")]
    Exists(String),
    #[error("{0}")]
    Backend(String),
}

/// Management of API keys. Implemented by storage backends. The plain key is returned once, by
/// `create_key`, and never stored.
#[async_trait]
pub trait KeyAdmin: Send + Sync {
    async fn create_key(
        &self,
        name: &str,
        scopes: &[Scope],
        created_by: &str,
    ) -> Result<String, KeyError>;

    async fn list_keys(&self) -> Result<Vec<KeyInfo>, BoxError>;

    /// Revokes the active key named `name`. Returns `false` if there is none.
    async fn revoke_key(&self, name: &str) -> Result<bool, BoxError>;
}

/// Persistence for browser sessions and the sign-ins in progress. Implemented by storage backends,
/// so the session service does not depend on one database.
#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn create_session(&self, id_hash: &str, session: &NewSession) -> Result<(), BoxError>;

    /// The session with this id hash, expired or not. Callers check `expires_at`.
    async fn find_session(&self, id_hash: &str) -> Result<Option<SessionRow>, BoxError>;

    /// Replaces a session's provider tokens after a refresh.
    async fn update_session_tokens(
        &self,
        id_hash: &str,
        access_token: &str,
        refresh_token: Option<&str>,
        access_expires_at: i64,
        scopes: &[Scope],
    ) -> Result<(), BoxError>;

    async fn delete_session(&self, id_hash: &str) -> Result<(), BoxError>;

    async fn create_login_request(
        &self,
        state_hash: &str,
        request: &LoginRequest,
        expires_at: i64,
    ) -> Result<(), BoxError>;

    /// Removes and returns a sign-in by its state hash. Each one can be taken only once.
    async fn take_login_request(
        &self,
        state_hash: &str,
        now: i64,
    ) -> Result<Option<LoginRequest>, BoxError>;

    /// Deletes expired sessions and sign-ins. Returns how many were removed.
    async fn purge_expired_sessions(&self, now: i64) -> Result<usize, BoxError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_hex_sha256() {
        assert_eq!(
            hash_key(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn principal_checks_each_scope_independently() {
        let p = Principal {
            name: "ci".into(),
            scopes: vec![Scope::Write],
        };
        assert!(p.has(Scope::Write));
        assert!(!p.has(Scope::Read));
    }

    #[test]
    fn scope_names_round_trip() {
        for scope in [Scope::Read, Scope::Write, Scope::Admin] {
            assert_eq!(Scope::parse(scope.as_str()), Some(scope));
        }
        assert_eq!(Scope::parse("owner"), None);
    }

    #[test]
    fn safe_methods_need_read_and_others_need_write() {
        assert_eq!(scope_for_method("GET"), Scope::Read);
        assert_eq!(scope_for_method("HEAD"), Scope::Read);
        assert_eq!(scope_for_method("PUT"), Scope::Write);
        assert_eq!(scope_for_method("POST"), Scope::Write);
        assert_eq!(scope_for_method("DELETE"), Scope::Write);
    }
}
