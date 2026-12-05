//! The protected-resource metadata endpoint (RFC 9728). Served without a credential, since a client
//! reads it before it has one.

use axum::Router;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use skills_auth::resource::ProtectedResource;

/// Adds the metadata route at the path its URL names, and at the bare well-known path. With no identity
/// provider configured, both answer 404.
pub fn route(router: Router, metadata: Option<ProtectedResource>) -> Router {
    let Some(meta) = metadata else {
        return router.route(
            "/.well-known/oauth-protected-resource",
            get(|| async { StatusCode::NOT_FOUND }),
        );
    };
    let bare = "/.well-known/oauth-protected-resource";
    let path = meta.metadata_path.clone();
    let mut router = router.route(&path, get(move || serve(meta.clone())));
    if path != bare {
        router = router.route(bare, get(|| async { StatusCode::NOT_FOUND }));
    }
    router
}

async fn serve(meta: ProtectedResource) -> Response {
    match serde_json::to_vec(&meta) {
        Ok(body) => (
            [
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                ),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            ],
            body,
        )
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
