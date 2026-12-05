//! Kubernetes probe endpoints.

use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use utoipa::ToSchema;

use super::AppState;

/// How long a readiness check may wait for the database before reporting failure.
const READY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Serialize, ToSchema)]
pub struct HealthDto {
    /// `ok` when healthy, `unavailable` when a dependency is down.
    #[schema(example = "ok")]
    pub status: &'static str,
}

/// Liveness: the process is up and serving HTTP. It doesn't check the database, so a database
/// outage doesn't restart the container.
#[utoipa::path(
    get,
    path = "/livez",
    tag = "health",
    responses((status = 200, description = "The process is running", body = HealthDto)),
    security(())
)]
pub async fn livez() -> Json<HealthDto> {
    Json(HealthDto { status: "ok" })
}

/// Readiness: the service can serve requests, which means the database answers.
#[utoipa::path(
    get,
    path = "/readyz",
    tag = "health",
    responses(
        (status = 200, description = "Ready to serve requests", body = HealthDto),
        (status = 503, description = "A dependency is unavailable", body = HealthDto),
    ),
    security(())
)]
pub async fn readyz(State(state): State<AppState>) -> Response {
    let health = state.health.clone();
    let check = tokio::time::timeout(READY_TIMEOUT, health.ping()).await;
    match check {
        Ok(Ok(())) => Json(HealthDto { status: "ok" }).into_response(),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(HealthDto {
                status: "unavailable",
            }),
        )
            .into_response(),
    }
}
