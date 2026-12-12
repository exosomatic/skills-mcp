//! OAuth authorization-server endpoints for MCP clients. The upstream OIDC provider authenticates
//! the user; skills-mcp brokers authorization codes and refresh grants for CIMD clients.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use skills_auth::oidc::{OidcAuthenticator, TokenSet};
use skills_auth::secrets::Sealer;
use skills_core::auth::{LoginRequest, SessionStore, hash_key};

use super::AppState;

const CODE_TTL: i64 = 300;
const MAX_CLIENT_DOCUMENT_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub struct OAuthProxy {
    store: Arc<dyn SessionStore>,
    oidc: Arc<OidcAuthenticator>,
    sealer: Arc<Sealer>,
    issuer: String,
}

impl OAuthProxy {
    pub fn new(
        store: Arc<dyn SessionStore>,
        oidc: Arc<OidcAuthenticator>,
        sealer: Sealer,
        issuer: String,
    ) -> Self {
        Self {
            store,
            oidc,
            sealer: Arc::new(sealer),
            issuer,
        }
    }

    fn callback_url(&self) -> String {
        format!("{}/oauth/callback", self.issuer)
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    fn seal<T: Serialize>(&self, value: &T, purpose: &str) -> Result<String, String> {
        self.sealer.seal(
            &serde_json::to_string(value).map_err(|e| e.to_string())?,
            purpose,
        )
    }

    fn open<T: for<'de> Deserialize<'de>>(&self, value: &str, purpose: &str) -> Result<T, String> {
        serde_json::from_str(&self.sealer.open(value, purpose)?).map_err(|e| e.to_string())
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/oauth/authorize", get(authorize))
        .route("/oauth/callback", get(callback))
        .route("/oauth/token", post(token))
        .layer(DefaultBodyLimit::max(64 * 1024))
}

#[derive(Serialize)]
struct ServerMetadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    response_types_supported: [&'static str; 1],
    grant_types_supported: [&'static str; 2],
    code_challenge_methods_supported: [&'static str; 1],
    token_endpoint_auth_methods_supported: [&'static str; 1],
    scopes_supported: Vec<String>,
    client_id_metadata_document_supported: bool,
}

async fn metadata(State(state): State<AppState>) -> Response {
    let Some(proxy) = state.oauth_proxy else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let doc = ServerMetadata {
        issuer: proxy.issuer.clone(),
        authorization_endpoint: format!("{}/oauth/authorize", proxy.issuer),
        token_endpoint: format!("{}/oauth/token", proxy.issuer),
        response_types_supported: ["code"],
        grant_types_supported: ["authorization_code", "refresh_token"],
        code_challenge_methods_supported: ["S256"],
        token_endpoint_auth_methods_supported: ["none"],
        scopes_supported: proxy
            .oidc
            .browser_login()
            .map(|browser| {
                browser
                    .scope
                    .split_whitespace()
                    .filter(|scope| *scope != "openid" && *scope != "offline_access")
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        client_id_metadata_document_supported: true,
    };
    ([(header::CACHE_CONTROL, "no-cache")], Json(doc)).into_response()
}

#[derive(Debug, Deserialize)]
struct AuthorizeQuery {
    response_type: String,
    client_id: String,
    redirect_uri: String,
    scope: Option<String>,
    state: String,
    resource: Option<String>,
    code_challenge: String,
    code_challenge_method: String,
}

#[derive(Debug, Deserialize)]
struct ClientDocument {
    client_id: String,
    redirect_uris: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClientAuthorization {
    client_id: String,
    redirect_uri: String,
    client_state: String,
    resource: String,
    scope: String,
    challenge: String,
    provider_verifier: String,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

async fn client_document(client_id: &str) -> Result<ClientDocument, String> {
    let url = reqwest::Url::parse(client_id).map_err(|_| "client_id must be a CIMD HTTPS URL")?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || url.username() != ""
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("client_id must be a public HTTPS CIMD URL".into());
    }
    let host = url.host_str().ok_or("CIMD URL has no host")?.to_string();
    let port = url.port_or_known_default().ok_or("CIMD URL has no port")?;
    let addresses: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|_| "could not resolve CIMD host")?
        .collect();
    if addresses.is_empty() || addresses.iter().any(|addr| !is_public_ip(addr.ip())) {
        return Err("CIMD host must resolve only to public IP addresses".into());
    }
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(&host, &addresses)
        .build()
        .map_err(|_| "could not prepare CIMD request")?;
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|_| "could not fetch CIMD document")?;
    if !response.status().is_success() {
        return Err("CIMD document was not found".into());
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_CLIENT_DOCUMENT_BYTES as u64)
    {
        return Err("CIMD document is too large".into());
    }
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "could not read CIMD document")?
    {
        if bytes.len() + chunk.len() > MAX_CLIENT_DOCUMENT_BYTES {
            return Err("CIMD document is too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let doc: ClientDocument =
        serde_json::from_slice(&bytes).map_err(|_| "CIMD document is invalid")?;
    if doc.client_id != client_id || doc.redirect_uris.is_empty() {
        return Err("CIMD client_id does not match its URL or has no redirect_uris".into());
    }
    Ok(doc)
}

fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            let octets = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_unspecified()
                || ip.is_multicast()
                || octets[0] == 0
                || octets[0] == 100 && (octets[1] & 0b1100_0000) == 0b0100_0000
                || octets[0] == 192 && octets[1] == 0 && octets[2] == 0
                || octets[0] == 192 && octets[1] == 0 && octets[2] == 2
                || octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
                || octets[0] == 198 && octets[1] == 51 && octets[2] == 100
                || octets[0] == 203 && octets[1] == 0 && octets[2] == 113
                || octets[0] >= 240)
        }
        std::net::IpAddr::V6(ip) => {
            let segments = ip.segments();
            let is_global_unicast = segments[0] & 0xe000 == 0x2000;
            let is_unique_local = (segments[0] & 0xfe00) == 0xfc00;
            let is_link_local = (segments[0] & 0xffc0) == 0xfe80;
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || !is_global_unicast
                || is_unique_local
                || is_link_local
                || segments[0] == 0xfec0
                || segments[0] == 0x2001 && segments[1] == 0x0db8
                || segments[0] == 0x2001 && segments[1] <= 0x01ff
                || segments[0] == 0x2002
                || segments[0] == 0x3fff && (segments[1] & 0xf000) == 0
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|v4| !is_public_ip(v4.into())))
        }
    }
}

async fn authorize(
    State(state): State<AppState>,
    Query(q): Query<AuthorizeQuery>,
) -> Result<Response, Response> {
    let proxy = state
        .oauth_proxy
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    if q.response_type != "code"
        || q.state.is_empty()
        || q.code_challenge_method != "S256"
        || q.code_challenge.is_empty()
    {
        return Err((StatusCode::BAD_REQUEST, "unsupported authorization request").into_response());
    }
    let doc = client_document(&q.client_id)
        .await
        .map_err(|_| (StatusCode::BAD_REQUEST, "invalid CIMD client").into_response())?;
    if !doc.redirect_uris.iter().any(|u| u == &q.redirect_uri) {
        return Err((
            StatusCode::BAD_REQUEST,
            "redirect_uri is not registered by the CIMD client",
        )
            .into_response());
    }
    if reqwest::Url::parse(&q.redirect_uri)
        .ok()
        .is_none_or(|uri| uri.fragment().is_some())
    {
        return Err((StatusCode::BAD_REQUEST, "invalid redirect_uri").into_response());
    }
    let resource = q.resource.unwrap_or_else(|| {
        state
            .protected_resource
            .as_ref()
            .map(|r| r.resource.clone())
            .unwrap_or_default()
    });
    if state
        .protected_resource
        .as_ref()
        .is_none_or(|r| r.resource != resource)
    {
        return Err((StatusCode::BAD_REQUEST, "invalid resource").into_response());
    }
    let requested = q.scope.unwrap_or_else(|| "skills:read".into());
    let browser = proxy
        .oidc
        .browser_login()
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    let allowed_scopes: Vec<&str> = browser
        .scope
        .split_whitespace()
        .filter(|s| *s != "openid" && *s != "offline_access")
        .collect();
    if requested.trim().is_empty()
        || requested
            .split_whitespace()
            .any(|s| !allowed_scopes.contains(&s))
    {
        return Err((StatusCode::BAD_REQUEST, "unsupported scope").into_response());
    }
    let challenge_verifier = random_secret();
    let state_value = random_secret();
    let state_hash = hash_key(&state_value);
    let authorization = ClientAuthorization {
        client_id: q.client_id,
        redirect_uri: q.redirect_uri,
        client_state: q.state,
        resource,
        scope: requested.clone(),
        challenge: q.code_challenge,
        provider_verifier: challenge_verifier.clone(),
    };
    let sealed = proxy
        .seal(&authorization, &format!("oauth-state:{state_hash}"))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    proxy
        .store
        .purge_expired_sessions(now())
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    proxy
        .store
        .create_login_request(
            &state_hash,
            &LoginRequest {
                verifier: sealed,
                next: String::new(),
            },
            now() + CODE_TTL,
        )
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    let mut url = reqwest::Url::parse(&browser.authorization_endpoint)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &browser.client_id)
        .append_pair("redirect_uri", &proxy.callback_url())
        .append_pair("scope", &format!("openid offline_access {requested}"))
        .append_pair("state", &state_value)
        .append_pair("code_challenge", &pkce(&challenge_verifier))
        .append_pair("code_challenge_method", "S256")
        .append_pair("resource", &authorization.resource)
        .append_pair("audience", &authorization.resource);
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Redirect::to(url.as_str()),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

async fn callback(
    State(state): State<AppState>,
    Query(q): Query<CallbackQuery>,
) -> Result<Response, Response> {
    let proxy = state
        .oauth_proxy
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    let Some(state_value) = q.state else {
        return Err(StatusCode::BAD_REQUEST.into_response());
    };
    let state_hash = hash_key(&state_value);
    let request = proxy
        .store
        .take_login_request(&state_hash, now())
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?
        .ok_or_else(|| StatusCode::BAD_REQUEST.into_response())?;
    let client: ClientAuthorization = proxy
        .open(&request.verifier, &format!("oauth-state:{state_hash}"))
        .map_err(|_| StatusCode::BAD_REQUEST.into_response())?;
    if q.error.is_some() {
        let mut redirect = reqwest::Url::parse(&client.redirect_uri)
            .map_err(|_| StatusCode::BAD_REQUEST.into_response())?;
        redirect
            .query_pairs_mut()
            .append_pair("error", "access_denied")
            .append_pair("state", &client.client_state);
        return Ok((
            [(header::CACHE_CONTROL, "no-store")],
            Redirect::to(redirect.as_str()),
        )
            .into_response());
    }
    let Some(provider_code) = q.code else {
        return Err(StatusCode::BAD_REQUEST.into_response());
    };
    let tokens = proxy
        .oidc
        .exchange_code(
            &provider_code,
            &client.provider_verifier,
            &proxy.callback_url(),
        )
        .await
        .map_err(|_| (StatusCode::UNAUTHORIZED, "provider authorization failed").into_response())?;
    let verified =
        proxy.oidc.verify(&tokens.access_token).await.map_err(|_| {
            (StatusCode::UNAUTHORIZED, "provider token was refused").into_response()
        })?;
    let granted = proxy.oidc.granted_scope_names(&verified.principal);
    if granted.iter().any(|scope| {
        !client
            .scope
            .split_whitespace()
            .any(|requested| requested == scope)
    }) || client
        .scope
        .split_whitespace()
        .any(|scope| !granted.iter().any(|granted| granted == scope))
    {
        return Err((
            StatusCode::UNAUTHORIZED,
            "provider granted scopes different from the request",
        )
            .into_response());
    }
    if tokens.refresh_token.is_none() {
        return Err((
            StatusCode::UNAUTHORIZED,
            "provider did not issue a refresh token",
        )
            .into_response());
    }
    let code = random_secret();
    let code_hash = hash_key(&code);
    let payload = AuthorizationCode { client, tokens };
    let sealed = proxy
        .seal(&payload, &format!("oauth-code:{code_hash}"))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    proxy
        .store
        .purge_expired_sessions(now())
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    proxy
        .store
        .create_login_request(
            &code_hash,
            &LoginRequest {
                verifier: sealed,
                next: String::new(),
            },
            now() + CODE_TTL,
        )
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    let mut redirect = reqwest::Url::parse(&payload.client.redirect_uri)
        .map_err(|_| StatusCode::BAD_REQUEST.into_response())?;
    redirect
        .query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("state", &payload.client.client_state);
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Redirect::to(redirect.as_str()),
    )
        .into_response())
}

#[derive(Debug, Serialize, Deserialize)]
struct AuthorizationCode {
    client: ClientAuthorization,
    tokens: TokenSet,
}

#[derive(Debug, Deserialize)]
struct TokenRequest {
    grant_type: String,
    client_id: String,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
    resource: Option<String>,
}

#[derive(Serialize)]
struct TokenResponse {
    access_token: String,
    token_type: &'static str,
    expires_in: i64,
    refresh_token: String,
    scope: String,
}

async fn token(
    State(state): State<AppState>,
    Form(q): Form<TokenRequest>,
) -> Result<Response, Response> {
    let proxy = state
        .oauth_proxy
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    let (tokens, scope, resource, fallback_refresh) = match q.grant_type.as_str() {
        "authorization_code" => {
            let code = q.code.ok_or_else(|| token_error("invalid_grant"))?;
            let hash = hash_key(&code);
            let row = proxy
                .store
                .take_login_request(&hash, now())
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?
                .ok_or_else(|| token_error("invalid_grant"))?;
            let payload: AuthorizationCode = proxy
                .open(&row.verifier, &format!("oauth-code:{hash}"))
                .map_err(|_| token_error("invalid_grant"))?;
            if payload.client.client_id != q.client_id
                || q.redirect_uri.as_deref() != Some(&payload.client.redirect_uri)
                || q.resource
                    .as_deref()
                    .is_some_and(|r| r != payload.client.resource)
            {
                return Err(token_error("invalid_grant"));
            }
            let verifier = q
                .code_verifier
                .ok_or_else(|| token_error("invalid_grant"))?;
            if pkce(&verifier) != payload.client.challenge {
                return Err(token_error("invalid_grant"));
            }
            let refresh = payload
                .tokens
                .refresh_token
                .clone()
                .ok_or_else(|| token_error("invalid_grant"))?;
            (
                payload.tokens,
                payload.client.scope,
                payload.client.resource,
                refresh,
            )
        }
        "refresh_token" => {
            let refresh = q
                .refresh_token
                .ok_or_else(|| token_error("invalid_grant"))?;
            let wrapped: WrappedRefresh = proxy
                .open(&refresh, "oauth-refresh")
                .map_err(|_| token_error("invalid_grant"))?;
            if wrapped.client_id != q.client_id
                || q.resource.as_deref().is_some_and(|r| r != wrapped.resource)
            {
                return Err(token_error("invalid_grant"));
            }
            let tokens = proxy
                .oidc
                .refresh(&wrapped.token)
                .await
                .map_err(|_| token_error("invalid_grant"))?;
            let verified = proxy
                .oidc
                .verify(&tokens.access_token)
                .await
                .map_err(|_| token_error("invalid_grant"))?;
            let granted = proxy.oidc.granted_scope_names(&verified.principal);
            if granted
                .iter()
                .any(|scope| !wrapped.scope.split_whitespace().any(|old| old == scope))
            {
                return Err(token_error("invalid_grant"));
            }
            let new_refresh = tokens.refresh_token.clone().unwrap_or(wrapped.token);
            (tokens, granted.join(" "), wrapped.resource, new_refresh)
        }
        _ => return Err(token_error("unsupported_grant_type")),
    };
    let wrapped = WrappedRefresh {
        client_id: q.client_id,
        token: fallback_refresh,
        scope: scope.clone(),
        resource,
    };
    let refresh_token = proxy
        .seal(&wrapped, "oauth-refresh")
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    let expires_in = proxy
        .oidc
        .verify(&tokens.access_token)
        .await
        .map_err(|_| token_error("invalid_grant"))?
        .expires_at
        .saturating_sub(now());
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::PRAGMA, "no-cache"),
        ],
        Json(TokenResponse {
            access_token: tokens.access_token,
            token_type: "Bearer",
            expires_in,
            refresh_token,
            scope,
        }),
    )
        .into_response())
}

#[derive(Serialize, Deserialize)]
struct WrappedRefresh {
    client_id: String,
    token: String,
    scope: String,
    resource: String,
}

fn token_error(code: &'static str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::PRAGMA, "no-cache"),
        ],
        Json(serde_json::json!({"error": code})),
    )
        .into_response()
}

fn random_secret() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}
fn pkce(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}
