//! The sign-in settings route. The request checks themselves are in the crate's `auth` module.

use axum::Json;
use axum::extract::State;

use super::AppState;
use super::dto::AuthConfigDto;

/// Settings for the web UI's sign-in. Public, so the UI can read it before a user signs in.
#[utoipa::path(
    get,
    path = "/api/v1/auth/config",
    tag = "auth",
    responses((status = 200, description = "How to sign in", body = AuthConfigDto)),
    security(())
)]
pub async fn auth_config(State(state): State<AppState>) -> Json<AuthConfigDto> {
    Json(AuthConfigDto {
        sessions: state.sessions.is_some(),
        oidc_issuer: state.sessions.as_ref().and_then(|s| s.login_issuer()),
    })
}
