//! Core domain types for serving agent skills over MCP.
//!
//! A skill is a directory containing a `SKILL.md` file plus optional supporting
//! files. This crate holds the rules shared by the storage and protocol layers:
//! path and URI validation, frontmatter parsing, digests and the
//! [`SkillSource`] trait the server reads through.

pub mod auth;
pub mod path;
pub mod skill_md;

use std::error::Error;

use async_trait::async_trait;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncRead;

pub use auth::{AuthError, Authenticator, Principal, Scope};
pub use path::{SKILL_FILE, skill_name, skill_uri};

/// Limits from the skills-over-MCP extension: at most 512 files and 16 MiB per skill.
pub const MAX_FILES_PER_SKILL: usize = 512;
pub const MAX_BYTES_PER_SKILL: u64 = 16 * 1024 * 1024;

/// Boxed error used by [`SkillSource`] so storage backends can use their own error types.
pub type BoxError = Box<dyn Error + Send + Sync>;

/// A file inside a skill, with its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFile {
    /// Path relative to the skill root, e.g. `references/checklist.md`.
    pub path: String,
    pub mime_type: String,
    /// `sha256:<64 hex>` digest of `content`.
    pub digest: String,
    pub size: u64,
    pub content: Vec<u8>,
}

impl SkillFile {
    pub fn new(path: String, content: Vec<u8>) -> Self {
        Self {
            mime_type: mime_type(&path),
            path,
            digest: digest(&content),
            size: content.len() as u64,
            content,
        }
    }
}

/// MIME type of a file, guessed from its path. Unknown extensions are `application/octet-stream`.
pub fn mime_type(path: &str) -> String {
    mime_guess::from_path(path)
        .first_or_octet_stream()
        .essence_str()
        .to_string()
}

/// A complete skill ready to be stored.
#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    /// Slash-separated path, e.g. `acme/billing/refunds`. The last segment is the skill name.
    pub path: String,
    pub frontmatter: Value,
    /// All files of the skill, including `SKILL.md`, sorted by path.
    pub files: Vec<SkillFile>,
}

/// Metadata of one file, as listed in a skill's resource manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub digest: String,
    pub size: u64,
}

/// A skill's metadata and file manifest, without file content.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillSummary {
    pub path: String,
    pub frontmatter: Value,
    pub files: Vec<FileEntry>,
    /// Whether this skill is owned by a declarative source and cannot be changed through the API.
    pub managed: bool,
}

/// A complete skill supplied by one declarative source snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct DeclarativeSkill {
    pub path: String,
    pub files: Vec<SkillFile>,
    /// Editable skills are retained and detached when their source is removed.
    pub editable: bool,
}

/// A single file resolved from a `skill://` URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContent {
    pub skill_path: String,
    pub file: SkillFile,
}

/// Who created a skill and who last changed it. Skills written before actors were recorded have
/// `None` in both fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writers {
    pub created_by: Option<String>,
    pub updated_by: Option<String>,
}

/// Read-only access to a skill library. Implemented by storage backends.
#[async_trait]
pub trait SkillSource: Send + Sync {
    /// Lists skills ordered by path, starting strictly after `after`, at most `limit` of them.
    async fn list_skills(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SkillSummary>, BoxError>;

    /// Looks up one skill by its path.
    async fn get_skill(&self, skill_path: &str) -> Result<Option<SkillSummary>, BoxError>;

    /// Resolves the part of a `skill://` URI after the scheme, e.g. `acme/billing/refunds/SKILL.md`.
    async fn read_file(&self, uri_rest: &str) -> Result<Option<FileContent>, BoxError>;

    /// The files a skill stores itself, with their content. Files of skills nested below it are
    /// left out. `None` when there is no such skill.
    async fn read_own_files(&self, skill_path: &str) -> Result<Option<Vec<FileContent>>, BoxError>;

    /// The recorded creator and last writer of a skill, or `None` if it does not exist.
    async fn skill_writers(&self, skill_path: &str) -> Result<Option<Writers>, BoxError>;
}

/// Whether the storage behind the service can be reached. Used by the readiness probe.
#[async_trait]
pub trait Health: Send + Sync {
    async fn ping(&self) -> Result<(), BoxError>;
}

/// Errors from changing a skill's files.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("unknown skill: {0}")]
    UnknownSkill(String),
    #[error("file not found in skill: {0}")]
    UnknownFile(String),
    #[error("skill already exists: {0}")]
    AlreadyExists(String),
    #[error("skill is managed by a declarative source: {0}")]
    Managed(String),
    #[error("conflict: expected digest {expected}, but the file is now {actual}")]
    Conflict { expected: String, actual: String },
    #[error("{0}")]
    Invalid(String),
    /// The request body ended or failed before the upload finished. The client's fault, not the
    /// server's, so it is not retried as a storage failure.
    #[error("upload interrupted before it finished")]
    UploadInterrupted,
    #[error("backend error: {0}")]
    Backend(BoxError),
}

/// Write access to existing skills. Implemented by storage backends.
#[async_trait]
pub trait SkillWriter: Send + Sync {
    /// Creates or replaces `file` in the skill at `skill_path`. `actor` is the caller, recorded as the
    /// writer.
    ///
    /// An existing file must be replaced with its current digest in `expected_digest`, so a
    /// concurrent change is not overwritten. A new file must be written with `None`.
    async fn write_file(
        &self,
        actor: &str,
        skill_path: &str,
        file: SkillFile,
        expected_digest: Option<&str>,
    ) -> Result<(), WriteError>;

    /// Creates a skill at `skill_path` with the given files and returns it as stored. The root
    /// `SKILL.md` is required. Any other `SKILL.md` in the files creates a nested skill at its
    /// directory, along with the files under that directory. Fails with `AlreadyExists` if a
    /// path is taken. `actor` is recorded as the creator.
    async fn create_skill(
        &self,
        actor: &str,
        skill_path: &str,
        files: Vec<SkillFile>,
    ) -> Result<SkillSummary, WriteError>;

    /// Deletes a skill, all of its files, and every skill nested below it.
    async fn delete_skill(&self, skill_path: &str) -> Result<(), WriteError>;

    /// Deletes a file from a skill. `SKILL.md` cannot be deleted. The file's current digest is
    /// required in `expected_digest`, as for `write_file`.
    async fn delete_file(
        &self,
        actor: &str,
        skill_path: &str,
        file_path: &str,
        expected_digest: Option<&str>,
    ) -> Result<(), WriteError>;

    /// Creates or replaces a file from content that arrives as a stream. The content is hashed and
    /// stored as it is read, so it is never held whole in memory. `SKILL.md` is not accepted here,
    /// since its frontmatter must be read whole; use [`SkillWriter::write_file`] for it. A file over
    /// 16 MiB fails with `Invalid`. `expected_digest` works as it does for `write_file`.
    async fn write_file_stream(
        &self,
        actor: &str,
        skill_path: &str,
        file_path: &str,
        body: &mut (dyn AsyncRead + Send + Unpin),
        expected_digest: Option<&str>,
    ) -> Result<StoredFile, WriteError>;
}

/// Applies complete snapshots from declarative sources such as a filesystem or Kubernetes CRD.
/// A source ID must remain stable across updates. An empty snapshot removes that source's
/// ownership; editable skills are retained and become ordinary, API-editable skills.
#[async_trait]
pub trait SkillReconciler: Send + Sync {
    async fn reconcile_source(
        &self,
        source_id: &str,
        skills: Vec<DeclarativeSkill>,
    ) -> Result<(), BoxError>;

    /// Lists stable IDs for a source namespace, used by adapters to find objects removed while
    /// they were offline.
    async fn list_sources(&self, prefix: &str) -> Result<Vec<String>, BoxError>;
}

/// What a streamed write stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFile {
    pub digest: String,
    pub size: u64,
}

/// Checks that a write of `content` to `file_path` in `skill_path` yields a valid skill file.
///
/// A `SKILL.md` anywhere in a skill's tree defines a skill: the root one defines `skill_path`,
/// and one in a subdirectory defines a nested skill named after that directory. Returns the
/// parsed frontmatter for any `SKILL.md`, so the backend can store it.
pub fn check_write(
    skill_path: &str,
    file_path: &str,
    content: &[u8],
) -> Result<Option<skill_md::Frontmatter>, WriteError> {
    path::validate_segments(skill_path).map_err(|e| WriteError::Invalid(e.to_string()))?;
    path::validate_segments(file_path).map_err(|e| WriteError::Invalid(e.to_string()))?;
    if file_path.split('/').next_back() != Some(SKILL_FILE) {
        return Ok(None);
    }
    let text = std::str::from_utf8(content)
        .map_err(|_| WriteError::Invalid("SKILL.md must be UTF-8 text".into()))?;
    let fm = skill_md::parse(text).map_err(|e| WriteError::Invalid(format!("SKILL.md: {e}")))?;
    // The name must match the directory that holds the SKILL.md.
    let dir_name = match file_path.rsplit_once('/') {
        Some((dir, _)) => skill_name(dir),
        None => skill_name(skill_path),
    };
    if fm.name != dir_name {
        return Err(WriteError::Invalid(format!(
            "frontmatter name {:?} must match the skill name {:?}",
            fm.name, dir_name
        )));
    }
    Ok(Some(fm))
}

/// `sha256:<hex>` digest of the given bytes.
pub fn digest(bytes: &[u8]) -> String {
    digest_of_hash(&Sha256::digest(bytes))
}

/// Formats a finished SHA-256 hash as a digest, for content hashed incrementally.
pub fn digest_of_hash(hash: &[u8]) -> String {
    let mut out = String::from("sha256:");
    for byte in hash {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_of_empty_input_is_known_value() {
        assert_eq!(
            digest(b""),
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn skill_file_detects_mime_and_size() {
        let file = SkillFile::new("references/notes.md".into(), b"# hi".to_vec());
        assert_eq!(file.mime_type, "text/markdown");
        assert_eq!(file.size, 4);
    }

    #[test]
    fn nested_skill_md_must_match_its_directory() {
        let ok = b"---\nname: refunds\ndescription: d\n---\n";
        let fm = check_write("acme/billing", "refunds/SKILL.md", ok).unwrap();
        assert_eq!(fm.unwrap().name, "refunds");

        let bad = b"---\nname: other\ndescription: d\n---\n";
        assert!(matches!(
            check_write("acme/billing", "refunds/SKILL.md", bad),
            Err(WriteError::Invalid(_))
        ));
    }

    #[test]
    fn root_skill_md_name_must_match_skill_path() {
        let ok = b"---\nname: git\ndescription: d\n---\n";
        assert!(check_write("git", "SKILL.md", ok).unwrap().is_some());
        let bad = b"---\nname: other\ndescription: d\n---\n";
        assert!(matches!(
            check_write("git", "SKILL.md", bad),
            Err(WriteError::Invalid(_))
        ));
    }

    #[test]
    fn skill_md_accepts_crlf_and_bom() {
        let crlf = b"\xEF\xBB\xBF---\r\nname: git\r\ndescription: d\r\n---\r\n# Body\r\n";
        let fm = check_write("git", "SKILL.md", crlf).unwrap().unwrap();
        assert_eq!(fm.name, "git");
    }

    #[test]
    fn skill_md_must_be_utf8() {
        assert!(matches!(
            check_write("git", "SKILL.md", &[0xff, 0xfe, 0x00]),
            Err(WriteError::Invalid(_))
        ));
    }

    #[test]
    fn only_skill_md_yields_frontmatter() {
        let fm = check_write("git", "references/notes.md", b"plain").unwrap();
        assert!(fm.is_none());
    }
}
