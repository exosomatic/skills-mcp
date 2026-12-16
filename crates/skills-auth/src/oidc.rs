//! Verifies JWT access tokens from an OpenID Connect identity provider.
//!
//! The server reads the provider's signing keys from its JWKS, found through the issuer's discovery
//! document. A token is accepted only if its signature, issuer, audience and expiry check out, and
//! its algorithm is an asymmetric one from the allowlist. `none` and the HMAC algorithms are refused.
//! The caller's name is the `sub` claim, and its scopes come from the configured claim.

use std::sync::RwLock;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine as _;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Header, Validation, decode, decode_header};
use serde::Deserialize;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use skills_core::{AuthError, Authenticator, BoxError, Principal, Scope};

use crate::resource::ProtectedResource;

/// Algorithms a token may be signed with. All are asymmetric, so the server needs only the public
/// key from the JWKS.
const ALLOWED_ALGORITHMS: [Algorithm; 9] = [
    Algorithm::ES256,
    Algorithm::ES384,
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::PS384,
    Algorithm::PS512,
    Algorithm::EdDSA,
];

/// A key the server has not seen is fetched again, but no more often than this. Stops a stream of
/// made-up `kid`s from hammering the identity provider.
const MIN_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

/// Builds the S256 PKCE challenge for a verifier.
pub fn pkce_challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// How the server trusts an identity provider. Set with the `AUTH_OIDC_*` options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcConfig {
    /// The provider's issuer URL. Tokens must name it in `iss`.
    pub issuer: String,
    /// The audience the server accepts. Tokens must include it in `aud`.
    pub audience: String,
    /// Where the signing keys are. When unset, the discovery document's `jwks_uri` is used.
    pub jwks_url: Option<String>,
    /// Claim holding the granted scopes: a space-separated string or an array of strings.
    pub scope_claim: String,
    /// Scope value that grants `read`.
    pub read_scope: String,
    /// Scope value that grants `write`.
    pub write_scope: String,
    /// Scope value that grants `admin`: managing API keys. Unset grants nothing.
    pub admin_scope: String,
    /// Client ID for browser sign-in. Unset means browser sign-in is off.
    pub client_id: Option<String>,
    /// Client secret, for a confidential client. Unset means the client is public and relies on PKCE.
    pub client_secret: Option<String>,
}

/// Tokens from the provider's token endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct TokenSet {
    pub access_token: String,
    /// Present when the provider issues one, for refreshing the access token.
    pub refresh_token: Option<String>,
    pub expires_in: Option<i64>,
}

/// A verified access token: the caller, and when the token expires (Unix seconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub principal: Principal,
    pub expires_at: i64,
}

/// What a browser needs to sign a user in with the provider, using the authorization code flow with
/// PKCE. Served to the UI by `GET /api/v1/auth/config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserLogin {
    pub issuer: String,
    pub client_id: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub audience: String,
    /// Scopes to request: `openid`, `offline_access`, and the server's read, write and admin scope values.
    pub scope: String,
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    jwks_uri: String,
    authorization_endpoint: Option<String>,
    token_endpoint: Option<String>,
}

struct Keys {
    set: JwkSet,
    fetched_at: Instant,
}

/// Verifies bearer JWTs against an identity provider's keys.
pub struct OidcAuthenticator {
    config: OidcConfig,
    jwks_url: String,
    keys: RwLock<Keys>,
    http: reqwest::Client,
    browser: Option<BrowserLogin>,
}

impl OidcAuthenticator {
    /// Scope value that grants read access to MCP tools.
    pub fn read_scope_name(&self) -> &str {
        &self.config.read_scope
    }

    /// Checks the configuration, finds the JWKS through discovery when it is not set, and loads the
    /// keys. Fails if the provider cannot be reached, so the server does not start half-configured.
    pub async fn connect(config: OidcConfig) -> Result<Self, BoxError> {
        check_issuer_url(&config.issuer)?;
        check_resource_url(&config.audience)?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()?;
        let doc = discover(&http, &config.issuer).await?;
        let jwks_url = match &config.jwks_url {
            Some(url) => {
                check_issuer_url(url)?;
                url.clone()
            }
            None => doc.jwks_uri.clone(),
        };
        let browser = match &config.client_id {
            None => None,
            Some(client_id) => {
                let (Some(authorization), Some(token)) = (
                    doc.authorization_endpoint.clone(),
                    doc.token_endpoint.clone(),
                ) else {
                    return Err(
                        "AUTH_OIDC_CLIENT_ID is set, but the discovery document has no \
                         authorization_endpoint or token_endpoint"
                            .into(),
                    );
                };
                check_issuer_url(&authorization)?;
                check_issuer_url(&token)?;
                Some(BrowserLogin {
                    issuer: config.issuer.clone(),
                    client_id: client_id.clone(),
                    authorization_endpoint: authorization,
                    token_endpoint: token,
                    audience: config.audience.clone(),
                    // `offline_access` asks for a refresh token, so a session can outlive one access token.
                    scope: format!(
                        "openid offline_access {} {} {}",
                        config.read_scope, config.write_scope, config.admin_scope
                    ),
                })
            }
        };
        let set = fetch_jwks(&http, &jwks_url).await?;
        Ok(Self {
            config,
            jwks_url,
            keys: RwLock::new(Keys {
                set,
                fetched_at: Instant::now(),
            }),
            http,
            browser,
        })
    }

    /// The protected-resource metadata this server publishes (RFC 9728): the audience as the resource,
    /// the issuer as the authorization server, and the scope used by the read-only MCP tools.
    pub fn protected_resource(&self) -> Result<ProtectedResource, BoxError> {
        ProtectedResource::new(
            &self.config.audience,
            &self.config.issuer,
            vec![self.config.read_scope.clone()],
        )
    }

    /// The settings a browser needs to sign in, when a client ID is configured.
    pub fn browser_login(&self) -> Option<&BrowserLogin> {
        self.browser.as_ref()
    }

    /// Finds the key for a token. An unknown `kid` triggers one refresh, in case the provider has
    /// rotated its keys.
    async fn key_for(&self, header: &Header) -> Result<Option<DecodingKey>, BoxError> {
        if let Some(key) = self.lookup(header) {
            return Ok(Some(key));
        }
        let due = self
            .keys
            .read()
            .map(|k| k.fetched_at.elapsed() >= MIN_REFRESH_INTERVAL)
            .unwrap_or(false);
        if !due {
            return Ok(None);
        }
        let set = fetch_jwks(&self.http, &self.jwks_url).await?;
        if let Ok(mut keys) = self.keys.write() {
            *keys = Keys {
                set,
                fetched_at: Instant::now(),
            };
        }
        Ok(self.lookup(header))
    }

    fn lookup(&self, header: &Header) -> Option<DecodingKey> {
        let keys = self.keys.read().ok()?;
        let jwk = match &header.kid {
            Some(kid) => keys.set.find(kid)?,
            // Without a `kid`, the key is only unambiguous when the provider publishes one.
            None if keys.set.keys.len() == 1 => &keys.set.keys[0],
            None => return None,
        };
        DecodingKey::from_jwk(jwk).ok()
    }

    fn scopes_from(&self, claims: &Map<String, Value>) -> Vec<Scope> {
        let granted: Vec<&str> = match claims.get(&self.config.scope_claim) {
            Some(Value::String(text)) => text.split_whitespace().collect(),
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        let mut scopes = Vec::new();
        if granted.contains(&self.config.read_scope.as_str()) {
            scopes.push(Scope::Read);
        }
        if granted.contains(&self.config.write_scope.as_str()) {
            scopes.push(Scope::Write);
        }
        if granted.contains(&self.config.admin_scope.as_str()) {
            scopes.push(Scope::Admin);
        }
        scopes
    }
}

#[async_trait]
impl Authenticator for OidcAuthenticator {
    async fn authenticate(&self, bearer: &str) -> Result<Principal, AuthError> {
        self.verify(bearer).await.map(|v| v.principal)
    }
}

impl OidcAuthenticator {
    /// Provider scope names represented by the verified permissions in `principal`.
    pub fn granted_scope_names(&self, principal: &Principal) -> Vec<String> {
        let mut names = Vec::new();
        if principal.has(Scope::Read) {
            names.push(self.config.read_scope.clone());
        }
        if principal.has(Scope::Write) {
            names.push(self.config.write_scope.clone());
        }
        if principal.has(Scope::Admin) {
            names.push(self.config.admin_scope.clone());
        }
        names
    }

    /// Removes permissions not included in the OAuth client grant.
    pub fn restrict_principal_scopes(
        &self,
        principal: &Principal,
        allowed: &[String],
    ) -> Principal {
        let has = |scope: Scope, configured: &str| {
            principal.has(scope) && allowed.iter().any(|name| name == configured)
        };
        let mut scopes = Vec::new();
        if has(Scope::Read, &self.config.read_scope) {
            scopes.push(Scope::Read);
        }
        if has(Scope::Write, &self.config.write_scope) {
            scopes.push(Scope::Write);
        }
        if has(Scope::Admin, &self.config.admin_scope) {
            scopes.push(Scope::Admin);
        }
        Principal {
            name: principal.name.clone(),
            scopes,
        }
    }

    /// The browser sign-in settings, or an error when browser sign-in is not configured.
    fn browser_or_err(&self) -> Result<&BrowserLogin, BoxError> {
        self.browser
            .as_ref()
            .ok_or_else(|| "browser sign-in is not configured (AUTH_OIDC_CLIENT_ID)".into())
    }

    /// Posts a form to the token endpoint and reads the tokens back.
    async fn token_request(&self, mut form: Vec<(&str, String)>) -> Result<TokenSet, BoxError> {
        let browser = self.browser_or_err()?;
        form.push(("client_id", browser.client_id.clone()));
        if let Some(secret) = &self.config.client_secret {
            form.push(("client_secret", secret.clone()));
        }
        let response = self
            .http
            .post(&browser.token_endpoint)
            .form(&form)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(format!("token endpoint answered HTTP {}", response.status()).into());
        }
        Ok(response.json().await?)
    }

    /// Exchanges an authorization code for tokens. `verifier` is the PKCE verifier that matches the
    /// challenge sent when the user was sent to the provider.
    pub async fn exchange_code(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<TokenSet, BoxError> {
        self.token_request(vec![
            ("grant_type", "authorization_code".into()),
            ("code", code.into()),
            ("code_verifier", verifier.into()),
            ("redirect_uri", redirect_uri.into()),
        ])
        .await
    }

    /// Trades a refresh token for new tokens.
    pub async fn refresh(&self, refresh_token: &str) -> Result<TokenSet, BoxError> {
        self.token_request(vec![
            ("grant_type", "refresh_token".into()),
            ("refresh_token", refresh_token.into()),
        ])
        .await
    }

    /// Verifies a JWT access token and returns its caller and expiry.
    /// Verifies a bearer token. Its `aud` must be the MCP URL, or the client ID of this deployment's
    /// own browser sign-in. Authentik doesn't implement RFC 8707 resource indicators, so the tokens it
    /// issues to that client carry the client ID as `aud`. Only this deployment's client is accepted
    /// that way.
    pub async fn verify(&self, bearer: &str) -> Result<Verified, AuthError> {
        let mut audiences = vec![self.config.audience.as_str()];
        if let Some(client_id) = self.config.client_id.as_deref() {
            audiences.push(client_id);
        }
        self.verify_for(bearer, &audiences).await
    }

    async fn verify_for(&self, bearer: &str, audiences: &[&str]) -> Result<Verified, AuthError> {
        let header = decode_header(bearer).map_err(|_| {
            let token_parts = bearer.bytes().filter(|byte| *byte == b'.').count() + 1;
            let token_length = match bearer.len() {
                0..=127 => "short",
                128..=1023 => "medium",
                _ => "long",
            };
            tracing::warn!(
                reason = "malformed_header",
                token_parts,
                token_length,
                "OIDC access token rejected"
            );
            AuthError::Unauthenticated
        })?;
        if !ALLOWED_ALGORITHMS.contains(&header.alg) {
            tracing::warn!(algorithm = ?header.alg, reason = "unsupported_algorithm", "OIDC access token rejected");
            return Err(AuthError::Unauthenticated);
        }
        let key = match self.key_for(&header).await {
            Ok(Some(key)) => key,
            Ok(None) => {
                tracing::warn!(kid = ?header.kid, reason = "unknown_signing_key", "OIDC access token rejected");
                return Err(AuthError::Unauthenticated);
            }
            Err(e) => return Err(AuthError::Backend(e)),
        };

        let mut validation = Validation::new(header.alg);
        // The library allows 60 seconds past `exp` by default. The provider's expiry is the one
        // that counts, so no leeway.
        validation.leeway = 0;
        validation.set_issuer(&[self.config.issuer.as_str()]);
        validation.set_audience(audiences);
        validation.required_spec_claims = ["exp", "iss", "aud"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let token = decode::<Map<String, Value>>(bearer, &key, &validation).map_err(|error| {
            let reason = match error.kind() {
                jsonwebtoken::errors::ErrorKind::InvalidIssuer => "issuer_mismatch",
                jsonwebtoken::errors::ErrorKind::InvalidAudience => "audience_mismatch",
                jsonwebtoken::errors::ErrorKind::ExpiredSignature => "expired",
                jsonwebtoken::errors::ErrorKind::InvalidSignature => "invalid_signature",
                jsonwebtoken::errors::ErrorKind::MissingRequiredClaim(_) => "missing_claim",
                _ => "invalid_claims_or_signature",
            };
            tracing::warn!(reason, algorithm = ?header.alg, kid = ?header.kid, "OIDC access token rejected");
            AuthError::Unauthenticated
        })?;

        let subject = token
            .claims
            .get("sub")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                tracing::warn!(reason = "missing_subject", "OIDC access token rejected");
                AuthError::Unauthenticated
            })?;
        let expires_at = token
            .claims
            .get("exp")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                tracing::warn!(reason = "missing_expiration", "OIDC access token rejected");
                AuthError::Unauthenticated
            })?;
        Ok(Verified {
            principal: Principal {
                name: format!("oidc:{subject}"),
                scopes: self.scopes_from(&token.claims),
            },
            expires_at,
        })
    }
}

/// The audience is the MCP endpoint's URL (RFC 8707 resource identifier), so it must be an absolute
/// URL with no query or fragment. Its scheme and host follow the same rules as the issuer.
fn check_resource_url(url: &str) -> Result<(), BoxError> {
    check_issuer_url(url).map_err(|_| {
        format!(
            "AUTH_OIDC_AUDIENCE must be the absolute URL of the MCP endpoint, such as \
             https://skills.example.com/mcp; got {url:?}"
        )
    })?;
    if url.contains(['?', '#']) {
        return Err(
            format!("AUTH_OIDC_AUDIENCE must have no query or fragment; got {url:?}").into(),
        );
    }
    Ok(())
}

/// Discovery documents and JWKS are fetched over HTTPS. Plain HTTP is allowed only for loopback,
/// so a local test provider works.
fn check_issuer_url(url: &str) -> Result<(), BoxError> {
    let rest = if let Some(rest) = url.strip_prefix("https://") {
        rest
    } else if let Some(rest) = url.strip_prefix("http://") {
        let host = rest.split(['/', ':']).next().unwrap_or_default();
        if host == "localhost" || host == "127.0.0.1" || host == "[::1]" {
            rest
        } else {
            return Err(
                format!("{url} must use https (http is allowed only for localhost)").into(),
            );
        }
    } else {
        return Err(format!("{url} must be an https URL").into());
    };
    if rest.is_empty() || rest.starts_with('/') {
        return Err(format!("{url} has no host").into());
    }
    Ok(())
}

async fn discover(http: &reqwest::Client, issuer: &str) -> Result<Discovery, BoxError> {
    let url = format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    );
    let doc: Discovery = http
        .get(&url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    // The spec requires the discovered issuer to match the one configured, so a provider cannot
    // point the server at another issuer's keys.
    if doc.issuer.trim_end_matches('/') != issuer.trim_end_matches('/') {
        return Err(format!(
            "discovery names issuer {:?}, but AUTH_OIDC_ISSUER is {issuer:?}",
            doc.issuer
        )
        .into());
    }
    check_issuer_url(&doc.jwks_uri)?;
    Ok(doc)
}

async fn fetch_jwks(http: &reqwest::Client, url: &str) -> Result<JwkSet, BoxError> {
    let set: JwkSet = http
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if set.keys.is_empty() {
        return Err(format!("{url} publishes no keys").into());
    }
    Ok(set)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issuer_urls_must_be_https_except_loopback() {
        assert!(check_issuer_url("https://login.example.com/realms/skills").is_ok());
        assert!(check_issuer_url("http://localhost:8081/realm").is_ok());
        assert!(check_issuer_url("http://127.0.0.1:8081").is_ok());
        assert!(check_issuer_url("http://login.example.com").is_err());
        assert!(check_issuer_url("login.example.com").is_err());
        assert!(check_issuer_url("https://").is_err());
    }

    fn authenticator(scope_claim: &str) -> OidcAuthenticator {
        OidcAuthenticator {
            config: OidcConfig {
                issuer: "https://issuer.example".into(),
                audience: "skills".into(),
                jwks_url: None,
                scope_claim: scope_claim.into(),
                read_scope: "skills:read".into(),
                write_scope: "skills:write".into(),
                admin_scope: "skills:admin".into(),
                client_id: None,
                client_secret: None,
            },
            jwks_url: "https://issuer.example/keys".into(),
            keys: RwLock::new(Keys {
                set: JwkSet { keys: Vec::new() },
                fetched_at: Instant::now(),
            }),
            http: reqwest::Client::new(),
            browser: None,
        }
    }

    #[test]
    fn protected_resource_only_advertises_scopes_used_by_mcp_tools() {
        let mut auth = authenticator("scope");
        auth.config.audience = "https://skills.example.com/mcp".into();
        let metadata = auth.protected_resource().unwrap();
        assert_eq!(metadata.scopes_supported, ["skills:read"]);
    }

    fn claims(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn scope_claim_as_space_separated_string() {
        let a = authenticator("scope");
        let c = claims(serde_json::json!({"scope": "openid skills:read skills:write"}));
        assert_eq!(a.scopes_from(&c), [Scope::Read, Scope::Write]);
    }

    #[test]
    fn scope_claim_as_array_grants_only_what_is_listed() {
        let a = authenticator("roles");
        let c = claims(serde_json::json!({"roles": ["skills:write"]}));
        assert_eq!(a.scopes_from(&c), [Scope::Write]);
    }

    #[test]
    fn admin_scope_claim_grants_admin_and_nothing_implies_it() {
        let a = authenticator("scope");
        let c = claims(serde_json::json!({"scope": "skills:read skills:admin"}));
        assert_eq!(a.scopes_from(&c), [Scope::Read, Scope::Admin]);
        let c = claims(serde_json::json!({"scope": "skills:read skills:write"}));
        assert!(!a.scopes_from(&c).contains(&Scope::Admin));
    }

    #[test]
    fn missing_scope_claim_grants_nothing() {
        let a = authenticator("scope");
        assert!(
            a.scopes_from(&claims(serde_json::json!({"sub": "x"})))
                .is_empty()
        );
    }

    #[test]
    fn hmac_and_none_are_not_allowed() {
        assert!(!ALLOWED_ALGORITHMS.contains(&Algorithm::HS256));
        assert!(!ALLOWED_ALGORITHMS.contains(&Algorithm::HS512));
    }

    #[tokio::test]
    async fn unparseable_tokens_are_refused_before_any_key_lookup() {
        let a = authenticator("scope");
        assert!(matches!(
            a.authenticate("not-a-jwt").await,
            Err(AuthError::Unauthenticated)
        ));
    }
}

/// Signed-token tests. The key below is a throwaway P-256 key, used only by these tests.
#[cfg(test)]
mod signed {
    use std::time::{SystemTime, UNIX_EPOCH};

    use jsonwebtoken::{EncodingKey, Header, encode};

    use super::*;

    const TEST_KEY_PEM: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg5y6/8MxTWCRrH+nR
7OplelF2MYCJZsHX9j02jFhTlbuhRANCAATnb+UrYE7pVG4Y3tfK2NZz2QdKqwEF
2dsBa3bHr626Sa8R6btoaYQUwgzxE+FvWGm5YztaULBYbpwFg4wFhaZD
-----END PRIVATE KEY-----
";
    const TEST_X: &str = "52_lK2BO6VRuGN7XytjWc9kHSqsBBdnbAWt2x6-tukk";
    const TEST_Y: &str = "rxHpu2hphBTCDPET4W9YabljO1pQsFhunAWDjAWFpkM";
    const ISSUER: &str = "https://issuer.example";
    const AUDIENCE: &str = "skills";

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    /// An authenticator that trusts the test key under the `kid` "test-key".
    fn authenticator() -> OidcAuthenticator {
        let jwks = serde_json::json!({"keys": [{
            "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig",
            "kid": "test-key", "x": TEST_X, "y": TEST_Y,
        }]});
        OidcAuthenticator {
            config: OidcConfig {
                issuer: ISSUER.into(),
                audience: AUDIENCE.into(),
                jwks_url: None,
                scope_claim: "scope".into(),
                read_scope: "skills:read".into(),
                write_scope: "skills:write".into(),
                admin_scope: "skills:admin".into(),
                client_id: None,
                client_secret: None,
            },
            jwks_url: "https://issuer.example/keys".into(),
            keys: RwLock::new(Keys {
                set: serde_json::from_value(jwks).unwrap(),
                fetched_at: Instant::now(),
            }),
            http: reqwest::Client::new(),
            browser: None,
        }
    }

    fn sign_es256(claims: &serde_json::Value, kid: Option<&str>) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = kid.map(str::to_string);
        let key = EncodingKey::from_ec_pem(TEST_KEY_PEM.as_bytes()).unwrap();
        encode(&header, claims, &key).unwrap()
    }

    fn valid_claims() -> serde_json::Value {
        serde_json::json!({
            "iss": ISSUER,
            "aud": AUDIENCE,
            "sub": "alice",
            "exp": now() + 300,
            "scope": "openid skills:read skills:write",
        })
    }

    #[tokio::test]
    async fn valid_token_yields_the_subject_and_scopes() {
        let token = sign_es256(&valid_claims(), Some("test-key"));
        let principal = authenticator().authenticate(&token).await.unwrap();
        assert_eq!(principal.name, "oidc:alice");
        assert_eq!(principal.scopes, [Scope::Read, Scope::Write]);
    }

    #[tokio::test]
    async fn expired_token_is_refused() {
        let mut claims = valid_claims();
        claims["exp"] = serde_json::json!(now() - 3600);
        let token = sign_es256(&claims, Some("test-key"));
        assert!(matches!(
            authenticator().authenticate(&token).await,
            Err(AuthError::Unauthenticated)
        ));
    }

    #[tokio::test]
    async fn token_expired_seconds_ago_is_refused_without_leeway() {
        let mut claims = valid_claims();
        claims["exp"] = serde_json::json!(now() - 10);
        let token = sign_es256(&claims, Some("test-key"));
        assert!(matches!(
            authenticator().authenticate(&token).await,
            Err(AuthError::Unauthenticated)
        ));
    }

    #[tokio::test]
    async fn wrong_audience_or_issuer_is_refused() {
        let mut claims = valid_claims();
        claims["aud"] = serde_json::json!("someone-else");
        let token = sign_es256(&claims, Some("test-key"));
        assert!(authenticator().authenticate(&token).await.is_err());

        let mut claims = valid_claims();
        claims["iss"] = serde_json::json!("https://evil.example");
        let token = sign_es256(&claims, Some("test-key"));
        assert!(authenticator().authenticate(&token).await.is_err());
    }

    /// The test authenticator with browser sign-in configured for the client ID `skills-ui`.
    fn client_id_authenticator() -> OidcAuthenticator {
        let mut auth = authenticator();
        auth.config.client_id = Some("skills-ui".into());
        auth.browser = Some(BrowserLogin {
            issuer: ISSUER.into(),
            client_id: "skills-ui".into(),
            authorization_endpoint: "https://issuer.example/authorize".into(),
            token_endpoint: "https://issuer.example/token".into(),
            audience: AUDIENCE.into(),
            scope: "openid offline_access".into(),
        });
        auth
    }

    #[tokio::test]
    async fn client_id_audience_is_accepted() {
        // Authentik sets aud to the client ID, since it doesn't implement RFC 8707 resources.
        let mut claims = valid_claims();
        claims["aud"] = serde_json::json!("skills-ui");
        let token = sign_es256(&claims, Some("test-key"));
        let verified = client_id_authenticator()
            .verify(&token)
            .await
            .expect("client-ID audience accepted");
        assert_eq!(verified.principal.name, "oidc:alice");
        assert!(client_id_authenticator().authenticate(&token).await.is_ok());
    }

    #[tokio::test]
    async fn unrelated_audience_is_refused() {
        let mut claims = valid_claims();
        claims["aud"] = serde_json::json!("someone-else");
        let token = sign_es256(&claims, Some("test-key"));
        assert!(client_id_authenticator().verify(&token).await.is_err());
        assert!(client_id_authenticator().verify(&token).await.is_err());
    }

    #[tokio::test]
    async fn token_missing_subject_is_refused() {
        let mut claims = valid_claims();
        claims.as_object_mut().unwrap().remove("sub");
        let token = sign_es256(&claims, Some("test-key"));
        assert!(authenticator().authenticate(&token).await.is_err());
    }

    #[tokio::test]
    async fn token_signed_with_an_unknown_key_is_refused() {
        // Signed with the right key, but under a `kid` the provider does not publish.
        let token = sign_es256(&valid_claims(), Some("other-key"));
        assert!(matches!(
            authenticator().authenticate(&token).await,
            Err(AuthError::Unauthenticated)
        ));
    }

    #[tokio::test]
    async fn hs256_token_is_refused_even_when_signed_with_the_public_key() {
        // Algorithm confusion: the attacker signs with HMAC using the public key as the secret.
        let mut header = Header::new(Algorithm::HS256);
        header.kid = Some("test-key".into());
        let key = EncodingKey::from_secret(TEST_X.as_bytes()).unwrap();
        let token = encode(&header, &valid_claims(), &key).unwrap();
        assert!(matches!(
            authenticator().authenticate(&token).await,
            Err(AuthError::Unauthenticated)
        ));
    }
}
