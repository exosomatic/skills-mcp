//! Privileged declarative source snapshots. Kubernetes controllers and other adapters use the
//! same interface; the store owns persistence, conflict checking and deletion semantics.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};

use super::dto::{Encoding, FileInput};
use super::{ApiError, ApiJson, ApiQuery, AppState};
use crate::auth::Caller;
use skills_core::{DeclarativeSkill, SkillFile};

#[derive(Debug, Deserialize, ToSchema)]
pub struct SourceSnapshot {
    pub skills: Vec<SourceSkill>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SourceSkill {
    pub path: String,
    /// When true, API writes are allowed and this skill is retained if the source is removed.
    #[serde(default)]
    pub editable: bool,
    pub files: Vec<FileInput>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SourceListQuery {
    pub prefix: String,
}

#[utoipa::path(
    get,
    path = "/api/v1/sources",
    tag = "skills",
    params(SourceListQuery),
    responses((status = 200, description = "Source IDs under the requested prefix", body = [String]))
)]
pub async fn list_sources(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<SourceListQuery>,
) -> Result<axum::Json<Vec<String>>, ApiError> {
    state
        .reconciler
        .list_sources(&query.prefix)
        .await
        .map(axum::Json)
        .map_err(ApiError::from)
}

fn decode(input: FileInput) -> Result<SkillFile, ApiError> {
    let content = match input.encoding {
        Encoding::Utf8 => input.content.into_bytes(),
        Encoding::Base64 => {
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, input.content)
                .map_err(|e| {
                    ApiError::bad_request(format!("file content is not valid base64: {e}"))
                })?
        }
    };
    Ok(SkillFile::new(input.path, content))
}

fn snapshot(input: SourceSnapshot) -> Result<Vec<DeclarativeSkill>, ApiError> {
    input
        .skills
        .into_iter()
        .map(|skill| {
            Ok(DeclarativeSkill {
                path: skill.path,
                editable: skill.editable,
                files: skill
                    .files
                    .into_iter()
                    .map(decode)
                    .collect::<Result<Vec<_>, _>>()?,
            })
        })
        .collect()
}

/// Submit the complete desired state for one source. An empty `skills` array releases its objects.
#[utoipa::path(
    put,
    path = "/api/v1/sources/{source_id}",
    tag = "skills",
    params(("source_id" = String, Path, description = "Stable source identity, e.g. k8s:namespace/name")),
    request_body = SourceSnapshot,
    responses(
        (status = 204, description = "Source snapshot reconciled"),
        (status = 400, description = "Malformed source snapshot", body = super::dto::ErrorBody),
        (status = 403, description = "The caller lacks the admin scope", body = super::dto::ErrorBody),
        (status = 409, description = "The snapshot conflicts with another source", body = super::dto::ErrorBody),
        (status = 422, description = "The snapshot contains an invalid skill", body = super::dto::ErrorBody),
    )
)]
pub async fn put_source(
    State(state): State<AppState>,
    Path(source_id): Path<String>,
    caller: Caller,
    ApiJson(body): ApiJson<SourceSnapshot>,
) -> Result<StatusCode, ApiError> {
    let skills = snapshot(body)?;
    state
        .reconciler
        .reconcile_source(&source_id, skills)
        .await
        .map_err(ApiError::from)?;
    tracing::info!(target: "audit", actor = %caller.0, source = %source_id, "reconciled declarative source");
    Ok(StatusCode::NO_CONTENT)
}

/// Remove one declarative source. Skills opted into editing are detached and retained.
#[utoipa::path(
    delete,
    path = "/api/v1/sources/{source_id}",
    tag = "skills",
    params(("source_id" = String, Path, description = "Stable source identity")),
    responses(
        (status = 204, description = "Source removed"),
        (status = 403, description = "The caller lacks the admin scope", body = super::dto::ErrorBody),
    )
)]
pub async fn delete_source(
    State(state): State<AppState>,
    Path(source_id): Path<String>,
    caller: Caller,
) -> Result<StatusCode, ApiError> {
    state
        .reconciler
        .reconcile_source(&source_id, Vec::new())
        .await
        .map_err(ApiError::from)?;
    tracing::info!(target: "audit", actor = %caller.0, source = %source_id, "removed declarative source");
    Ok(StatusCode::NO_CONTENT)
}
