//! Browser session endpoints: sign-in, the callback, the signed-in caller, sign-out, and sign-in
//! from an API key. The session logic is in the `skills-auth` crate.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use skills_auth::sessions::{Sessions, safe_next};
use utoipa::IntoParams;

use super::dto::{KeySessionDto, PrincipalDto};
use super::{ApiError, ApiJson, ApiQuery, AppState};

/// Redirect with no-store, so a sign-in response is never cached, and a cookie to set.
fn redirect_with_cookie(url: &str, cookie: HeaderValue) -> Response {
    (
        [
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (header::SET_COOKIE, cookie),
        ],
        Redirect::to(url),
    )
        .into_response()
}

fn sessions_or_404(state: &AppState) -> Result<&Arc<Sessions>, ApiError> {
    state.sessions.as_ref().ok_or_else(|| {
        ApiError::not_found(
            "browser sign-in is not set up; set AUTH_PUBLIC_URL to the address users open",
        )
    })
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LoginQuery {
    /// Path on this site to return to after signing in. Anything else becomes `/`.
    pub next: Option<String>,
}

/// Sends the browser to the identity provider to sign in.
#[utoipa::path(
    get,
    path = "/api/v1/auth/login",
    tag = "auth",
    params(LoginQuery),
    responses(
        (status = 303, description = "Redirect to the identity provider"),
        (status = 404, description = "Browser sign-in is not configured", body = super::dto::ErrorBody),
    ),
    security(())
)]
pub async fn login(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<LoginQuery>,
) -> Result<Response, ApiError> {
    let sessions = sessions_or_404(&state)?;
    let (url, cookie) = sessions
        .start_login(&safe_next(query.next.as_deref()))
        .await
        .map_err(ApiError::from)?;
    Ok((
        [
            (
                header::LOCATION,
                HeaderValue::from_str(&url).map_err(ApiError::internal)?,
            ),
            (header::SET_COOKIE, cookie),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        StatusCode::SEE_OTHER,
    )
        .into_response())
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    /// Set by the provider when it refuses the sign-in.
    pub error: Option<String>,
}

/// Redirects to `next` with the session cookie and the cleared sign-in cookie. Both are `Set-Cookie`
/// headers and must be appended: a `[(name, value); N]` array would replace the first one with the
/// second, so the session cookie would never reach the browser.
fn signed_in_response(next: &str, session: HeaderValue, clear: HeaderValue) -> Response {
    let mut response = (
        StatusCode::SEE_OTHER,
        [
            (
                header::LOCATION,
                HeaderValue::from_str(next).unwrap_or(HeaderValue::from_static("/")),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    )
        .into_response();
    response.headers_mut().append(header::SET_COOKIE, session);
    response.headers_mut().append(header::SET_COOKIE, clear);
    response
}

/// The identity provider returns here after the user signs in. Sets the session cookie and redirects
/// to the page they asked for. A failed sign-in redirects to the sign-in page with a reason.
#[utoipa::path(
    get,
    path = "/api/v1/auth/callback",
    tag = "auth",
    params(CallbackQuery),
    responses(
        (status = 303, description = "Signed in, or back to the sign-in page with an error"),
        (status = 404, description = "Browser sign-in is not configured", body = super::dto::ErrorBody),
    ),
    security(())
)]
pub async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    ApiQuery(query): ApiQuery<CallbackQuery>,
) -> Result<Response, ApiError> {
    let sessions = sessions_or_404(&state)?;
    // The sign-in cookie is single-use: it is cleared whatever the outcome.
    let clear = sessions.clear_login_state_cookie();
    if query.error.is_some() {
        return Ok(redirect_with_cookie("/sign-in?error=declined", clear));
    }
    let (Some(code), Some(state_param)) = (query.code, query.state) else {
        return Ok(redirect_with_cookie("/sign-in?error=failed", clear));
    };
    if !sessions.login_state_matches(&headers, &state_param) {
        tracing::warn!("sign-in refused: the browser did not start this sign-in");
        return Ok(redirect_with_cookie("/sign-in?error=failed", clear));
    }
    match sessions.finish_login(&code, &state_param).await {
        Ok((id, next)) => Ok(signed_in_response(&next, sessions.set_cookie(&id), clear)),
        Err(e) => {
            tracing::warn!(error = %e, "sign-in failed");
            Ok(redirect_with_cookie("/sign-in?error=failed", clear))
        }
    }
}

/// The signed-in caller, from the session cookie.
#[utoipa::path(
    get,
    path = "/api/v1/auth/me",
    tag = "auth",
    responses(
        (status = 200, description = "The signed-in caller", body = PrincipalDto),
        (status = 401, description = "Not signed in", body = super::dto::ErrorBody),
    ),
    security(())
)]
pub async fn me(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let sessions = state
        .sessions
        .as_ref()
        .ok_or_else(|| ApiError::unauthorized("not signed in"))?;
    let id = sessions
        .session_id_from(&headers)
        .ok_or_else(|| ApiError::unauthorized("not signed in"))?;
    match sessions.resolve(&id).await.map_err(ApiError::from)? {
        Some(principal) => Ok((
            [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
            Json(PrincipalDto::from(principal)),
        )
            .into_response()),
        None => Err(ApiError::unauthorized(
            "the session has ended; sign in again",
        )),
    }
}

/// Ends the signed-in session and expires its cookie.
#[utoipa::path(
    post,
    path = "/api/v1/auth/logout",
    tag = "auth",
    responses(
        (status = 204, description = "Signed out"),
        (status = 403, description = "Request is from another site", body = super::dto::ErrorBody),
    ),
    security(())
)]
pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Some(sessions) = state.sessions.as_ref() else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    if !sessions.same_origin(&headers) {
        return Err(ApiError::forbidden("sign-out must come from this site"));
    }
    if let Some(id) = sessions.session_id_from(&headers) {
        sessions.end(&id).await.map_err(ApiError::from)?;
    }
    Ok((
        StatusCode::NO_CONTENT,
        [
            (header::SET_COOKIE, sessions.clear_cookie()),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    )
        .into_response())
}

/// Starts a browser session from an API key. The key is checked and not stored: the browser gets
/// only the session cookie.
#[utoipa::path(
    post,
    path = "/api/v1/auth/key-session",
    tag = "auth",
    request_body = KeySessionDto,
    responses(
        (status = 200, description = "Signed in; the session cookie is set", body = PrincipalDto),
        (status = 401, description = "The key is unknown or revoked", body = super::dto::ErrorBody),
        (status = 403, description = "Request is from another site", body = super::dto::ErrorBody),
    ),
    security(())
)]
pub async fn key_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<KeySessionDto>,
) -> Result<Response, ApiError> {
    let sessions = sessions_or_404(&state)?;
    if !sessions.same_origin(&headers) {
        return Err(ApiError::forbidden("sign-in must come from this site"));
    }
    let key = body.key.trim();
    if !key.starts_with("sk_") {
        return Err(ApiError::unauthorized("that is not an API key"));
    }
    let principal = state
        .keys
        .authenticate(key)
        .await
        .map_err(|_| ApiError::unauthorized("the API key is unknown or has been revoked"))?;
    let id = sessions
        .start_key_session(&principal)
        .await
        .map_err(ApiError::from)?;
    Ok((
        [
            (header::SET_COOKIE, sessions.set_cookie(&id)),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        Json(PrincipalDto::from(principal)),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_in_response_sends_the_session_cookie_and_the_clear() {
        let session = HeaderValue::from_static("__Host-skills_session=abc; Path=/");
        let clear = HeaderValue::from_static("__Host-skills_login_state=; Max-Age=0");
        let response = signed_in_response("/", session.clone(), clear.clone());
        let cookies: Vec<_> = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .cloned()
            .collect();
        assert_eq!(cookies, vec![session, clear]);
        assert_eq!(response.headers()[header::LOCATION], "/");
    }
}
