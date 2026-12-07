//! Browser sessions: the sign-in flow with the identity provider, the session cookie, and resolving
//! a cookie to its caller. The HTTP handlers that use it live in the server.
//!
//! The server keeps the provider's tokens, encrypted, in the store. The browser gets one random
//! cookie, `HttpOnly`, so page scripts cannot read it. The cookie is stored only as a hash.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use http::{HeaderMap, HeaderValue, header};
use sha2::{Digest as _, Sha256};
use skills_core::auth::{LoginRequest, NewSession, SessionRow, SessionStore, hash_key};
use skills_core::{BoxError, Principal};

use crate::oidc::OidcAuthenticator;
use crate::secrets::Sealer;

/// The cookie that identifies a browser session.
const COOKIE: &str = "skills_session";
/// Cookie name with the `__Host-` prefix, used when served over HTTPS. The browser then refuses it
/// unless it is `Secure`, has `Path=/` and no `Domain`.
const COOKIE_HOST: &str = "__Host-skills_session";
/// How long a sign-in may take between leaving for the provider and coming back.
const LOGIN_TTL_SECS: i64 = 600;
/// A provider access token this close to expiry is refreshed before use.
const REFRESH_MARGIN_SECS: i64 = 30;
/// Holds the hash of the sign-in's `state` in the browser that started it. The callback must come back
/// with the same browser, so a sign-in another person started cannot be completed here.
const LOGIN_STATE_COOKIE: &str = "skills_login_state";
/// Cookie name with the `__Host-` prefix, used when served over HTTPS.
const LOGIN_STATE_COOKIE_HOST: &str = "__Host-skills_login_state";

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// A random 256-bit value as 64 hex digits, from two v4 UUIDs.
fn random_secret() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// PKCE challenge for a verifier: base64url of its SHA-256.
fn pkce_challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Keeps only a path on this site, so `next` cannot send the browser elsewhere.
pub fn safe_next(next: Option<&str>) -> String {
    match next {
        Some(path)
            if path.starts_with('/') && !path.starts_with("//") && !path.starts_with("/\\") =>
        {
            path.to_string()
        }
        _ => "/".to_string(),
    }
}

/// The session service: sign-in flow, cookie handling, and resolving a cookie to a caller.
pub struct Sessions {
    store: Arc<dyn SessionStore>,
    oidc: Option<Arc<OidcAuthenticator>>,
    /// Encrypts the provider tokens and the PKCE verifier at rest. Needed for browser sign-in.
    sealer: Option<Sealer>,
    /// The public origin, such as `https://skills.example.com`. Redirects and the `Origin` check use
    /// it, never the request's `Host` header.
    origin: String,
    secure: bool,
    ttl_secs: i64,
}

impl Sessions {
    pub fn new(
        store: Arc<dyn SessionStore>,
        oidc: Option<Arc<OidcAuthenticator>>,
        origin: String,
        ttl_secs: i64,
        sealer: Option<Sealer>,
    ) -> Self {
        let secure = origin.starts_with("https://");
        Self {
            store,
            oidc,
            sealer,
            origin,
            secure,
            ttl_secs,
        }
    }

    /// Encrypts a secret the server must read back. `context` ties it to its row.
    fn seal(&self, plaintext: &str, context: &str) -> Result<String, BoxError> {
        let sealer = self
            .sealer
            .as_ref()
            .ok_or("AUTH_ENCRYPTION_KEY is not set")?;
        Ok(sealer.seal(plaintext, context)?)
    }

    /// Decrypts a value from [`Sessions::seal`] with the same `context`.
    fn open(&self, sealed: &str, context: &str) -> Result<String, BoxError> {
        let sealer = self
            .sealer
            .as_ref()
            .ok_or("AUTH_ENCRYPTION_KEY is not set")?;
        Ok(sealer.open(sealed, context)?)
    }

    /// The issuer to offer as "sign in with", when browser sign-in is configured.
    pub fn login_issuer(&self) -> Option<String> {
        self.oidc
            .as_ref()?
            .browser_login()
            .map(|b| b.issuer.clone())
    }

    fn cookie_name(&self) -> &'static str {
        if self.secure { COOKIE_HOST } else { COOKIE }
    }

    /// Whether the request came from this site. Browsers send `Origin` on cross-site and on
    /// same-origin POSTs, so a request from another site fails this check even with the cookie.
    pub fn same_origin(&self, headers: &HeaderMap) -> bool {
        headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|origin| origin == self.origin)
    }

    /// The session id from the `Cookie` header, if present.
    pub fn session_id_from(&self, headers: &HeaderMap) -> Option<String> {
        let name = self.cookie_name();
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.to_string())
            .filter(|v| !v.is_empty())
    }

    fn set_cookie_header(&self, value: &str, max_age: i64) -> HeaderValue {
        let secure = if self.secure { "; Secure" } else { "" };
        let raw = format!(
            "{}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}",
            self.cookie_name()
        );
        HeaderValue::from_str(&raw).expect("cookie values are ASCII")
    }

    /// Sets the session cookie for `id`.
    pub fn set_cookie(&self, id: &str) -> HeaderValue {
        self.set_cookie_header(id, self.ttl_secs)
    }

    /// Expires the session cookie in the browser.
    pub fn clear_cookie(&self) -> HeaderValue {
        self.set_cookie_header("", 0)
    }

    fn login_state_cookie_name(&self) -> &'static str {
        if self.secure {
            LOGIN_STATE_COOKIE_HOST
        } else {
            LOGIN_STATE_COOKIE
        }
    }

    /// Sets the cookie that ties the sign-in to this browser. Expires with the sign-in itself.
    fn login_state_cookie(&self, state_hash: &str, max_age: i64) -> HeaderValue {
        let secure = if self.secure { "; Secure" } else { "" };
        let raw = format!(
            "{}={state_hash}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}",
            self.login_state_cookie_name()
        );
        HeaderValue::from_str(&raw).expect("cookie values are ASCII")
    }

    /// Expires the sign-in cookie, once the callback has used it.
    pub fn clear_login_state_cookie(&self) -> HeaderValue {
        self.login_state_cookie("", 0)
    }

    /// Whether the callback's `state` belongs to the sign-in this browser started.
    pub fn login_state_matches(&self, headers: &HeaderMap, state: &str) -> bool {
        let name = self.login_state_cookie_name();
        let cookie = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v);
        matches!(cookie, Some(v) if !v.is_empty() && v == hash_key(state))
    }

    /// Starts a sign-in. Returns the provider URL to send the browser to, and the cookie that must
    /// come back with the callback.
    pub async fn start_login(&self, next: &str) -> Result<(String, HeaderValue), BoxError> {
        let oidc = self
            .oidc
            .as_ref()
            .ok_or("browser sign-in is not configured")?;
        let browser = oidc
            .browser_login()
            .ok_or("browser sign-in is not configured")?;
        let state = random_secret();
        let verifier = random_secret();
        let state_hash = hash_key(&state);
        let sealed_verifier = self.seal(&verifier, &verifier_context(&state_hash))?;
        self.store
            .create_login_request(
                &state_hash,
                &LoginRequest {
                    verifier: sealed_verifier,
                    next: safe_next(Some(next)),
                },
                now_secs() + LOGIN_TTL_SECS,
            )
            .await?;

        let mut url = reqwest::Url::parse(&browser.authorization_endpoint)?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &browser.client_id)
            .append_pair("redirect_uri", &self.callback_url())
            .append_pair("scope", &browser.scope)
            .append_pair("state", &state)
            .append_pair("code_challenge", &pkce_challenge(&verifier))
            .append_pair("code_challenge_method", "S256")
            .append_pair("audience", &browser.audience);
        let cookie = self.login_state_cookie(&state_hash, LOGIN_TTL_SECS);
        Ok((url.to_string(), cookie))
    }

    fn callback_url(&self) -> String {
        format!("{}/api/v1/auth/callback", self.origin)
    }

    /// Finishes a sign-in: checks `state`, exchanges the code, and creates the session. Returns the
    /// session id and the path to go to next.
    pub async fn finish_login(
        &self,
        code: &str,
        state: &str,
    ) -> Result<(String, String), BoxError> {
        let oidc = self
            .oidc
            .as_ref()
            .ok_or("browser sign-in is not configured")?;
        let state_hash = hash_key(state);
        let request = self
            .store
            .take_login_request(&state_hash, now_secs())
            .await?
            .ok_or("unknown or expired sign-in")?;
        let verifier = self.open(&request.verifier, &verifier_context(&state_hash))?;
        let tokens = oidc
            .exchange_code(code, &verifier, &self.callback_url())
            .await?;
        let verified = oidc
            .verify_browser_token(&tokens.access_token)
            .await
            .map_err(|e| format!("the provider's access token was refused: {e}"))?;

        let id = random_secret();
        let hash = hash_key(&id);
        let access_token = self.seal(&tokens.access_token, &access_context(&hash))?;
        let refresh_token = match &tokens.refresh_token {
            Some(refresh) => Some(self.seal(refresh, &refresh_context(&hash))?),
            None => None,
        };
        self.store
            .create_session(
                &hash,
                &NewSession {
                    principal_name: verified.principal.name,
                    scopes: verified.principal.scopes,
                    api_key_name: None,
                    access_token: Some(access_token),
                    refresh_token,
                    access_expires_at: Some(verified.expires_at),
                    expires_at: now_secs() + self.ttl_secs,
                },
            )
            .await?;
        // Expired sessions are only skipped on lookup, so this is where they are cleaned up.
        self.store.purge_expired_sessions(now_secs()).await?;
        Ok((id, request.next))
    }

    /// Starts a session for an API key the user typed in. The key is checked here and never stored.
    pub async fn start_key_session(&self, principal: &Principal) -> Result<String, BoxError> {
        let id = random_secret();
        self.store
            .create_session(
                &hash_key(&id),
                &NewSession {
                    principal_name: principal.name.clone(),
                    scopes: principal.scopes.clone(),
                    api_key_name: Some(principal.name.clone()),
                    access_token: None,
                    refresh_token: None,
                    access_expires_at: None,
                    expires_at: now_secs() + self.ttl_secs,
                },
            )
            .await?;
        Ok(id)
    }

    /// The caller behind a session id, or `None` if the session is unknown or has ended. A session
    /// whose provider access token is about to expire is refreshed first, and it ends if the refresh
    /// fails.
    pub async fn resolve(&self, id: &str) -> Result<Option<Principal>, BoxError> {
        let hash = hash_key(id);
        let now = now_secs();
        let Some(row) = self.store.find_session(&hash).await? else {
            return Ok(None);
        };
        if row.expires_at <= now {
            self.store.delete_session(&hash).await?;
            return Ok(None);
        }
        let needs_refresh = row
            .access_expires_at
            .is_some_and(|at| at - REFRESH_MARGIN_SECS <= now);
        if needs_refresh {
            return self.refresh_session(&hash, &row).await;
        }
        Ok(Some(Principal {
            name: row.principal_name,
            scopes: row.scopes,
        }))
    }

    async fn refresh_session(
        &self,
        hash: &str,
        row: &SessionRow,
    ) -> Result<Option<Principal>, BoxError> {
        // The stored refresh token is encrypted. A value that does not open is treated as no token.
        let refresh_token = row
            .refresh_token
            .as_deref()
            .and_then(|sealed| self.open(sealed, &refresh_context(hash)).ok());
        let refreshed = match (&self.oidc, refresh_token) {
            (Some(oidc), Some(refresh)) => oidc.refresh(&refresh).await,
            _ => Err("no usable refresh token".into()),
        };
        let tokens = match refreshed {
            Ok(tokens) => tokens,
            Err(e) => {
                tracing::info!(error = %e, "could not refresh the provider session; signing it out");
                return self.end_failed_refresh(hash).await;
            }
        };
        let oidc = self.oidc.as_ref().ok_or("no provider")?;
        let verified = match oidc.verify_browser_token(&tokens.access_token).await {
            Ok(verified) => verified,
            Err(_) => return self.end_failed_refresh(hash).await,
        };
        let access_token = self.seal(&tokens.access_token, &access_context(hash))?;
        let refresh_token = match &tokens.refresh_token {
            Some(refresh) => Some(self.seal(refresh, &refresh_context(hash))?),
            None => None,
        };
        self.store
            .update_session_tokens(
                hash,
                &access_token,
                refresh_token.as_deref(),
                verified.expires_at,
                &verified.principal.scopes,
            )
            .await?;
        Ok(Some(verified.principal))
    }

    async fn end_failed_refresh(&self, hash: &str) -> Result<Option<Principal>, BoxError> {
        self.store.delete_session(hash).await?;
        Ok(None)
    }

    /// Ends a session.
    pub async fn end(&self, id: &str) -> Result<(), BoxError> {
        self.store.delete_session(&hash_key(id)).await
    }
}

/// The associated data that binds each sealed value to its row. A value copied to another row, or
/// another column of the same row, will not open.
fn verifier_context(state_hash: &str) -> String {
    format!("{state_hash}:verifier")
}

fn access_context(id_hash: &str) -> String {
    format!("{id_hash}:access")
}

fn refresh_context(id_hash: &str) -> String {
    format!("{id_hash}:refresh")
}

#[cfg(test)]
mod tests {
    use super::*;
    use skills_core::Scope;

    /// A store that holds nothing. These tests only read headers and build cookies.
    struct NoStore;

    #[async_trait::async_trait]
    impl SessionStore for NoStore {
        async fn create_session(&self, _: &str, _: &NewSession) -> Result<(), BoxError> {
            Ok(())
        }
        async fn find_session(&self, _: &str) -> Result<Option<SessionRow>, BoxError> {
            Ok(None)
        }
        async fn update_session_tokens(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: i64,
            _: &[Scope],
        ) -> Result<(), BoxError> {
            Ok(())
        }
        async fn delete_session(&self, _: &str) -> Result<(), BoxError> {
            Ok(())
        }
        async fn create_login_request(
            &self,
            _: &str,
            _: &LoginRequest,
            _: i64,
        ) -> Result<(), BoxError> {
            Ok(())
        }
        async fn take_login_request(
            &self,
            _: &str,
            _: i64,
        ) -> Result<Option<LoginRequest>, BoxError> {
            Ok(None)
        }
        async fn purge_expired_sessions(&self, _: i64) -> Result<usize, BoxError> {
            Ok(0)
        }
    }

    /// A service with no storage behind it.
    async fn sessions(origin: &str) -> Sessions {
        // The pool connects on first use, so this never reaches the address.
        Sessions::new(Arc::new(NoStore), None, origin.to_string(), 3600, None)
    }

    #[test]
    fn pkce_challenge_matches_the_rfc_7636_example() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn next_must_be_a_path_on_this_site() {
        assert_eq!(safe_next(Some("/skills/a")), "/skills/a");
        assert_eq!(safe_next(Some("https://evil.example/")), "/");
        assert_eq!(safe_next(Some("//evil.example")), "/");
        assert_eq!(safe_next(Some("/\\evil.example")), "/");
        assert_eq!(safe_next(None), "/");
    }

    #[test]
    fn random_secrets_are_unique_and_long() {
        let a = random_secret();
        assert_eq!(a.len(), 64);
        assert_ne!(a, random_secret());
    }

    #[tokio::test]
    async fn finds_its_cookie_among_others() {
        let s = sessions("https://skills.example.com").await;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("theme=dark; __Host-skills_session=abc123; other=x"),
        );
        assert_eq!(s.session_id_from(&headers).as_deref(), Some("abc123"));
    }

    #[tokio::test]
    async fn plain_name_is_used_over_http() {
        let s = sessions("http://127.0.0.1:8080").await;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("skills_session=xyz"),
        );
        assert_eq!(s.session_id_from(&headers).as_deref(), Some("xyz"));
    }

    #[tokio::test]
    async fn cookie_is_httponly_lax_and_secure_over_https() {
        let s = sessions("https://skills.example.com").await;
        let cookie = s.set_cookie("id1").to_str().unwrap().to_string();
        assert!(cookie.starts_with("__Host-skills_session=id1;"), "{cookie}");
        for attr in [
            "Path=/",
            "HttpOnly",
            "SameSite=Lax",
            "Secure",
            "Max-Age=3600",
        ] {
            assert!(cookie.contains(attr), "missing {attr} in {cookie}");
        }
    }

    #[tokio::test]
    async fn cookie_is_not_secure_over_plain_http() {
        let s = sessions("http://localhost:8080").await;
        let cookie = s.set_cookie("id1").to_str().unwrap().to_string();
        assert!(cookie.starts_with("skills_session=id1;"), "{cookie}");
        assert!(!cookie.contains("Secure"), "{cookie}");
        assert!(cookie.contains("HttpOnly"));
    }

    #[tokio::test]
    async fn clearing_expires_the_cookie() {
        let s = sessions("https://skills.example.com").await;
        assert!(s.clear_cookie().to_str().unwrap().contains("Max-Age=0"));
    }

    #[tokio::test]
    async fn callback_needs_the_sign_in_cookie_from_this_browser() {
        let s = sessions("https://skills.example.com").await;
        let state = "state-from-the-provider";
        let mut headers = HeaderMap::new();
        // Only the browser that started the sign-in holds the matching cookie.
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("__Host-skills_login_state={}", hash_key(state)))
                .unwrap(),
        );
        assert!(s.login_state_matches(&headers, state));
        assert!(!s.login_state_matches(&headers, "someone-elses-state"));
        assert!(!s.login_state_matches(&HeaderMap::new(), state));
    }

    #[tokio::test]
    async fn sign_in_cookie_is_scoped_and_short_lived() {
        let s = sessions("https://skills.example.com").await;
        let cookie = s
            .login_state_cookie("abc", LOGIN_TTL_SECS)
            .to_str()
            .unwrap()
            .to_string();
        assert!(
            cookie.starts_with("__Host-skills_login_state=abc;"),
            "{cookie}"
        );
        for attr in [
            "Path=/",
            "HttpOnly",
            "SameSite=Lax",
            "Secure",
            "Max-Age=600",
        ] {
            assert!(cookie.contains(attr), "missing {attr} in {cookie}");
        }
    }

    #[tokio::test]
    async fn only_the_configured_origin_passes_the_origin_check() {
        let s = sessions("https://skills.example.com").await;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://skills.example.com"),
        );
        assert!(s.same_origin(&headers));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(!s.same_origin(&headers));
        assert!(!s.same_origin(&HeaderMap::new()));
    }
}
