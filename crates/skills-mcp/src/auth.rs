//! Request authentication for the API and `/mcp`: which caller a request belongs to, and whether it
//! holds the scope the route needs.

use std::sync::{Arc, LazyLock};

use opentelemetry::metrics::Counter;
use opentelemetry::{KeyValue, global};

use axum::Json;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use skills_auth::sessions::Sessions;
use skills_core::auth::scope_for_method;
use skills_core::{AuthError, Authenticator, Principal, Scope};

use crate::api::ApiError;
use crate::api::dto::{ErrorBody, ErrorDetail};

/// Authenticated requests by stable principal name (API key name or OIDC subject).
static IDENTITY_REQUESTS: LazyLock<Counter<u64>> = LazyLock::new(|| {
    global::meter("skills-mcp")
        .u64_counter("skills.identity.requests")
        .with_description("Authenticated API and MCP requests by identity.")
        .build()
});

/// The authenticated caller's name, recorded as the actor on each write. The middleware sets the
/// principal, so a route behind it always has one.
pub struct Caller(pub String);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, ApiError> {
        parts
            .extensions
            .get::<Principal>()
            .map(|p| Caller(p.name.clone()))
            .ok_or_else(|| ApiError::unauthorized("sign in or send an API key"))
    }
}

/// The authenticated principal: who the caller is, and the scopes it holds. The middleware sets it.
pub struct Who(pub Principal);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Who {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, ApiError> {
        parts
            .extensions
            .get::<Principal>()
            .cloned()
            .map(Who)
            .ok_or_else(|| ApiError::unauthorized("sign in or send an API key"))
    }
}

/// What the middleware checks. A `fixed` scope applies to every method; otherwise the scope comes
/// from the method, so reads need `read` and writes need `write`.
#[derive(Clone)]
pub struct Guard {
    pub authenticator: Arc<dyn Authenticator>,
    /// Browser sessions. `None` means the session cookie is ignored.
    pub sessions: Option<Arc<Sessions>>,
    pub fixed: Option<Scope>,
    /// Where the protected-resource metadata is served. Sent in the 401 challenge, so an MCP client can
    /// find the authorization server. `None` when no identity provider is configured.
    pub resource_metadata: Option<String>,
}

/// Rejects a request that has no valid credential, or whose caller lacks the needed scope.
pub async fn require(State(guard): State<Guard>, mut req: Request, next: Next) -> Response {
    let needed = guard
        .fixed
        .unwrap_or_else(|| scope_for_method(req.method().as_str()));

    let principal = if let Some(bearer) = bearer_token(req.headers()) {
        match guard.authenticator.authenticate(bearer).await {
            Ok(principal) => principal,
            Err(AuthError::Unauthenticated | AuthError::Forbidden(_)) => {
                return reject(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "the API key is unknown or has been revoked",
                    challenge(&guard, Some("invalid_token")),
                );
            }
            Err(AuthError::Backend(e)) => {
                tracing::error!(error = %e, "could not verify API key");
                return reject(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "storage_unavailable",
                    "credentials could not be checked; retry later",
                    None,
                );
            }
        }
    } else if let Some(sessions) = guard
        .sessions
        .as_ref()
        .filter(|_| has_session(&guard, &req))
    {
        // A cookie is sent by the browser on every request to this site, including ones another site
        // causes. A request that changes state must therefore come from this site too.
        if scope_for_method(req.method().as_str()) == Scope::Write
            && !sessions.same_origin(req.headers())
        {
            return reject(
                StatusCode::FORBIDDEN,
                "forbidden",
                "requests that change data must come from this site",
                None,
            );
        }
        let Some(id) = sessions.session_id_from(req.headers()) else {
            return unauthenticated(&guard);
        };
        match sessions.resolve(&id).await {
            Ok(Some(principal)) => principal,
            Ok(None) => return unauthenticated(&guard),
            Err(e) => {
                tracing::error!(error = %e, "could not load the session");
                return reject(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "storage_unavailable",
                    "the session could not be checked; retry later",
                    None,
                );
            }
        }
    } else {
        return unauthenticated(&guard);
    };

    if !principal.has(needed) {
        return reject(
            StatusCode::FORBIDDEN,
            "forbidden",
            &format!(
                "this caller does not grant the {} scope this request needs",
                needed.as_str()
            ),
            None,
        );
    }
    IDENTITY_REQUESTS.add(
        1,
        &[KeyValue::new(
            "skills.identity.name",
            principal.name.clone(),
        )],
    );
    req.extensions_mut().insert(principal);
    next.run(req).await
}

/// Whether the request carries a session cookie this server knows the name of.
fn has_session(guard: &Guard, req: &Request) -> bool {
    guard
        .sessions
        .as_ref()
        .is_some_and(|s| s.session_id_from(req.headers()).is_some())
}

fn unauthenticated(guard: &Guard) -> Response {
    reject(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "send an API key as `Authorization: Bearer <key>`, or sign in",
        challenge(guard, None),
    )
}

/// The `WWW-Authenticate` value for a 401. It names the protected-resource metadata when there is one
/// (RFC 9728), and the error when a bearer token was refused (RFC 6750).
fn challenge(guard: &Guard, error: Option<&str>) -> Option<HeaderValue> {
    let mut params = Vec::new();
    if let Some(error) = error {
        params.push(format!("error=\"{error}\""));
    }
    if let Some(url) = &guard.resource_metadata {
        params.push(format!("resource_metadata=\"{url}\""));
    }
    let value = if params.is_empty() {
        "Bearer".to_string()
    } else {
        format!("Bearer {}", params.join(", "))
    };
    HeaderValue::from_str(&value).ok()
}

/// The token after a `Bearer` scheme, which is matched case-insensitively.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

fn reject(
    status: StatusCode,
    code: &str,
    message: &str,
    challenge: Option<HeaderValue>,
) -> Response {
    let body = ErrorBody {
        error: ErrorDetail {
            code: code.to_string(),
            message: message.to_string(),
        },
    };
    let mut response = (status, Json(body)).into_response();
    if status == StatusCode::UNAUTHORIZED {
        let value = challenge.unwrap_or_else(|| HeaderValue::from_static("Bearer"));
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderMap;
    use skills_core::Principal;

    use super::*;

    fn headers(value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, value.parse().unwrap());
        h
    }

    #[test]
    fn reads_bearer_tokens_case_insensitively() {
        assert_eq!(bearer_token(&headers("Bearer sk_abc")), Some("sk_abc"));
        assert_eq!(bearer_token(&headers("bearer sk_abc")), Some("sk_abc"));
        assert_eq!(bearer_token(&headers("Basic dXNlcjpwYXNz")), None);
        assert_eq!(bearer_token(&headers("Bearer ")), None);
        assert_eq!(bearer_token(&HeaderMap::new()), None);
    }

    /// Accepts one key, which holds only `read`, and refuses everything else.
    struct ReadOnlyKey;

    #[async_trait::async_trait]
    impl Authenticator for ReadOnlyKey {
        async fn authenticate(&self, bearer: &str) -> Result<Principal, AuthError> {
            if bearer == "sk_read" {
                Ok(Principal {
                    name: "reader".into(),
                    scopes: vec![Scope::Read],
                })
            } else {
                Err(AuthError::Unauthenticated)
            }
        }
    }

    fn app(fixed: Option<Scope>) -> axum::Router {
        use axum::routing::get;
        axum::Router::new()
            .route("/x", get(|| async { "ok" }).post(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(
                Guard {
                    authenticator: Arc::new(ReadOnlyKey),
                    sessions: None,
                    fixed,
                    resource_metadata: None,
                },
                require,
            ))
    }

    async fn call(app: axum::Router, method: &str, token: Option<&str>) -> Response {
        use tower::ServiceExt;
        let mut req = axum::http::Request::builder().method(method).uri("/x");
        if let Some(token) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        app.oneshot(req.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn missing_or_unknown_key_is_401_with_challenge() {
        let res = call(app(None), "GET", None).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(res.headers()[header::WWW_AUTHENTICATE], "Bearer");

        let res = call(app(None), "GET", Some("sk_nope")).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn challenge_names_the_protected_resource_metadata() {
        let guard = Guard {
            authenticator: Arc::new(ReadOnlyKey),
            sessions: None,
            fixed: None,
            resource_metadata: Some(
                "https://skills.example.com/.well-known/oauth-protected-resource/mcp".into(),
            ),
        };
        let app = axum::Router::new()
            .route("/x", axum::routing::get(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(guard, require));
        let res = call(app.clone(), "GET", None).await;
        assert_eq!(
            res.headers()[header::WWW_AUTHENTICATE],
            "Bearer resource_metadata=\"https://skills.example.com/.well-known/oauth-protected-resource/mcp\""
        );
        let res = call(app, "GET", Some("sk_nope")).await;
        let value = res.headers()[header::WWW_AUTHENTICATE]
            .to_str()
            .unwrap()
            .to_string();
        assert!(
            value.starts_with("Bearer error=\"invalid_token\", resource_metadata="),
            "{value}"
        );
    }

    #[tokio::test]
    async fn read_key_reads_but_cannot_write() {
        assert_eq!(
            call(app(None), "GET", Some("sk_read")).await.status(),
            StatusCode::OK
        );
        assert_eq!(
            call(app(None), "POST", Some("sk_read")).await.status(),
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn fixed_scope_overrides_the_method() {
        // MCP reads with POST, so a read key must pass a POST when the scope is fixed to read.
        assert_eq!(
            call(app(Some(Scope::Read)), "POST", Some("sk_read"))
                .await
                .status(),
            StatusCode::OK
        );
    }
}
