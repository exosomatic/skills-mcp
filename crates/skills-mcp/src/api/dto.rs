//! Request and response bodies of the management API.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use skills_core::{FileEntry, SkillSummary};
use utoipa::{IntoParams, ToSchema};

/// How a file's content is encoded in JSON.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Encoding {
    /// UTF-8 text.
    #[default]
    Utf8,
    /// Standard base64, for binary content.
    Base64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FileEntryDto {
    /// Path relative to the skill root, e.g. `references/checklist.md`.
    pub path: String,
    /// `sha256:<hex>` digest of the file content.
    pub digest: String,
    pub size: u64,
}

impl From<&FileEntry> for FileEntryDto {
    fn from(f: &FileEntry) -> Self {
        Self {
            path: f.path.clone(),
            digest: f.digest.clone(),
            size: f.size,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SkillDto {
    /// Slash-separated skill path, e.g. `acme/billing/refunds`.
    pub path: String,
    /// The last segment of `path`.
    pub name: String,
    pub description: String,
    /// Parsed `SKILL.md` frontmatter, passed through verbatim.
    #[schema(value_type = Object)]
    pub frontmatter: Value,
    pub files: Vec<FileEntryDto>,
}

impl From<&SkillSummary> for SkillDto {
    fn from(s: &SkillSummary) -> Self {
        Self {
            path: s.path.clone(),
            name: skills_core::skill_name(&s.path).to_string(),
            description: s
                .frontmatter
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            frontmatter: s.frontmatter.clone(),
            files: s.files.iter().map(FileEntryDto::from).collect(),
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SkillPageDto {
    pub skills: Vec<SkillDto>,
    /// Pass as `cursor` to fetch the next page. Absent on the last page.
    pub next_cursor: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    /// Return skills whose path sorts after this value (`next_cursor` from the previous page).
    pub cursor: Option<String>,
    /// Page size, 1 to 100. Defaults to 50.
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchQuery {
    /// Terms to search in skill paths, names, and descriptions.
    pub q: String,
    /// Return matching paths after this value (`next_cursor` from the previous page).
    pub cursor: Option<String>,
    /// Page size, 1 to 100. Defaults to 50.
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct FileInput {
    /// Path relative to the skill root. A `SKILL.md` below the root defines a nested skill.
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub encoding: Encoding,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateSkillRequest {
    /// Path of the new skill, e.g. `acme/billing/refunds`. Its last segment must match the
    /// `name` in the `SKILL.md` frontmatter.
    pub path: String,
    /// Files of the skill. Must include `SKILL.md`.
    pub files: Vec<FileInput>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FileDto {
    pub skill: String,
    pub path: String,
    pub mime_type: String,
    pub digest: String,
    pub size: u64,
    pub encoding: Encoding,
    /// File content, as text or base64 depending on `encoding`.
    pub content: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FileMetaDto {
    pub skill: String,
    pub path: String,
    pub digest: String,
    pub size: u64,
}

/// How the web UI signs users in. Carries no secrets.
#[derive(Debug, Serialize, ToSchema)]
pub struct AuthConfigDto {
    /// Whether browser sessions are set up, which the UI needs for any sign-in.
    pub sessions: bool,
    /// The identity provider for "sign in with", or `null` when only API keys are offered.
    pub oidc_issuer: Option<String>,
}

/// The caller of a request.
#[derive(Debug, Serialize, ToSchema)]
pub struct PrincipalDto {
    /// Who the caller is: an API key's name, or `oidc:<subject>`.
    pub name: String,
    /// `read` and `write`, as granted.
    pub scopes: Vec<String>,
}

impl From<skills_core::Principal> for PrincipalDto {
    fn from(p: skills_core::Principal) -> Self {
        Self {
            name: p.name,
            scopes: p.scopes.iter().map(|s| s.as_str().to_string()).collect(),
        }
    }
}

/// An API key to start a browser session with.
#[derive(Debug, Deserialize, ToSchema)]
pub struct KeySessionDto {
    /// The key, `sk_…`. It is checked and not stored.
    pub key: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorDetail {
    /// Machine-readable code, e.g. `not_found`, `conflict`, `invalid`.
    pub code: String,
    pub message: String,
}

/// A key to create. Its name and scopes are checked by the server.
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateKeyDto {
    /// Letters, digits, `-`, `_` and `.`, up to 64 characters. Unique among keys.
    pub name: String,
    /// Any of `read`, `write`, `admin`. You can grant only scopes you hold yourself.
    pub scopes: Vec<String>,
}

/// A key as listed. The key itself is never shown again after it is created.
#[derive(Debug, Serialize, ToSchema)]
pub struct KeyDto {
    pub name: String,
    pub scopes: Vec<String>,
    /// Who created the key: a caller's name, or `cli`. Empty for keys made before this was recorded.
    pub created_by: Option<String>,
    pub revoked: bool,
}

/// A key just created. `key` is shown once: store it now.
#[derive(Debug, Serialize, ToSchema)]
pub struct CreatedKeyDto {
    pub name: String,
    pub scopes: Vec<String>,
    pub key: String,
}
