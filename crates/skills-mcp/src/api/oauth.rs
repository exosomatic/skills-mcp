//! OAuth authorization-server endpoints for MCP clients. The upstream OIDC provider authenticates
//! the user; skills-mcp brokers authorization codes and refresh grants for CIMD clients.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use std::{collections::HashSet, io};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use serde::{Deserialize, Serialize};
use skills_auth::oidc::{OidcAuthenticator, TokenSet, pkce_challenge};
use skills_auth::secrets::Sealer;
use skills_core::auth::{LoginRequest, SessionStore, hash_key};
use skills_core::{AuthError, Authenticator, BoxError, Principal};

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

#[derive(Debug, Serialize, Deserialize)]
struct ScopedAccessToken {
    provider_token: String,
    scope: Vec<String>,
    expires_at: i64,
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

    fn issue_access_token(
        &self,
        provider_token: &str,
        scope: &str,
        expires_at: i64,
    ) -> Result<String, String> {
        let payload = ScopedAccessToken {
            provider_token: provider_token.to_string(),
            scope: scope.split_whitespace().map(str::to_string).collect(),
            expires_at,
        };
        let sealed = seal(self.sealer.as_ref(), &payload, "oauth-access")?;
        Ok(format!("sm_{sealed}"))
    }
}

#[async_trait::async_trait]
impl Authenticator for OAuthProxy {
    async fn authenticate(&self, bearer: &str) -> Result<Principal, AuthError> {
        let Some(sealed) = bearer.strip_prefix("sm_") else {
            return Err(AuthError::Unauthenticated);
        };
        let payload: ScopedAccessToken = open(self.sealer.as_ref(), sealed, "oauth-access")
            .map_err(|_| AuthError::Unauthenticated)?;
        if payload.expires_at <= now() {
            return Err(AuthError::Unauthenticated);
        }
        let verified = self.oidc.verify(&payload.provider_token).await?;
        Ok(self
            .oidc
            .restrict_principal_scopes(&verified.principal, &payload.scope))
    }
}

fn seal<T: Serialize>(sealer: &Sealer, value: &T, purpose: &str) -> Result<String, String> {
    sealer.seal(
        &serde_json::to_string(value).map_err(|e| e.to_string())?,
        purpose,
    )
}

fn open<T: for<'de> Deserialize<'de>>(
    sealer: &Sealer,
    value: &str,
    purpose: &str,
) -> Result<T, String> {
    serde_json::from_str(&sealer.open(value, purpose)?).map_err(|e| e.to_string())
}

/// Stores a typed, encrypted, single-use value in the existing expiring login-request store.
async fn store_one_time<T: Serialize>(
    store: &dyn SessionStore,
    sealer: &Sealer,
    id: &str,
    value: &T,
    expires_at: i64,
    purpose: &str,
) -> Result<(), BoxError> {
    let id_hash = hash_key(id);
    let sealed = seal(sealer, value, &format!("{purpose}:{id_hash}")).map_err(io::Error::other)?;
    store.purge_expired_sessions(now()).await?;
    store
        .create_login_request(
            &id_hash,
            &LoginRequest {
                verifier: sealed,
                next: String::new(),
            },
            expires_at,
        )
        .await
}

/// Takes and decrypts a typed, single-use value from the login-request store.
async fn take_one_time<T: for<'de> Deserialize<'de>>(
    store: &dyn SessionStore,
    sealer: &Sealer,
    id: &str,
    purpose: &str,
) -> Result<Option<T>, BoxError> {
    let id_hash = hash_key(id);
    let Some(row) = store.take_login_request(&id_hash, now()).await? else {
        return Ok(None);
    };
    let value =
        open(sealer, &row.verifier, &format!("{purpose}:{id_hash}")).map_err(io::Error::other)?;
    Ok(Some(value))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/oauth/authorize", get(authorize).post(authorize_consent))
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
        scopes_supported: vec![proxy.oidc.read_scope_name().to_string()],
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
    #[serde(default)]
    client_name: Option<String>,
    redirect_uris: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ClientAuthorization {
    client_id: String,
    redirect_uri: String,
    client_state: String,
    resource: String,
    scope: String,
    challenge: String,
    provider_verifier: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct PendingConsent {
    client: ClientAuthorization,
    client_name: String,
    csrf: String,
    scope_choices: Vec<String>,
}

#[derive(Debug)]
struct ConsentForm {
    request_id: String,
    csrf: String,
    decision: String,
    scope: Vec<String>,
}

fn parse_consent_form(body: &[u8]) -> Option<ConsentForm> {
    let query = std::str::from_utf8(body).ok()?;
    let mut url = reqwest::Url::parse("http://localhost").ok()?;
    url.set_query(Some(query));
    let mut request_id = None;
    let mut csrf = None;
    let mut decision = None;
    let mut scope = Vec::new();
    for (key, value) in url.query_pairs() {
        let value = value.into_owned();
        match key.as_ref() {
            "request_id" if request_id.is_none() => request_id = Some(value),
            "csrf" if csrf.is_none() => csrf = Some(value),
            "decision" if decision.is_none() => decision = Some(value),
            "scope" if !scope.contains(&value) => scope.push(value),
            "request_id" | "csrf" | "decision" | "scope" => return None,
            _ => return None,
        }
    }
    Some(ConsentForm {
        request_id: request_id?,
        csrf: csrf?,
        decision: decision?,
        scope,
    })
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
        .map_err(|_| format!("could not resolve CIMD host {host}; check DNS and egress policy"))?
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
        .map_err(|_| {
            format!(
                "could not fetch CIMD document from {host}; check HTTPS egress and that the URL is reachable without redirects"
            )
        })?;
    if !response.status().is_success() {
        return Err(format!(
            "CIMD metadata URL returned HTTP {}",
            response.status()
        ));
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
    parse_client_document(client_id, &bytes)
}

fn parse_client_document(client_id: &str, bytes: &[u8]) -> Result<ClientDocument, String> {
    let doc: ClientDocument =
        serde_json::from_slice(bytes).map_err(|_| "CIMD document is invalid")?;
    if doc.client_id != client_id || doc.redirect_uris.is_empty() {
        return Err("CIMD client_id does not match its URL or has no redirect_uris".into());
    }
    Ok(doc)
}

fn redirect_uri_allowed(doc: &ClientDocument, redirect_uri: &str) -> bool {
    let Ok(requested) = reqwest::Url::parse(redirect_uri) else {
        return false;
    };
    if requested.fragment().is_some() {
        return false;
    }
    doc.redirect_uris.iter().any(|registered| {
        if registered == redirect_uri {
            return true;
        }
        let Ok(registered) = reqwest::Url::parse(registered) else {
            return false;
        };
        loopback_redirect_matches(&registered, &requested)
    })
}

/// RFC 8252 permits a native app to choose a different port on a loopback IP for each login.
/// Keep every other redirect component fixed, and only allow that exception for literal loopback
/// IP addresses over plain HTTP.
fn loopback_redirect_matches(registered: &reqwest::Url, requested: &reqwest::Url) -> bool {
    let loopback_ip = |url: &reqwest::Url| {
        url.host_str()
            .map(|host| {
                host.strip_prefix('[')
                    .and_then(|host| host.strip_suffix(']'))
                    .unwrap_or(host)
            })
            .and_then(|host| host.parse::<std::net::IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback())
    };
    registered.scheme() == "http"
        && requested.scheme() == "http"
        && registered.port().is_none()
        && requested.port().is_some()
        && loopback_ip(registered)
        && loopback_ip(requested)
        && registered.host_str() == requested.host_str()
        && registered.username().is_empty()
        && requested.username().is_empty()
        && registered.password().is_none()
        && requested.password().is_none()
        && registered.path() == requested.path()
        && registered.query() == requested.query()
        && registered.fragment().is_none()
        && requested.fragment().is_none()
}

fn scopes(text: &str) -> HashSet<&str> {
    text.split_whitespace().collect()
}

fn requested_mcp_scopes(requested: &str, allowed: &[&str]) -> Option<String> {
    let requested = scopes(requested);
    let offered = allowed
        .iter()
        .copied()
        .filter(|scope| requested.contains(scope))
        .collect::<Vec<_>>();
    (!offered.is_empty()).then(|| offered.join(" "))
}

fn select_scopes(requested: &str, selected: &[String]) -> Option<String> {
    let requested = scopes(requested);
    let selected: HashSet<&str> = selected.iter().map(String::as_str).collect();
    if selected.is_empty() || !selected.is_subset(&requested) {
        return None;
    }
    Some(
        requested
            .iter()
            .copied()
            .filter(|scope| selected.contains(scope))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn scope_title(_scope: &str) -> (&'static str, &'static str) {
    ("Read skills", "Browse and fetch skills.")
}

fn consent_page(request_id: &str, pending: &PendingConsent) -> String {
    let rows = pending
        .scope_choices
        .iter()
        .map(String::as_str)
        .enumerate()
        .map(|(index, scope)| {
            let (title, description) = scope_title(scope);
            let checked = if index == 0 {
                " checked"
            } else {
                ""
            };
            format!(
                "<label class=\"permission\"><input type=\"checkbox\" name=\"scope\" value=\"{}\"{}><span><strong>{}</strong><small>{}</small></span></label>",
                escape_html(scope),
                checked,
                escape_html(title),
                escape_html(description)
            )
        })
        .collect::<String>();
    let client_name = escape_html(&pending.client_name);
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>Allow access to skills-mcp</title><style>body{{font:16px system-ui,sans-serif;background:#f4f4f5;color:#18181b;margin:0;min-height:100vh;display:grid;place-items:center}}main{{background:white;border:1px solid #e4e4e7;border-radius:16px;padding:28px;max-width:480px;width:calc(100% - 40px);box-sizing:border-box}}h1{{font-size:1.45rem;margin:0 0 8px}}p{{color:#52525b;line-height:1.5}}.permission{{display:flex;gap:12px;padding:14px 0;border-top:1px solid #e4e4e7;cursor:pointer}}input{{width:18px;height:18px;margin-top:2px;accent-color:#6d28d9}}small{{display:block;color:#52525b;margin-top:3px}}footer{{display:flex;justify-content:flex-end;gap:10px;margin-top:20px}}button{{font:inherit;border:1px solid #d4d4d8;border-radius:8px;padding:9px 14px;background:white;cursor:pointer}}button[type=submit]{{background:#6d28d9;color:white;border-color:#6d28d9}}</style></head><body><main><h1>Allow access to skills-mcp?</h1><p><strong>{client_name}</strong> is requesting permission to use your skills-mcp account. Choose what it can do.</p><form method=\"post\" action=\"/oauth/authorize\"><input type=\"hidden\" name=\"request_id\" value=\"{}\"><input type=\"hidden\" name=\"csrf\" value=\"{}\">{rows}<footer><button type=\"submit\" name=\"decision\" value=\"deny\">Cancel</button><button type=\"submit\" name=\"decision\" value=\"allow\">Continue</button></footer></form></main></body></html>",
        escape_html(request_id),
        escape_html(&pending.csrf),
    )
}

fn effective_scopes(consented: &str, granted: &[String]) -> String {
    let granted: HashSet<&str> = granted.iter().map(String::as_str).collect();
    consented
        .split_whitespace()
        .filter(|scope| granted.contains(scope))
        .collect::<Vec<_>>()
        .join(" ")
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
    let doc = client_document(&q.client_id).await.map_err(|reason| {
        (
            StatusCode::BAD_REQUEST,
            format!("invalid CIMD client: {reason}"),
        )
            .into_response()
    })?;
    if !redirect_uri_allowed(&doc, &q.redirect_uri) {
        return Err((
            StatusCode::BAD_REQUEST,
            "redirect_uri is not registered by the CIMD client",
        )
            .into_response());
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
    if proxy.oidc.browser_login().is_none() {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    let allowed_scopes = [proxy.oidc.read_scope_name()];
    let requested = q.scope.unwrap_or_else(|| {
        allowed_scopes
            .first()
            .copied()
            .unwrap_or_default()
            .to_string()
    });
    let Some(offered_scopes) = requested_mcp_scopes(&requested, &allowed_scopes) else {
        return Err((StatusCode::BAD_REQUEST, "unsupported scope").into_response());
    };
    let scope_choices = offered_scopes
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let authorization = ClientAuthorization {
        client_id: q.client_id,
        redirect_uri: q.redirect_uri,
        client_state: q.state,
        resource,
        scope: offered_scopes,
        challenge: q.code_challenge,
        provider_verifier: String::new(),
    };
    let pending = PendingConsent {
        client: authorization,
        client_name: doc.client_name.unwrap_or_else(|| "An MCP client".into()),
        csrf: random_secret(),
        scope_choices,
    };
    let request_id = random_secret();
    store_one_time(
        proxy.store.as_ref(),
        proxy.sealer.as_ref(),
        &request_id,
        &pending,
        now() + CODE_TTL,
        "oauth-consent",
    )
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(consent_page(&request_id, &pending)),
    )
        .into_response())
}

async fn authorize_consent(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Response, Response> {
    let proxy = state
        .oauth_proxy
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    let form = parse_consent_form(&body)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "invalid consent form").into_response())?;
    let mut pending: PendingConsent = take_one_time(
        proxy.store.as_ref(),
        proxy.sealer.as_ref(),
        &form.request_id,
        "oauth-consent",
    )
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?
    .ok_or_else(|| StatusCode::BAD_REQUEST.into_response())?;
    if !constant_time_eq(form.csrf.as_bytes(), pending.csrf.as_bytes()) {
        return Err(StatusCode::BAD_REQUEST.into_response());
    }
    if form.decision != "allow" {
        return Ok(authorization_denied(&pending.client));
    }
    let Some(selected) = select_scopes(&pending.scope_choices.join(" "), &form.scope) else {
        return Err((
            StatusCode::BAD_REQUEST,
            "select at least one requested permission",
        )
            .into_response());
    };
    pending.client.scope = selected;
    provider_login(&proxy, pending.client).await
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}

fn authorization_denied(client: &ClientAuthorization) -> Response {
    let Ok(mut redirect) = reqwest::Url::parse(&client.redirect_uri) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    redirect
        .query_pairs_mut()
        .append_pair("error", "access_denied")
        .append_pair("state", &client.client_state);
    (
        [(header::CACHE_CONTROL, "no-store")],
        Redirect::to(redirect.as_str()),
    )
        .into_response()
}

async fn provider_login(
    proxy: &OAuthProxy,
    mut client: ClientAuthorization,
) -> Result<Response, Response> {
    let browser = proxy
        .oidc
        .browser_login()
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    let challenge_verifier = random_secret();
    client.provider_verifier = challenge_verifier.clone();
    let state_value = random_secret();
    store_one_time(
        proxy.store.as_ref(),
        proxy.sealer.as_ref(),
        &state_value,
        &client,
        now() + CODE_TTL,
        "oauth-state",
    )
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    let mut url = reqwest::Url::parse(&browser.authorization_endpoint)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &browser.client_id)
        .append_pair("redirect_uri", &proxy.callback_url())
        .append_pair("scope", &format!("openid offline_access {}", client.scope))
        .append_pair("state", &state_value)
        .append_pair("code_challenge", &pkce_challenge(&challenge_verifier))
        .append_pair("code_challenge_method", "S256")
        .append_pair("resource", &client.resource)
        .append_pair("audience", &client.resource);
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
    let mut client: ClientAuthorization = take_one_time(
        proxy.store.as_ref(),
        proxy.sealer.as_ref(),
        &state_value,
        "oauth-state",
    )
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?
    .ok_or_else(|| StatusCode::BAD_REQUEST.into_response())?;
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
    let effective = effective_scopes(&client.scope, &granted);
    if effective.is_empty() {
        return Err((
            StatusCode::UNAUTHORIZED,
            "provider token does not grant a consented MCP permission",
        )
            .into_response());
    }
    // Preserve the user's consent even when the provider token carries additional permissions.
    client.scope = effective;
    if tokens.refresh_token.is_none() {
        return Err((
            StatusCode::UNAUTHORIZED,
            "provider did not issue a refresh token",
        )
            .into_response());
    }
    let code = random_secret();
    let payload = AuthorizationCode { client, tokens };
    store_one_time(
        proxy.store.as_ref(),
        proxy.sealer.as_ref(),
        &code,
        &payload,
        now() + CODE_TTL,
        "oauth-code",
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
    let (tokens, verified, scope, resource, fallback_refresh) = match q.grant_type.as_str() {
        "authorization_code" => {
            let code = q.code.ok_or_else(|| token_error("invalid_grant"))?;
            let payload: AuthorizationCode = take_one_time(
                proxy.store.as_ref(),
                proxy.sealer.as_ref(),
                &code,
                "oauth-code",
            )
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?
            .ok_or_else(|| token_error("invalid_grant"))?;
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
            if pkce_challenge(&verifier) != payload.client.challenge {
                return Err(token_error("invalid_grant"));
            }
            let verified = proxy
                .oidc
                .verify(&payload.tokens.access_token)
                .await
                .map_err(|_| token_error("invalid_grant"))?;
            let refresh = payload
                .tokens
                .refresh_token
                .clone()
                .ok_or_else(|| token_error("invalid_grant"))?;
            (
                payload.tokens,
                verified,
                payload.client.scope,
                payload.client.resource,
                refresh,
            )
        }
        "refresh_token" => {
            let refresh = q
                .refresh_token
                .ok_or_else(|| token_error("invalid_grant"))?;
            let wrapped: WrappedRefresh = open(proxy.sealer.as_ref(), &refresh, "oauth-refresh")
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
            let scope = effective_scopes(&wrapped.scope, &granted);
            if scope.is_empty() {
                return Err(token_error("invalid_grant"));
            }
            let new_refresh = tokens.refresh_token.clone().unwrap_or(wrapped.token);
            (tokens, verified, scope, wrapped.resource, new_refresh)
        }
        _ => return Err(token_error("unsupported_grant_type")),
    };
    let wrapped = WrappedRefresh {
        client_id: q.client_id,
        token: fallback_refresh,
        scope: scope.clone(),
        resource,
    };
    let refresh_token = seal(proxy.sealer.as_ref(), &wrapped, "oauth-refresh")
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    let expires_in = verified.expires_at.saturating_sub(now());
    let access_token = proxy
        .issue_access_token(&tokens.access_token, &scope, verified.expires_at)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::PRAGMA, "no-cache"),
        ],
        Json(TokenResponse {
            access_token,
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
#[cfg(test)]
mod tests {
    use super::*;
    use skills_core::auth::{NewSession, SessionRow};
    use std::sync::Mutex;

    const CIMD_URL: &str = "https://client.example/metadata.json";
    const ENCRYPTION_KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";

    #[derive(Default)]
    struct TestStore(Mutex<std::collections::HashMap<String, (LoginRequest, i64)>>);

    #[async_trait::async_trait]
    impl SessionStore for TestStore {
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
            _: &[skills_core::Scope],
        ) -> Result<(), BoxError> {
            Ok(())
        }

        async fn delete_session(&self, _: &str) -> Result<(), BoxError> {
            Ok(())
        }

        async fn create_login_request(
            &self,
            id_hash: &str,
            request: &LoginRequest,
            expires_at: i64,
        ) -> Result<(), BoxError> {
            self.0
                .lock()
                .map_err(|error| io::Error::other(error.to_string()))?
                .insert(id_hash.to_string(), (request.clone(), expires_at));
            Ok(())
        }

        async fn take_login_request(
            &self,
            id_hash: &str,
            at: i64,
        ) -> Result<Option<LoginRequest>, BoxError> {
            let row = self
                .0
                .lock()
                .map_err(|error| io::Error::other(error.to_string()))?
                .remove(id_hash);
            Ok(row.and_then(|(request, expires_at)| (expires_at > at).then_some(request)))
        }

        async fn purge_expired_sessions(&self, at: i64) -> Result<usize, BoxError> {
            let mut rows = self
                .0
                .lock()
                .map_err(|error| io::Error::other(error.to_string()))?;
            let before = rows.len();
            rows.retain(|_, (_, expires_at)| *expires_at > at);
            Ok(before - rows.len())
        }
    }

    #[test]
    fn cimd_document_must_match_its_url_and_list_redirects() {
        let valid = br#"{"client_id":"https://client.example/metadata.json","redirect_uris":["http://127.0.0.1:1234/fixed","http://127.0.0.1/callback","http://[::1]/callback-v6"]}"#;
        let doc = parse_client_document(CIMD_URL, valid).unwrap();
        assert!(redirect_uri_allowed(&doc, "http://127.0.0.1:1234/fixed"));
        assert!(redirect_uri_allowed(&doc, "http://127.0.0.1:9999/callback"));
        assert!(redirect_uri_allowed(&doc, "http://[::1]:41393/callback-v6"));
        assert!(!redirect_uri_allowed(&doc, "http://127.0.0.1:9999/other"));
        assert!(!redirect_uri_allowed(
            &doc,
            "http://192.168.1.1:9999/callback"
        ));
        assert!(!redirect_uri_allowed(
            &doc,
            "http://127.0.0.1:9999/callback#fragment"
        ));

        let mismatched = br#"{"client_id":"https://other.example/client.json","redirect_uris":["https://client.example/callback"]}"#;
        assert!(parse_client_document(CIMD_URL, mismatched).is_err());
        let no_redirect =
            br#"{"client_id":"https://client.example/metadata.json","redirect_uris":[]}"#;
        assert!(parse_client_document(CIMD_URL, no_redirect).is_err());
    }

    #[test]
    fn cimd_hosts_must_be_public_addresses() {
        for address in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.10.20",
            "192.0.2.1",
            "100.64.0.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "2001:db8::1",
            "::ffff:10.0.0.1",
        ] {
            let ip = address.parse().unwrap();
            assert!(!is_public_ip(ip), "{address} must be refused");
        }
        for address in ["8.8.8.8", "2606:4700:4700::1111"] {
            let ip = address.parse().unwrap();
            assert!(is_public_ip(ip), "{address} should be accepted");
        }
    }

    #[test]
    fn scopes_are_checked_as_sets() {
        let allowed = ["skills:read"];
        assert_eq!(
            requested_mcp_scopes("skills:read skills:write", &allowed),
            Some("skills:read".into())
        );
        assert_eq!(requested_mcp_scopes("  ", &allowed), None);
        assert_eq!(requested_mcp_scopes("skills:write", &allowed), None);
        assert_eq!(requested_mcp_scopes("skills:admin", &allowed), None);

        let granted = vec!["skills:read".to_string(), "skills:write".to_string()];
        assert_eq!(effective_scopes("skills:read", &granted), "skills:read");
        assert_eq!(effective_scopes("skills:read", &[]), "");
        assert_eq!(
            effective_scopes("skills:read", &["skills:write".into()]),
            ""
        );

        assert_eq!(
            select_scopes("skills:read skills:write", &["skills:read".into()]),
            Some("skills:read".into())
        );
        assert_eq!(
            select_scopes("skills:read skills:write", &["skills:write".into()]),
            Some("skills:write".into())
        );
        assert_eq!(select_scopes("skills:read", &[]), None);
        assert_eq!(select_scopes("skills:read", &["skills:write".into()]), None);
    }

    #[test]
    fn consent_screen_defaults_to_read_only_and_escapes_client_name() {
        let pending = PendingConsent {
            client: ClientAuthorization {
                client_id: CIMD_URL.into(),
                redirect_uri: "http://127.0.0.1:1234/callback".into(),
                client_state: "state".into(),
                resource: "http://localhost:8080/mcp".into(),
                scope: "skills:read".into(),
                challenge: "challenge".into(),
                provider_verifier: String::new(),
            },
            client_name: "<script>alert(1)</script>".into(),
            csrf: "secret".into(),
            scope_choices: vec!["skills:read".into()],
        };
        let html = consent_page("one-time", &pending);
        assert!(html.contains("value=\"skills:read\" checked"));
        assert!(!html.contains("skills:write"));
        assert!(!html.contains("skills:admin"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!html.contains("<script>alert(1)</script>"));
    }

    #[test]
    fn consent_form_parses_repeated_scopes_and_rejects_duplicate_controls() {
        let form = parse_consent_form(
            b"request_id=id&csrf=token&decision=allow&scope=skills%3Aread&scope=skills%3Awrite",
        )
        .unwrap();
        assert_eq!(form.request_id, "id");
        assert_eq!(form.csrf, "token");
        assert_eq!(form.decision, "allow");
        assert_eq!(form.scope, ["skills:read", "skills:write"]);
        assert!(
            parse_consent_form(
                b"request_id=first&request_id=second&csrf=token&decision=allow&scope=skills%3Aread"
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn one_time_records_are_encrypted_and_single_use() {
        let store = TestStore::default();
        let sealer = Sealer::from_base64(ENCRYPTION_KEY).unwrap();
        let record = ClientAuthorization {
            client_id: CIMD_URL.into(),
            redirect_uri: "http://127.0.0.1:1234/callback".into(),
            client_state: "client-state".into(),
            resource: "https://skills.example/mcp".into(),
            scope: "skills:read".into(),
            challenge: "challenge".into(),
            provider_verifier: "verifier".into(),
        };

        store_one_time(
            &store,
            &sealer,
            "single-use-id",
            &record,
            now() + CODE_TTL,
            "test-record",
        )
        .await
        .unwrap();
        let stored = store
            .0
            .lock()
            .unwrap()
            .get(&hash_key("single-use-id"))
            .unwrap()
            .0
            .verifier
            .clone();
        assert!(!stored.contains("client-state"));

        let taken: Option<ClientAuthorization> =
            take_one_time(&store, &sealer, "single-use-id", "test-record")
                .await
                .unwrap();
        assert_eq!(taken, Some(record));
        let repeated: Option<ClientAuthorization> =
            take_one_time(&store, &sealer, "single-use-id", "test-record")
                .await
                .unwrap();
        assert_eq!(repeated, None);
    }
}
