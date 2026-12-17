//! Wiring: turns the options into the store, the identity provider, the browser sessions and the
//! router state. Also checks the settings that must agree with each other.

use std::net::SocketAddr;
use std::sync::Arc;

use rmcp::transport::streamable_http_server::StreamableHttpServerConfig;
use skills_auth::oidc::OidcAuthenticator;
use skills_auth::sessions::Sessions;
use skills_core::auth::Chain;
use skills_core::{Authenticator, BoxError};
use skills_store::blob::{BlobStore, FsBlobs, ResiliencePolicy, ResilientBlobs, S3Blobs, S3Config};
use skills_store::{PgSkillStore, PoolOptions};

use crate::api;
use crate::cli::{ContentBackend, ContentOptions, HttpOptions, OidcOptions};

/// Connects to the identity provider when one is configured. Fails if it cannot be reached.
pub(crate) async fn connect_oidc(
    options: &OidcOptions,
) -> Result<Option<Arc<OidcAuthenticator>>, Box<dyn std::error::Error>> {
    let Some(config) = options.config()? else {
        return Ok(None);
    };
    let issuer = config.issuer.clone();
    let authenticator = OidcAuthenticator::connect(config).await.map_err(boxed)?;
    tracing::info!(%issuer, "accepting JWT access tokens from the identity provider");
    Ok(Some(Arc::new(authenticator)))
}

/// Refuses to serve when no way in is configured: no active API key and no identity provider. Every
/// request would be refused otherwise. The error says how to fix it.
pub(crate) async fn require_credentials(
    store: &PgSkillStore,
    has_identity_provider: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if !has_identity_provider && store.active_api_key_count().await.map_err(boxed)? == 0 {
        return Err(
            "no active API keys and no identity provider, so every request would be \
             refused; create a key with `skills-mcp keys create --name <name> --scope read \
             --scope write`, or set AUTH_OIDC_ISSUER and AUTH_OIDC_AUDIENCE"
                .into(),
        );
    }
    Ok(())
}

/// Connects the store to Postgres and to the configured content storage.
pub(crate) async fn connect_store(
    url: &str,
    content: &ContentOptions,
    pool: PoolOptions,
) -> Result<PgSkillStore, Box<dyn std::error::Error>> {
    let blobs: Arc<dyn BlobStore> = match content.backend {
        ContentBackend::S3 => {
            let s3 = &content.s3;
            let bucket = s3
                .s3_bucket
                .clone()
                .ok_or("S3_BUCKET is not set (use --s3-bucket or the environment)")?;
            let blobs = S3Blobs::new(&S3Config {
                bucket,
                region: s3.s3_region.clone(),
                endpoint: non_empty(s3.s3_endpoint.clone()),
                path_style: s3.s3_path_style,
                request_timeout: std::time::Duration::from_secs(s3.s3_request_timeout_secs),
            })
            .map_err(boxed)?;
            let policy = ResiliencePolicy {
                retries: s3.s3_retries,
                ..ResiliencePolicy::default()
            };
            Arc::new(ResilientBlobs::new(Arc::new(blobs), policy))
        }
        ContentBackend::Filesystem => {
            let dir = content.content_dir.clone().ok_or(
                "CONTENT_DIR is not set (use --content-dir or the environment) \
                 when CONTENT_BACKEND is filesystem",
            )?;
            let blobs = FsBlobs::new(dir).map_err(boxed)?;
            Arc::new(ResilientBlobs::new(
                Arc::new(blobs),
                ResiliencePolicy::default(),
            ))
        }
    };
    Ok(PgSkillStore::connect_with(url, blobs, pool).await?)
}

/// Converts a `Send + Sync` error into the boxed error `run` returns.
pub(crate) fn boxed(e: skills_core::BoxError) -> Box<dyn std::error::Error> {
    e
}

/// Builds the shared state, the MCP transport config and the bind address from the options.
pub(crate) fn http_state(
    store: PgSkillStore,
    opts: HttpOptions,
    jwt: Option<Arc<OidcAuthenticator>>,
    sessions: Option<Arc<Sessions>>,
) -> Result<(api::AppState, StreamableHttpServerConfig, SocketAddr), BoxError> {
    let oauth_proxy = match (
        jwt.as_ref(),
        sessions.as_ref(),
        non_empty(opts.public_url.clone()),
    ) {
        (Some(oidc), Some(_), Some(public)) if oidc.browser_login().is_some() => {
            let encoded = non_empty(opts.encryption_key.clone())
                .ok_or("AUTH_ENCRYPTION_KEY is required for CIMD OAuth")?;
            let issuer = reqwest::Url::parse(&public)?.origin().ascii_serialization();
            Some(Arc::new(api::oauth::OAuthProxy::new(
                Arc::new(store.clone()),
                oidc.clone(),
                skills_auth::secrets::Sealer::from_base64(&encoded)
                    .map_err(std::io::Error::other)?,
                issuer,
            )))
        }
        _ => None,
    };
    let mut protected_resource = jwt.as_ref().map(|j| j.protected_resource()).transpose()?;
    if let (Some(resource), Some(proxy)) = (protected_resource.as_mut(), oauth_proxy.as_ref()) {
        resource.authorization_servers = vec![proxy.issuer().to_string()];
    }
    let hosts = clean_hosts(&opts.allowed_hosts);
    let mcp_config = mcp_config(opts.bind, &hosts);
    let jwt: Option<Arc<dyn Authenticator>> = jwt.map(|j| j as Arc<dyn Authenticator>);
    let keys: Arc<dyn Authenticator> = Arc::new(store.clone());
    let oauth_authenticator = oauth_proxy
        .as_ref()
        .map(|proxy| proxy.clone() as Arc<dyn Authenticator>);
    let authenticator: Arc<dyn Authenticator> = Arc::new(Chain {
        keys: keys.clone(),
        jwt,
        oauth: oauth_authenticator,
    });
    let state = api::AppState {
        skills: Arc::new(store.clone()),
        writer: Arc::new(store.clone()),
        key_admin: Arc::new(store.clone()),
        health: Arc::new(store.clone()),
        keys,
        authenticator,
        sessions,
        protected_resource,
        oauth_proxy,
    };
    Ok((state, mcp_config, opts.bind))
}

/// Browser sessions, when `AUTH_PUBLIC_URL` is set. Their origin is checked against each request's
/// `Origin` header, and it is the base of the sign-in redirect, so it must be exact.
pub(crate) fn build_sessions(
    store: &PgSkillStore,
    http: &HttpOptions,
    jwt: Option<Arc<OidcAuthenticator>>,
) -> Result<Option<Arc<Sessions>>, Box<dyn std::error::Error>> {
    let browser_sign_in = jwt.as_ref().is_some_and(|j| j.browser_login().is_some());
    let Some(public) = non_empty(http.public_url.clone()) else {
        if browser_sign_in {
            return Err("AUTH_PUBLIC_URL is required with AUTH_OIDC_CLIENT_ID; set it to the address users open, such as https://skills.example.com".into());
        }
        return Ok(None);
    };
    let url =
        reqwest::Url::parse(&public).map_err(|e| format!("AUTH_PUBLIC_URL is not a URL: {e}"))?;
    if url.scheme() != "https" && url.scheme() != "http" {
        return Err("AUTH_PUBLIC_URL must be an http or https URL".into());
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err(
            "AUTH_PUBLIC_URL must be an origin, such as https://skills.example.com, with no path"
                .into(),
        );
    }
    if http.session_ttl_secs == 0 {
        return Err("AUTH_SESSION_TTL_SECS must be at least 1".into());
    }
    let sealer = match non_empty(http.encryption_key.clone()) {
        Some(key) => {
            Some(skills_auth::secrets::Sealer::from_base64(&key).map_err(|e| e.to_string())?)
        }
        None if browser_sign_in => {
            return Err("AUTH_ENCRYPTION_KEY is required with AUTH_OIDC_CLIENT_ID; generate one with `openssl rand -base64 32`".into());
        }
        None => None,
    };
    let origin = url.origin().ascii_serialization();
    tracing::info!(%origin, "browser sessions enabled");
    Ok(Some(Arc::new(Sessions::new(
        Arc::new(store.clone()),
        jwt,
        origin,
        http.session_ttl_secs as i64,
        sealer,
    ))))
}

/// Treats an empty value as unset, so `S3_ENDPOINT=` does not mean a blank endpoint.
pub(crate) fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

/// Drops empty host names, so `MCP_ALLOWED_HOSTS=` counts as no hosts listed.
pub(crate) fn clean_hosts(hosts: &[String]) -> Vec<String> {
    hosts
        .iter()
        .map(|h| h.trim())
        .filter(|h| !h.is_empty())
        .map(str::to_string)
        .collect()
}

/// The MCP transport config. Streamable HTTP rejects unknown `Host` headers by default, which
/// blocks DNS rebinding against a local server but also blocks any public hostname. So: when
/// hosts are listed, only those are accepted; when bound to a non-loopback address with none
/// listed, any host is accepted. Request bodies get the same limit as the API.
pub(crate) fn mcp_config(bind: SocketAddr, allowed_hosts: &[String]) -> StreamableHttpServerConfig {
    // Stateless: no session lives in this process, so any replica can serve any request.
    let config = StreamableHttpServerConfig::default()
        .with_max_request_body_bytes(api::MAX_BODY_BYTES)
        .with_legacy_session_mode(false);
    if !allowed_hosts.is_empty() {
        config.with_allowed_hosts(allowed_hosts)
    } else if bind.ip().is_loopback() {
        config
    } else {
        tracing::warn!("no --allowed-host set; accepting any Host header");
        config.disable_allowed_hosts()
    }
}
