//! Database helpers shared by the read and write paths. Everything here runs inside the caller's
//! connection or transaction.

use std::collections::HashMap;

use diesel::prelude::*;
use diesel::result::DatabaseErrorKind;
use diesel::sql_types::{Array, BigInt, Text};
use diesel_async::{AsyncPgConnection, RunQueryDsl};
use serde_json::Value;
use skills_core::path::skill_name;
use skills_core::{FileEntry, SkillSummary, WriteError};
use skills_core::{MAX_BYTES_PER_SKILL, MAX_FILES_PER_SKILL};

use crate::models::{NewSkill, NewSkillFile, SkillRow};
use crate::schema::{skill_files, skills};

/// A file as it is stored: its metadata, and the object that holds its content.
#[derive(Debug, Clone)]
pub(crate) struct Placed {
    /// Path relative to the owning skill.
    pub path: String,
    pub mime_type: String,
    pub digest: String,
    pub size: u64,
    pub key: String,
}

/// Errors inside a write transaction. Diesel needs the closure error type to be convertible from
/// `diesel::result::Error`, which `WriteError` cannot be from this crate.
pub(crate) enum TxError {
    Write(WriteError),
    Db(diesel::result::Error),
}

impl From<WriteError> for TxError {
    fn from(e: WriteError) -> Self {
        TxError::Write(e)
    }
}

impl From<diesel::result::Error> for TxError {
    fn from(e: diesel::result::Error) -> Self {
        TxError::Db(e)
    }
}

impl TxError {
    pub(crate) fn into_write_error(self) -> WriteError {
        match self {
            TxError::Write(e) => e,
            TxError::Db(e) => WriteError::Backend(Box::new(e)),
        }
    }
}

/// Inserts a skill row and its files, with `files` paths relative to the skill. `actor` is recorded as
/// the creator and last writer.
pub(crate) async fn insert_skill(
    conn: &mut AsyncPgConnection,
    path: &str,
    frontmatter: &Value,
    files: &[Placed],
    actor: &str,
) -> Result<(), diesel::result::Error> {
    let description = frontmatter
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let skill_id: i64 = diesel::insert_into(skills::table)
        .values(NewSkill {
            path,
            name: skill_name(path),
            description,
            frontmatter,
            created_by: actor,
            updated_by: actor,
        })
        .returning(skills::id)
        .get_result(conn)
        .await?;
    for file in files {
        insert_placed(conn, skill_id, file, actor).await?;
    }
    Ok(())
}

/// Inserts a new skill. A unique violation on its path means a concurrent create won the race.
pub(crate) async fn insert_skill_for_path(
    conn: &mut AsyncPgConnection,
    path: &str,
    frontmatter: &Value,
    files: &[Placed],
    actor: &str,
) -> Result<(), TxError> {
    insert_skill(conn, path, frontmatter, files, actor)
        .await
        .map_err(|e| match e {
            diesel::result::Error::DatabaseError(DatabaseErrorKind::UniqueViolation, _) => {
                TxError::Write(WriteError::AlreadyExists(path.to_string()))
            }
            other => TxError::Db(other),
        })
}

/// Stores one file's metadata under `skill_id`.
pub(crate) async fn insert_placed(
    conn: &mut AsyncPgConnection,
    skill_id: i64,
    file: &Placed,
    actor: &str,
) -> Result<(), diesel::result::Error> {
    diesel::insert_into(skill_files::table)
        .values(NewSkillFile {
            skill_id,
            file_path: &file.path,
            mime_type: &file.mime_type,
            digest: &file.digest,
            size: file.size as i64,
            object_key: &file.key,
            updated_by: actor,
        })
        .execute(conn)
        .await?;
    Ok(())
}

/// Records `actor` as the last writer of a skill, after a change to its files.
pub(crate) async fn record_writer(
    conn: &mut AsyncPgConnection,
    skill_id: i64,
    actor: &str,
) -> Result<(), diesel::result::Error> {
    diesel::update(skills::table.filter(skills::id.eq(skill_id)))
        .set(skills::updated_by.eq(actor))
        .execute(conn)
        .await?;
    Ok(())
}

/// Every prefix of `path` that ends at a segment, e.g. `a`, `a/b` and `a/b/c` for `a/b/c`.
pub(crate) fn path_prefixes(path: &str) -> Vec<String> {
    let segments: Vec<&str> = path.split('/').collect();
    (1..=segments.len())
        .map(|i| segments[..i].join("/"))
        .collect()
}

/// Directories that contain `file_path`, outermost first, e.g. `a`, `a/b` for `a/b/c.md`.
pub(crate) fn dir_prefixes(file_path: &str) -> Vec<String> {
    let segments: Vec<&str> = file_path.split('/').collect();
    (1..segments.len())
        .map(|i| segments[..i].join("/"))
        .collect()
}

/// Escapes `LIKE` wildcards, so a skill path matches itself literally.
pub(crate) fn escape_like(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Pattern matching every path below `path`.
pub(crate) fn descendant_pattern(path: &str) -> String {
    format!("{}/%", escape_like(path))
}

/// `file_path` relative to `skill_path`, for a file stored in the skill `row_path`.
pub(crate) fn relative_to(skill_path: &str, row_path: &str, file_path: &str) -> String {
    match row_path
        .strip_prefix(skill_path)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        Some(dir) => format!("{dir}/{file_path}"),
        None => file_path.to_string(),
    }
}

#[derive(QueryableByName)]
struct ManifestRow {
    #[diesel(sql_type = Text)]
    skill_path: String,
    #[diesel(sql_type = Text)]
    file_path: String,
    #[diesel(sql_type = Text)]
    digest: String,
    #[diesel(sql_type = BigInt)]
    size: i64,
}

#[derive(QueryableByName)]
struct UsageRow {
    #[diesel(sql_type = BigInt)]
    files: i64,
    #[diesel(sql_type = BigInt)]
    bytes: i64,
}

/// The resource manifests of several skills in one query. A skill's manifest holds its own files
/// plus the files of every skill nested below it, with paths relative to the skill. Each list is
/// sorted by path, so manifests are deterministic.
pub(crate) async fn manifests(
    conn: &mut AsyncPgConnection,
    roots: &[String],
) -> Result<HashMap<String, Vec<FileEntry>>, diesel::result::Error> {
    let mut out: HashMap<String, Vec<FileEntry>> =
        roots.iter().map(|r| (r.clone(), Vec::new())).collect();
    if roots.is_empty() {
        return Ok(out);
    }
    let patterns: Vec<String> = roots.iter().map(|r| descendant_pattern(r)).collect();
    let rows: Vec<ManifestRow> = diesel::sql_query(
        "SELECT s.path AS skill_path, f.file_path, f.digest, f.size \
         FROM skill_files f JOIN skills s ON s.id = f.skill_id \
         WHERE s.path = ANY($1) OR s.path LIKE ANY($2)",
    )
    .bind::<Array<Text>, _>(roots)
    .bind::<Array<Text>, _>(&patterns)
    .load(conn)
    .await?;
    for row in rows {
        // A file belongs to every requested root that is the skill itself or one of its ancestors.
        for prefix in path_prefixes(&row.skill_path) {
            if let Some(entries) = out.get_mut(&prefix) {
                entries.push(FileEntry {
                    path: relative_to(&prefix, &row.skill_path, &row.file_path),
                    digest: row.digest.clone(),
                    size: row.size as u64,
                });
            }
        }
    }
    for entries in out.values_mut() {
        entries.sort_by(|a, b| a.path.cmp(&b.path));
    }
    Ok(out)
}

/// Number of files and total bytes of a skill's manifest, counted in the database.
async fn usage(
    conn: &mut AsyncPgConnection,
    skill_path: &str,
) -> Result<(i64, i64), diesel::result::Error> {
    let row: UsageRow = diesel::sql_query(
        "SELECT COUNT(*)::bigint AS files, COALESCE(SUM(f.size), 0)::bigint AS bytes \
         FROM skill_files f JOIN skills s ON s.id = f.skill_id \
         WHERE s.path = $1 OR s.path LIKE $2",
    )
    .bind::<Text, _>(skill_path)
    .bind::<Text, _>(descendant_pattern(skill_path))
    .get_result(conn)
    .await?;
    Ok((row.files, row.bytes))
}

/// The stored skill at `skill_path`, read inside the caller's transaction.
pub(crate) async fn load_summary(
    conn: &mut AsyncPgConnection,
    skill_path: &str,
) -> Result<SkillSummary, diesel::result::Error> {
    let row: SkillRow = skills::table
        .filter(skills::path.eq(skill_path))
        .select(SkillRow::as_select())
        .first(conn)
        .await?;
    let files = manifests(conn, std::slice::from_ref(&row.path))
        .await?
        .remove(&row.path)
        .unwrap_or_default();
    Ok(SkillSummary {
        files,
        path: row.path,
        frontmatter: row.frontmatter,
        managed: row.managed,
    })
}

/// Locks the skill row for the rest of the transaction and returns its id.
pub(crate) async fn lock_skill(
    conn: &mut AsyncPgConnection,
    skill_path: &str,
) -> Result<i64, TxError> {
    lock_skill_mode(conn, skill_path, false).await
}

/// Locks a skill for an explicit declarative reconciliation operation.
pub(crate) async fn lock_skill_reconcile(
    conn: &mut AsyncPgConnection,
    skill_path: &str,
) -> Result<i64, TxError> {
    lock_skill_mode(conn, skill_path, true).await
}

async fn lock_skill_mode(
    conn: &mut AsyncPgConnection,
    skill_path: &str,
    allow_managed: bool,
) -> Result<i64, TxError> {
    let row: Option<(i64, bool)> = skills::table
        .filter(skills::path.eq(skill_path))
        .select((skills::id, skills::managed))
        .for_update()
        .first(conn)
        .await
        .optional()?;
    let Some((id, managed)) = row else {
        return Err(TxError::Write(WriteError::UnknownSkill(
            skill_path.to_string(),
        )));
    };
    if managed && !allow_managed {
        return Err(TxError::Write(WriteError::Managed(skill_path.to_string())));
    }
    Ok(id)
}

/// The skill that stores `file_path` within `skill_path`: the deepest existing nested skill
/// whose directory contains the file, or `skill_path` itself. Returns that skill's path and
/// the file's path relative to it.
pub(crate) async fn owner_of(
    conn: &mut AsyncPgConnection,
    skill_path: &str,
    file_path: &str,
) -> Result<(String, String), diesel::result::Error> {
    let candidates: Vec<String> = dir_prefixes(file_path)
        .iter()
        .map(|dir| format!("{skill_path}/{dir}"))
        .collect();
    if candidates.is_empty() {
        return Ok((skill_path.to_string(), file_path.to_string()));
    }
    let owner = skills::table
        .filter(skills::path.eq_any(&candidates))
        .select(skills::path)
        .load::<String>(conn)
        .await?
        .into_iter()
        .max_by_key(|p| p.len());
    match owner {
        None => Ok((skill_path.to_string(), file_path.to_string())),
        Some(owner) => {
            let dir = &owner[skill_path.len() + 1..];
            let rel = file_path[dir.len() + 1..].to_string();
            Ok((owner, rel))
        }
    }
}

/// The digest of the file at `file_path` in the skill with id `skill_id`, if it exists.
pub(crate) async fn current_digest(
    conn: &mut AsyncPgConnection,
    skill_id: i64,
    file_path: &str,
) -> Result<Option<String>, diesel::result::Error> {
    skill_files::table
        .filter(skill_files::skill_id.eq(skill_id))
        .filter(skill_files::file_path.eq(file_path))
        .select(skill_files::digest)
        .first::<String>(conn)
        .await
        .optional()
}

/// Checks the digest a caller expects the file to have. A file that exists must be changed or
/// deleted with its current digest, so a stale client cannot overwrite a concurrent change. A
/// file that does not exist yet must be written without one.
pub(crate) fn check_expected(
    current: Option<&str>,
    expected: Option<&str>,
) -> Result<(), WriteError> {
    if current == expected {
        return Ok(());
    }
    Err(WriteError::Conflict {
        expected: expected.unwrap_or("(none given)").to_string(),
        actual: current.unwrap_or("none").to_string(),
    })
}

/// Checks that a skill can be created at `new_path` without taking over files that an existing
/// skill above it stores inside that directory.
pub(crate) async fn check_path_free(
    conn: &mut AsyncPgConnection,
    new_path: &str,
) -> Result<(), TxError> {
    let ancestors: Vec<String> = path_prefixes(new_path)
        .into_iter()
        .filter(|p| p.as_str() != new_path)
        .collect();
    if ancestors.is_empty() {
        return Ok(());
    }
    let existing: Vec<(i64, String)> = skills::table
        .filter(skills::path.eq_any(&ancestors))
        .select((skills::id, skills::path))
        .load(conn)
        .await?;
    for (id, ancestor) in existing {
        let rel = &new_path[ancestor.len() + 1..];
        let inside: i64 = skill_files::table
            .filter(skill_files::skill_id.eq(id))
            .filter(skill_files::file_path.like(format!("{}/%", escape_like(rel))))
            .count()
            .get_result(conn)
            .await?;
        if inside > 0 {
            return Err(TxError::Write(WriteError::Invalid(format!(
                "{ancestor} has files inside {rel}; move or delete them before creating the nested skill {new_path}"
            ))));
        }
    }
    Ok(())
}

/// Ensures every existing skill that contains `changed_path` stays within the per-skill limits.
/// A skill's limits count the files of the skills nested below it. Run after the change, so the
/// database holds the new state.
pub(crate) async fn check_skill_limits(
    conn: &mut AsyncPgConnection,
    changed_path: &str,
) -> Result<(), TxError> {
    let existing: Vec<String> = skills::table
        .filter(skills::path.eq_any(path_prefixes(changed_path)))
        .select(skills::path)
        .load(conn)
        .await?;
    for path in existing {
        let (count, bytes) = usage(conn, &path).await?;
        if count > MAX_FILES_PER_SKILL as i64 {
            return Err(TxError::Write(WriteError::Invalid(format!(
                "skill {path} would have more than {MAX_FILES_PER_SKILL} files, counting nested skills"
            ))));
        }
        if bytes > MAX_BYTES_PER_SKILL as i64 {
            return Err(TxError::Write(WriteError::Invalid(format!(
                "skill {path} would be larger than {MAX_BYTES_PER_SKILL} bytes, counting nested skills"
            ))));
        }
    }
    Ok(())
}
