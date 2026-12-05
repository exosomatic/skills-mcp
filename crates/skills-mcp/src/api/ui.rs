//! The web UI, compiled into the binary from `ui/build` (the SvelteKit static build).
//!
//! Unmatched GET and HEAD requests get the built file at that path, or `index.html` so the
//! client-side router can take over. Paths under the API, docs and MCP are never answered here.

use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../ui/build"]
struct Assets;

/// Top-level paths owned by the server. An unmatched request under one of these is a 404.
const SERVER_ROOTS: [&str; 4] = ["api", "api-docs", "docs", "mcp"];

/// Whether `path` (without its leading slash) belongs to the server rather than the UI.
fn is_server_path(path: &str) -> bool {
    let root = path.split('/').next().unwrap_or_default();
    SERVER_ROOTS.contains(&root)
}

/// Fallback handler: serves the UI for any path the API does not match.
pub async fn serve(method: Method, uri: Uri) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = uri.path().trim_start_matches('/');
    if is_server_path(path) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if Assets::get("index.html").is_none() {
        return (
            StatusCode::NOT_FOUND,
            "the web UI was not built into this binary; run `just ui-build` and rebuild",
        )
            .into_response();
    }
    if !path.is_empty()
        && let Some(file) = Assets::get(path)
    {
        return asset(path, &file.data);
    }
    // Client-side route: let the UI's router handle it.
    match Assets::get("index.html") {
        Some(file) => asset("index.html", &file.data),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn asset(path: &str, data: &[u8]) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    // SvelteKit names hashed build output under `_app/immutable/`, so those can be cached forever.
    // Everything else, including `index.html`, must be revalidated after an upgrade.
    let cache = if path.starts_with("_app/immutable/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_str(mime.as_ref()).expect("mime types are valid header values"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static(cache)),
            // Only this site may frame the UI, so another site cannot place it under a click.
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("frame-ancestors 'self'"),
            ),
            (
                header::X_FRAME_OPTIONS,
                HeaderValue::from_static("SAMEORIGIN"),
            ),
            // Browsers must use the declared type, so an uploaded or mislabelled file is not run as script.
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        data.to_vec(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_paths_are_reserved_and_ui_paths_are_not() {
        for path in [
            "api",
            "api/v1/skills",
            "api-docs/openapi.json",
            "docs",
            "docs/",
            "mcp",
        ] {
            assert!(is_server_path(path), "{path} should be reserved");
        }
        for path in ["", "skills", "skills/acme/billing", "mcpx", "apis"] {
            assert!(!is_server_path(path), "{path} should belong to the UI");
        }
    }

    #[tokio::test]
    async fn server_routes_never_get_the_ui() {
        for path in ["/api/v1/nope", "/docs", "/mcp"] {
            let response = serve(Method::GET, path.parse().unwrap()).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[tokio::test]
    async fn only_reads_get_the_ui() {
        let response = serve(Method::POST, "/".parse().unwrap()).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn client_routes_fall_back_to_index_when_built() {
        if Assets::get("index.html").is_none() {
            // Not built in this checkout; `just ui-build` embeds it.
            return;
        }
        let response = serve(Method::GET, "/skills/acme/billing".parse().unwrap()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/html");
    }
}
