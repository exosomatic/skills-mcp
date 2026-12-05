//! API key management. Every route here needs the `admin` scope; the router applies that guard (see
//! `key_routes` in `api`). A caller can grant only the scopes it holds, and each change is audited.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use skills_core::Scope;

use super::dto::{CreateKeyDto, CreatedKeyDto, KeyDto};
use super::{ApiError, ApiJson, AppState};
use crate::auth::Who;

fn parse_scope(text: &str) -> Result<Scope, ApiError> {
    Scope::parse(text).ok_or_else(|| {
        ApiError::invalid(format!("unknown scope {text:?}: use read, write or admin"))
    })
}

/// Lists every key, revoked ones included, with its scopes and creator. The key values are not listed.
#[utoipa::path(
    get,
    path = "/api/v1/keys",
    tag = "keys",
    responses(
        (status = 200, description = "Every key", body = Vec<KeyDto>),
        (status = 403, description = "The caller lacks the admin scope", body = super::dto::ErrorBody),
    )
)]
pub async fn list_keys(State(state): State<AppState>) -> Result<Json<Vec<KeyDto>>, ApiError> {
    let keys = state.key_admin.list_keys().await.map_err(ApiError::from)?;
    Ok(Json(
        keys.into_iter()
            .map(|k| KeyDto {
                name: k.name,
                scopes: k.scopes.iter().map(|s| s.as_str().to_string()).collect(),
                created_by: k.created_by,
                revoked: k.revoked,
            })
            .collect(),
    ))
}

/// Creates a key and returns it once. The caller must hold every scope the key is given.
#[utoipa::path(
    post,
    path = "/api/v1/keys",
    tag = "keys",
    request_body = CreateKeyDto,
    responses(
        (status = 201, description = "Created; the key is in the response, once", body = CreatedKeyDto),
        (status = 403, description = "The caller lacks the admin scope, or a scope it asks to grant", body = super::dto::ErrorBody),
        (status = 409, description = "A key with that name exists", body = super::dto::ErrorBody),
        (status = 422, description = "The name or the scopes are not allowed", body = super::dto::ErrorBody),
    )
)]
pub async fn create_key(
    State(state): State<AppState>,
    Who(caller): Who,
    ApiJson(body): ApiJson<CreateKeyDto>,
) -> Result<(StatusCode, Json<CreatedKeyDto>), ApiError> {
    let scopes: Vec<Scope> = body
        .scopes
        .iter()
        .map(|s| parse_scope(s))
        .collect::<Result<_, _>>()?;
    if let Some(missing) = scopes.iter().find(|s| !caller.has(**s)) {
        return Err(ApiError::forbidden(format!(
            "you cannot grant the {} scope: your key or session does not hold it",
            missing.as_str()
        )));
    }
    let key = state
        .key_admin
        .create_key(&body.name, &scopes, &caller.name)
        .await
        .map_err(ApiError::from)?;
    let granted: Vec<String> = scopes.iter().map(|s| s.as_str().to_string()).collect();
    tracing::info!(
        target: "audit",
        actor = %caller.name,
        key = %body.name,
        scopes = %granted.join(","),
        "created key"
    );
    Ok((
        StatusCode::CREATED,
        Json(CreatedKeyDto {
            name: body.name,
            scopes: granted,
            key,
        }),
    ))
}

/// Revokes a key. Sessions made from it end with it. The row stays, so the audit trail keeps its name.
#[utoipa::path(
    delete,
    path = "/api/v1/keys/{name}",
    tag = "keys",
    params(("name" = String, Path, description = "The key's name")),
    responses(
        (status = 204, description = "Revoked"),
        (status = 403, description = "The caller lacks the admin scope", body = super::dto::ErrorBody),
        (status = 404, description = "No active key by that name", body = super::dto::ErrorBody),
    )
)]
pub async fn revoke_key(
    State(state): State<AppState>,
    Who(caller): Who,
    Path(name): Path<String>,
) -> Result<StatusCode, ApiError> {
    let revoked = state
        .key_admin
        .revoke_key(&name)
        .await
        .map_err(ApiError::from)?;
    if !revoked {
        return Err(ApiError::not_found(format!("no active key named {name:?}")));
    }
    tracing::info!(target: "audit", actor = %caller.name, key = %name, "revoked key");
    Ok(StatusCode::NO_CONTENT)
}
