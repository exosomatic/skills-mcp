//! Validation of skill paths and `skill://` resource URIs.

use thiserror::Error;

pub const URI_SCHEME: &str = "skill://";
pub const SKILL_FILE: &str = "SKILL.md";

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PathError {
    #[error("path is empty")]
    Empty,
    #[error(
        "invalid path segment {0:?}: segments must be non-empty and use only [A-Za-z0-9._-], and may not be \".\" or \"..\""
    )]
    InvalidSegment(String),
    #[error("URI must start with skill://")]
    BadScheme,
}

/// Checks that `path` is a non-empty, slash-separated list of safe segments.
pub fn validate_segments(path: &str) -> Result<(), PathError> {
    if path.is_empty() {
        return Err(PathError::Empty);
    }
    for segment in path.split('/') {
        let safe = !segment.is_empty()
            && segment != "."
            && segment != ".."
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        if !safe {
            return Err(PathError::InvalidSegment(segment.to_string()));
        }
    }
    Ok(())
}

/// The skill's name: the last segment of its path.
pub fn skill_name(skill_path: &str) -> &str {
    skill_path
        .rsplit_once('/')
        .map_or(skill_path, |(_, name)| name)
}

/// Builds `skill://<skill_path>/<file_path>`.
pub fn skill_uri(skill_path: &str, file_path: &str) -> String {
    format!("{URI_SCHEME}{skill_path}/{file_path}")
}

/// Strips the scheme from a `skill://` URI and validates the remaining path.
pub fn split_uri(uri: &str) -> Result<&str, PathError> {
    let rest = uri.strip_prefix(URI_SCHEME).ok_or(PathError::BadScheme)?;
    validate_segments(rest)?;
    Ok(rest)
}

/// Every way to split `rest` into a skill path and a file path, shortest skill path first.
///
/// A URI like `skill://acme/billing/refunds/SKILL.md` may belong to skill `acme`
/// (file `billing/refunds/SKILL.md`) or to skill `acme/billing/refunds`. Storage
/// resolves the ambiguity by preferring the longest matching skill path.
pub fn split_candidates(rest: &str) -> Vec<(String, String)> {
    let segments: Vec<&str> = rest.split('/').collect();
    (1..segments.len())
        .map(|i| (segments[..i].join("/"), segments[i..].join("/")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_nested_skill_paths() {
        assert!(validate_segments("acme/billing/refunds").is_ok());
        assert!(validate_segments("pdf-processing").is_ok());
        assert!(validate_segments("v1.2_skill").is_ok());
    }

    #[test]
    fn rejects_traversal_and_empty_segments() {
        assert!(validate_segments("").is_err());
        assert!(validate_segments("a//b").is_err());
        assert!(validate_segments("a/../b").is_err());
        assert!(validate_segments("./a").is_err());
        assert!(validate_segments("a b").is_err());
        assert!(validate_segments("/abs").is_err());
    }

    #[test]
    fn split_uri_requires_scheme_and_valid_path() {
        assert_eq!(split_uri("skill://git/SKILL.md"), Ok("git/SKILL.md"));
        assert_eq!(split_uri("file://git/SKILL.md"), Err(PathError::BadScheme));
        assert!(split_uri("skill://git/../etc").is_err());
    }

    #[test]
    fn candidates_cover_every_split() {
        assert_eq!(
            split_candidates("acme/billing/SKILL.md"),
            vec![
                ("acme".to_string(), "billing/SKILL.md".to_string()),
                ("acme/billing".to_string(), "SKILL.md".to_string()),
            ]
        );
    }

    #[test]
    fn name_is_last_segment() {
        assert_eq!(skill_name("acme/billing/refunds"), "refunds");
        assert_eq!(skill_name("git"), "git");
    }
}
