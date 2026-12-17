//! HTTP management API for skills, documented with OpenAPI (utoipa).
//!
//! Skill paths and file paths contain slashes, so clients percent-encode them as single
//! path segments: `acme/billing/refunds` becomes `acme%2Fbilling%2Frefunds`.

mod auth;
pub mod dto;
mod error;
mod health;
mod keys;
mod observe;
mod resource;
pub mod session;
mod skills;
mod sources;
mod ui;

use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware;
use rmcp::transport::streamable_http_server::StreamableHttpServerConfig;
use skills_auth::resource::ProtectedResource;
use skills_auth::sessions::Sessions;
use skills_core::auth::KeyAdmin;
use skills_core::{Authenticator, Health, Scope, SkillReconciler, SkillSource, SkillWriter};
use utoipa::OpenApi as OpenApiDerive;
use utoipa::openapi::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use utoipa_swagger_ui::SwaggerUi;

pub use error::{ApiError, ApiJson, ApiQuery};

/// Request bodies can carry base64-encoded files of up to 16 MiB, so allow for that overhead.
/// Applies to the API and to `/mcp`.
pub(crate) const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone)]
pub struct AppState {
    /// Reads skills, for the API and for `/mcp`.
    pub skills: Arc<dyn SkillSource>,
    /// Creates, changes and deletes skills.
    pub writer: Arc<dyn SkillWriter>,
    /// Applies declarative source snapshots. These routes require `admin`.
    pub reconciler: Arc<dyn SkillReconciler>,
    /// Creates, lists and revokes API keys. Behind the `admin` scope.
    pub key_admin: Arc<dyn KeyAdmin>,
    /// Whether storage can be reached, for `/readyz`.
    pub health: Arc<dyn Health>,
    /// Checks an API key on its own. Used when a browser signs in with one.
    pub keys: Arc<dyn Authenticator>,
    /// Checks the bearer key or JWT on each request to the API and `/mcp`.
    pub authenticator: Arc<dyn Authenticator>,
    /// Browser sessions for the web UI. `None` when `AUTH_PUBLIC_URL` is not set.
    pub sessions: Option<Arc<Sessions>>,
    /// The protected-resource metadata (RFC 9728), when an identity provider is configured.
    pub protected_resource: Option<ProtectedResource>,
}

#[derive(OpenApiDerive)]
#[openapi(
    version = "3.2.0",
    info(
        title = "skills-mcp management API",
        version = "0.1.0",
        description = "Create, read, update and delete agent skills stored in Postgres."
    ),
    tags((name = "skills", description = "Skills and their files")),
    modifiers(&SecurityAddon),
)]
pub struct ApiDoc;

/// Declares the two ways to authenticate, and makes them the default for every operation. Operations
/// that need no credential say so with `security(())`.
struct SecurityAddon;

impl utoipa::Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::security::{
            ApiKey, ApiKeyValue, HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme,
        };
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("API key (sk_…) or OIDC access token")
                    .description(Some(
                        "An API key from `skills-mcp keys create`, or a JWT access token from the configured identity provider.",
                    ))
                    .build(),
            ),
        );
        components.add_security_scheme(
            "session",
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::with_description(
                "skills_session",
                "The browser session cookie set by sign-in. Writes from a browser also need an Origin header that matches AUTH_PUBLIC_URL.",
            ))),
        );
        openapi.security = Some(vec![
            SecurityRequirement::new("bearer", Vec::<String>::new()),
            SecurityRequirement::new("session", Vec::<String>::new()),
        ]);
    }
}

/// The API's routes, with their OpenAPI entries. Shared by the server and the spec printer.
fn api_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::<AppState>::with_openapi(ApiDoc::openapi())
        .routes(routes!(skills::list_skills, skills::create_skill))
        .routes(routes!(skills::get_skill, skills::delete_skill))
        .routes(routes!(skills::download_skill))
        .routes(routes!(
            skills::read_file,
            skills::write_file,
            skills::delete_file
        ))
}

/// Routes anyone may call without a bearer key: the UI's sign-in settings and the browser session
/// flow. Each checks what it needs itself, such as the session cookie or the `Origin` header.
fn public_api_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::<AppState>::new()
        .routes(routes!(auth::auth_config))
        .routes(routes!(session::login))
        .routes(routes!(session::callback))
        .routes(routes!(session::me))
        .routes(routes!(session::logout))
        .routes(routes!(session::key_session))
}

/// API key management. Each route needs the `admin` scope, which the router enforces.
fn key_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::<AppState>::new()
        .routes(routes!(keys::list_keys, keys::create_key))
        .routes(routes!(keys::revoke_key))
}

/// Declarative source operations are privileged and use the `admin` scope.
fn source_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::<AppState>::new()
        .routes(routes!(sources::list_sources))
        .routes(routes!(sources::put_source, sources::delete_source))
}

/// Probe routes, for Kubernetes.
fn health_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::<AppState>::new()
        .routes(routes!(health::livez))
        .routes(routes!(health::readyz))
}

/// Requires a valid key on every request, with the scope `fixed` or else the method's scope.
fn guard(state: &AppState, fixed: Option<Scope>) -> crate::auth::Guard {
    crate::auth::Guard {
        authenticator: state.authenticator.clone(),
        sessions: state.sessions.clone(),
        fixed,
        resource_metadata: state
            .protected_resource
            .as_ref()
            .map(|r| r.metadata_url.clone()),
    }
}

/// The MCP endpoint at `/mcp` (Streamable HTTP). MCP only reads skills, so it needs `read`.
pub fn mcp_router(state: AppState, mcp_config: StreamableHttpServerConfig) -> Router {
    Router::new()
        .route_service(
            "/mcp",
            skills_mcp_server::http_service(state.skills.clone(), mcp_config),
        )
        .layer(middleware::from_fn_with_state(
            guard(&state, Some(Scope::Read)),
            crate::auth::require,
        ))
        .layer(middleware::from_fn(observe::observe))
}

/// Builds the router and its OpenAPI document: the management API, its docs, and MCP at `/mcp`.
/// With `serve_ui`, every other path gets the embedded web UI.
///
/// The API and MCP need a key. The health probes, the docs and the UI shell stay open.
pub fn router(
    state: AppState,
    mcp_config: StreamableHttpServerConfig,
    serve_ui: bool,
) -> (Router, OpenApi) {
    let mcp = mcp_router(state.clone(), mcp_config);
    let metadata = state.protected_resource.clone();
    let (api, openapi) = api_routes()
        .layer(middleware::from_fn_with_state(
            guard(&state, None),
            crate::auth::require,
        ))
        .merge(public_api_routes())
        .merge(health_routes())
        // Key routes take the admin scope, not the method's scope, so they sit behind their own guard.
        .merge(key_routes().layer(middleware::from_fn_with_state(
            guard(&state, Some(Scope::Admin)),
            crate::auth::require,
        )))
        .merge(source_routes().layer(middleware::from_fn_with_state(
            guard(&state, Some(Scope::Admin)),
            crate::auth::require,
        )))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        // Outermost, so every response is traced and measured, including 401s.
        .layer(middleware::from_fn(observe::observe))
        .with_state(state)
        .split_for_parts();
    // Unauthenticated, so an MCP client can read it before it has a token.
    let api = resource::route(api, metadata);
    let docs = SwaggerUi::new("/docs").url("/api-docs/openapi.json", openapi.clone());
    let router = api.merge(docs).merge(mcp);
    let router = if serve_ui {
        router.fallback(ui::serve)
    } else {
        router
    };
    (router, openapi)
}

/// The OpenAPI document as pretty-printed JSON. Lists the same operations as the served one,
/// including the probes.
pub fn openapi_json() -> String {
    api_routes()
        .merge(source_routes())
        .merge(public_api_routes())
        .merge(health_routes())
        .merge(key_routes())
        .into_openapi()
        .to_pretty_json()
        .expect("OpenAPI serializes")
}
