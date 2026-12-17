//! Handlers for `/api/v1/skills`.

use std::io::{Cursor, Write};

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{CONTENT_DISPOSITION, CONTENT_TYPE, IF_MATCH},
};
use axum::response::{IntoResponse, Response};
use futures::TryStreamExt;
use skills_core::path::{SKILL_FILE, validate_segments};
use skills_core::{MAX_BYTES_PER_SKILL, SkillFile};
use tokio_util::io::StreamReader;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::dto::{
    CreateSkillRequest, Encoding, FileDto, FileInput, FileMetaDto, ListQuery, SearchQuery,
    SkillDto, SkillPageDto,
};
use super::{ApiError, ApiJson, ApiQuery, AppState};
use crate::auth::Caller;

const DEFAULT_PAGE: usize = 50;
const MAX_PAGE: usize = 100;
const MAX_SEARCH_QUERY: usize = 256;

fn check_path(value: &str) -> Result<(), ApiError> {
    validate_segments(value).map_err(|e| ApiError::bad_request(e.to_string()))
}

fn decode(content: &str, encoding: Encoding) -> Result<Vec<u8>, ApiError> {
    match encoding {
        Encoding::Utf8 => Ok(content.as_bytes().to_vec()),
        Encoding::Base64 => {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD
                .decode(content)
                .map_err(|_| ApiError::bad_request("content is not valid base64"))
        }
    }
}

fn file_input_to_skill_file(input: FileInput) -> Result<SkillFile, ApiError> {
    let bytes = decode(&input.content, input.encoding)?;
    Ok(SkillFile::new(input.path, bytes))
}

/// Lists skills, with their metadata and file manifests, one page at a time.
#[utoipa::path(
    get,
    path = "/api/v1/skills",
    tag = "skills",
    params(ListQuery),
    responses(
        (status = 200, description = "A page of skills", body = SkillPageDto),
        (status = 400, description = "Invalid query", body = super::dto::ErrorBody),
    ),
)]
pub async fn list_skills(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<ListQuery>,
) -> Result<Json<SkillPageDto>, ApiError> {
    let limit = query.limit.unwrap_or(DEFAULT_PAGE);
    if !(1..=MAX_PAGE).contains(&limit) {
        return Err(ApiError::bad_request(format!(
            "limit must be between 1 and {MAX_PAGE}"
        )));
    }
    let store = state.skills.clone();
    let cursor = query.cursor;
    let summaries = store.list_skills(cursor.as_deref(), limit).await?;
    let next_cursor = (summaries.len() == limit)
        .then(|| summaries.last().map(|s| s.path.clone()))
        .flatten();
    Ok(Json(SkillPageDto {
        skills: summaries.iter().map(SkillDto::from).collect(),
        next_cursor,
    }))
}

/// Searches skill paths, names, and descriptions.
#[utoipa::path(
    get,
    path = "/api/v1/search/skills",
    tag = "skills",
    params(SearchQuery),
    responses(
        (status = 200, description = "A page of matching skills", body = SkillPageDto),
        (status = 400, description = "Invalid query", body = super::dto::ErrorBody),
    ),
)]
pub async fn search_skills(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<SearchQuery>,
) -> Result<Json<SkillPageDto>, ApiError> {
    let q = query.q.trim();
    if q.is_empty() || q.len() > MAX_SEARCH_QUERY {
        return Err(ApiError::bad_request(format!(
            "q must be between 1 and {MAX_SEARCH_QUERY} characters"
        )));
    }
    let limit = query.limit.unwrap_or(DEFAULT_PAGE);
    if !(1..=MAX_PAGE).contains(&limit) {
        return Err(ApiError::bad_request(format!(
            "limit must be between 1 and {MAX_PAGE}"
        )));
    }
    let summaries = state
        .skills
        .search_skills(q, query.cursor.as_deref(), limit)
        .await?;
    let next_cursor = (summaries.len() == limit)
        .then(|| summaries.last().map(|s| s.path.clone()))
        .flatten();
    Ok(Json(SkillPageDto {
        skills: summaries.iter().map(SkillDto::from).collect(),
        next_cursor,
    }))
}

/// Creates a new skill from a set of files. `SKILL.md` is required.
#[utoipa::path(
    post,
    path = "/api/v1/skills",
    tag = "skills",
    request_body = CreateSkillRequest,
    responses(
        (status = 201, description = "Skill created", body = SkillDto),
        (status = 400, description = "Malformed request", body = super::dto::ErrorBody),
        (status = 409, description = "A skill already exists at this path", body = super::dto::ErrorBody),
        (status = 422, description = "The skill is invalid, e.g. frontmatter name does not match the path", body = super::dto::ErrorBody),
    ),
)]
pub async fn create_skill(
    State(state): State<AppState>,
    caller: Caller,
    ApiJson(body): ApiJson<CreateSkillRequest>,
) -> Result<(StatusCode, Json<SkillDto>), ApiError> {
    check_path(&body.path)?;
    let files = body
        .files
        .into_iter()
        .map(file_input_to_skill_file)
        .collect::<Result<Vec<_>, _>>()?;
    let path = body.path;
    let store = state.writer.clone();
    // The store returns the skill as it was stored, in the same transaction as the write.
    let summary = store.create_skill(&caller.0, &path, files).await?;
    tracing::info!(target: "audit", actor = %caller.0, skill = %path, "created skill");
    Ok((StatusCode::CREATED, Json(SkillDto::from(&summary))))
}

/// Downloads a skill and all of its files as one zip archive. The files sit at the archive's root, so
/// unzipping into a directory named after the skill gives a valid skill directory.
#[utoipa::path(
    get,
    path = "/api/v1/skills/{path}/archive",
    tag = "skills",
    params(("path" = String, Path, description = "Skill path, percent-encoded, e.g. acme%2Fbilling%2Frefunds")),
    responses(
        (status = 200, description = "Zip archive of the skill", content_type = "application/zip", body = Vec<u8>),
        (status = 404, description = "No such skill", body = super::dto::ErrorBody),
    ),
)]
pub async fn download_skill(
    State(state): State<AppState>,
    Path(path): Path<String>,
) -> Result<Response, ApiError> {
    check_path(&path)?;
    let store = state.skills.clone();
    // Only the skill's own files: files of nested skills belong to those skills.
    let files = store
        .read_own_files(&path)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("unknown skill: {path}")))?;

    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    for found in &files {
        archive
            .start_file(found.file.path.as_str(), options)
            .map_err(ApiError::internal)?;
        archive
            .write_all(&found.file.content)
            .map_err(ApiError::internal)?;
    }
    let bytes = archive.finish().map_err(ApiError::internal)?.into_inner();

    // The skill name is a path segment, so keep only characters that are safe in a filename.
    let stem: String = path
        .rsplit('/')
        .next()
        .unwrap_or("skill")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    let disposition = format!("attachment; filename=\"{stem}.zip\"");
    Ok((
        [
            (CONTENT_TYPE, HeaderValue::from_static("application/zip")),
            (
                CONTENT_DISPOSITION,
                HeaderValue::from_str(&disposition).map_err(ApiError::internal)?,
            ),
        ],
        bytes,
    )
        .into_response())
}

/// Returns one skill with its metadata and file manifest.
#[utoipa::path(
    get,
    path = "/api/v1/skills/{path}",
    tag = "skills",
    params(("path" = String, Path, description = "Skill path, percent-encoded, e.g. acme%2Fbilling%2Frefunds")),
    responses(
        (status = 200, description = "The skill", body = SkillDto),
        (status = 404, description = "No such skill", body = super::dto::ErrorBody),
    ),
)]
pub async fn get_skill(
    State(state): State<AppState>,
    Path(path): Path<String>,
) -> Result<Json<SkillDto>, ApiError> {
    check_path(&path)?;
    let store = state.skills.clone();
    let lookup = path.clone();
    let summary = store
        .get_skill(&lookup)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("unknown skill: {path}")))?;
    Ok(Json(SkillDto::from(&summary)))
}

/// Deletes a skill and all of its files.
#[utoipa::path(
    delete,
    path = "/api/v1/skills/{path}",
    tag = "skills",
    params(("path" = String, Path, description = "Skill path, percent-encoded")),
    responses(
        (status = 204, description = "Skill deleted"),
        (status = 404, description = "No such skill", body = super::dto::ErrorBody),
    ),
)]
pub async fn delete_skill(
    State(state): State<AppState>,
    caller: Caller,
    Path(path): Path<String>,
) -> Result<StatusCode, ApiError> {
    check_path(&path)?;
    let store = state.writer.clone();
    store.delete_skill(&path).await?;
    // A deleted skill leaves no row to record the actor on, so the audit log keeps it.
    tracing::info!(target: "audit", actor = %caller.0, skill = %path, "deleted skill");
    Ok(StatusCode::NO_CONTENT)
}

/// Reads one file of a skill, including its content.
#[utoipa::path(
    get,
    path = "/api/v1/skills/{path}/files/{file}",
    tag = "skills",
    params(
        ("path" = String, Path, description = "Skill path, percent-encoded"),
        ("file" = String, Path, description = "File path inside the skill, percent-encoded; e.g. SKILL.md or references%2Fchecklist.md"),
    ),
    responses(
        (status = 200, description = "The file", body = FileDto),
        (status = 404, description = "No such skill or file", body = super::dto::ErrorBody),
    ),
)]
pub async fn read_file(
    State(state): State<AppState>,
    Path((path, file)): Path<(String, String)>,
) -> Result<Json<FileDto>, ApiError> {
    check_path(&path)?;
    check_path(&file)?;
    let rest = format!("{path}/{file}");
    let store = state.skills.clone();
    let found = store
        .read_file(&rest)
        .await?
        .filter(|f| f.skill_path == path)
        .ok_or_else(|| ApiError::not_found(format!("file not found: {file} in skill {path}")))?;
    let file = found.file;
    let (content, encoding) = match String::from_utf8(file.content.clone()) {
        Ok(text) => (text, Encoding::Utf8),
        Err(_) => {
            use base64::Engine as _;
            (
                base64::engine::general_purpose::STANDARD.encode(&file.content),
                Encoding::Base64,
            )
        }
    };
    Ok(Json(FileDto {
        skill: found.skill_path,
        path: file.path,
        mime_type: file.mime_type,
        digest: file.digest,
        size: file.size,
        encoding,
        content,
    }))
}

/// Creates or replaces one file in an existing skill. The request body is the file's content,
/// streamed to object storage as it arrives. The file is limited to 16 MiB.
///
/// Send the file's current digest in `If-Match` to replace it, as `sha256:<hex>` (quotes are
/// optional). Omit the header only when creating the file. A mismatch returns 409.
///
/// Writing `SKILL.md` must keep its `name` equal to the skill name and include a `description`.
/// `SKILL.md` is read whole, since its frontmatter defines the skill.
#[utoipa::path(
    put,
    path = "/api/v1/skills/{path}/files/{file}",
    tag = "skills",
    params(
        ("path" = String, Path, description = "Skill path, percent-encoded"),
        ("file" = String, Path, description = "File path inside the skill, percent-encoded"),
        ("If-Match" = Option<String>, Header, description = "Current digest of the file, required when it exists"),
    ),
    request_body(content = String, content_type = "application/octet-stream", description = "The file's raw content"),
    responses(
        (status = 200, description = "File written", body = FileMetaDto),
        (status = 400, description = "Malformed request", body = super::dto::ErrorBody),
        (status = 404, description = "No such skill", body = super::dto::ErrorBody),
        (status = 409, description = "If-Match does not match the current file", body = super::dto::ErrorBody),
        (status = 422, description = "The write would make the skill invalid, or the file is larger than 16 MiB", body = super::dto::ErrorBody),
    ),
)]
pub async fn write_file(
    State(state): State<AppState>,
    caller: Caller,
    Path((path, file)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<FileMetaDto>, ApiError> {
    check_path(&path)?;
    check_path(&file)?;
    let expected = if_match(&headers)?;
    let store = state.writer.clone();

    if file.rsplit('/').next() == Some(SKILL_FILE) {
        let bytes = to_bytes(body, MAX_BYTES_PER_SKILL as usize)
            .await
            .map_err(|_| {
                ApiError::invalid("SKILL.md is larger than 16 MiB or could not be read")
            })?;
        let skill_file = SkillFile::new(file.clone(), bytes.to_vec());
        let meta = FileMetaDto {
            skill: path.clone(),
            path: file,
            digest: skill_file.digest.clone(),
            size: skill_file.size,
        };
        store
            .write_file(&caller.0, &path, skill_file, expected.as_deref())
            .await?;
        tracing::info!(target: "audit", actor = %caller.0, skill = %path, file = %meta.path, "wrote file");
        return Ok(Json(meta));
    }

    let mut reader = Box::pin(StreamReader::new(
        body.into_data_stream()
            .map_err(|e| std::io::Error::other(e.to_string())),
    ));
    let stored = store
        .write_file_stream(&caller.0, &path, &file, &mut reader, expected.as_deref())
        .await?;
    tracing::info!(target: "audit", actor = %caller.0, skill = %path, file = %file, "wrote file");
    Ok(Json(FileMetaDto {
        skill: path,
        path: file,
        digest: stored.digest,
        size: stored.size,
    }))
}

/// The digest from an `If-Match` header, without quotes. Absent means the file must not exist.
fn if_match(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let Some(value) = headers.get(IF_MATCH) else {
        return Ok(None);
    };
    let text = value
        .to_str()
        .map_err(|_| ApiError::bad_request("If-Match is not valid text"))?;
    Ok(Some(text.trim().trim_matches('"').to_string()))
}

/// Deletes one file from a skill. `SKILL.md` cannot be deleted; delete the skill instead.
#[utoipa::path(
    delete,
    path = "/api/v1/skills/{path}/files/{file}",
    tag = "skills",
    params(
        ("path" = String, Path, description = "Skill path, percent-encoded"),
        ("file" = String, Path, description = "File path inside the skill, percent-encoded"),
        ("If-Match" = String, Header, description = "Current digest of the file, as sha256:<hex>. Required."),
    ),
    responses(
        (status = 204, description = "File deleted"),
        (status = 400, description = "If-Match is missing", body = super::dto::ErrorBody),
        (status = 404, description = "No such skill or file", body = super::dto::ErrorBody),
        (status = 409, description = "If-Match does not match the current file", body = super::dto::ErrorBody),
        (status = 422, description = "SKILL.md cannot be deleted", body = super::dto::ErrorBody),
    ),
)]
pub async fn delete_file(
    State(state): State<AppState>,
    caller: Caller,
    Path((path, file)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    check_path(&path)?;
    check_path(&file)?;
    if file == SKILL_FILE {
        return Err(ApiError::invalid(
            "SKILL.md cannot be deleted; delete the skill instead",
        ));
    }
    let expected = if_match(&headers)?.ok_or_else(|| {
        ApiError::bad_request("If-Match with the file's current digest is required")
    })?;
    let store = state.writer.clone();
    store
        .delete_file(&caller.0, &path, &file, Some(&expected))
        .await?;
    tracing::info!(target: "audit", actor = %caller.0, skill = %path, file = %file, "deleted file");
    Ok(StatusCode::NO_CONTENT)
}
