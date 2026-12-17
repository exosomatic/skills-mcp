//! Writes to skills.
//!
//! A write checks its preconditions, uploads any new content under fresh keys, and then commits its
//! metadata in one transaction. Content from a write that does not commit is removed on a
//! best-effort basis, and garbage collection removes whatever that misses.

use std::time::Instant;

use async_compression::Level;
use async_compression::tokio::bufread::ZstdEncoder;
use async_trait::async_trait;
use diesel::prelude::*;
use diesel_async::{AsyncConnection, RunQueryDsl};
use futures::{StreamExt, TryStreamExt};
use skills_core::path::{SKILL_FILE, validate_segments};
use skills_core::{
    BoxError, DeclarativeSkill, MAX_BYTES_PER_SKILL, MAX_FILES_PER_SKILL, Skill, SkillFile,
    SkillReconciler, SkillSummary, SkillWriter, WriteError, check_write,
};
use tokio::io::{AsyncRead, BufReader};

use crate::blob::new_content_key;
use crate::queries::{
    Placed, TxError, check_expected, check_path_free, check_skill_limits, current_digest,
    dir_prefixes, insert_placed, insert_skill_for_path, load_summary, lock_skill,
    lock_skill_reconcile, owner_of, record_writer,
};
use crate::schema::{skill_file_sources, skill_files, skill_source_skills, skill_sources, skills};
use crate::stream::{DigestTap, Measured};
use crate::{COMPRESSION_LEVEL, PgSkillStore, UPLOAD_CONCURRENCY, metrics};
use skills_core::StoredFile;

/// Content prepared for upload: its metadata, and the compressed body for its object.
struct Prepared {
    placed: Placed,
    body: Vec<u8>,
}

/// Compresses a file and gives it a fresh object key. The digest and size come from the content,
/// never from the caller's fields.
fn prepare(file: &SkillFile) -> Result<Prepared, WriteError> {
    let body = zstd::encode_all(file.content.as_slice(), COMPRESSION_LEVEL)
        .map_err(|e| WriteError::Backend(Box::new(e)))?;
    Ok(Prepared {
        placed: Placed {
            path: file.path.clone(),
            mime_type: file.mime_type.clone(),
            digest: skills_core::digest(&file.content),
            size: file.content.len() as u64,
            key: new_content_key(),
        },
        body,
    })
}

/// Refuses a create that is over the per-skill limits, before anything is uploaded. The
/// transaction checks the stored state again, which also counts any parent skill.
fn check_create_limits(files: &[SkillFile]) -> Result<(), WriteError> {
    if files.len() > MAX_FILES_PER_SKILL {
        return Err(WriteError::Invalid(format!(
            "a skill may have at most {MAX_FILES_PER_SKILL} files, counting nested skills"
        )));
    }
    let bytes: u64 = files.iter().map(|f| f.size).sum();
    if bytes > MAX_BYTES_PER_SKILL {
        return Err(WriteError::Invalid(format!(
            "a skill may be at most {MAX_BYTES_PER_SKILL} bytes, counting nested skills"
        )));
    }
    Ok(())
}

impl PgSkillStore {
    /// Uploads each `(key, body)`, a few at a time. Runs before the metadata transaction, so a
    /// committed row never points at missing content. If any upload fails, the rest are removed.
    pub(crate) async fn upload(&self, objects: Vec<(String, Vec<u8>)>) -> Result<(), BoxError> {
        let keys: Vec<String> = objects.iter().map(|(key, _)| key.clone()).collect();
        let result = futures::stream::iter(objects)
            .map(|(key, body)| async move { self.blobs.put(&key, &body).await })
            .buffer_unordered(UPLOAD_CONCURRENCY)
            .try_collect::<Vec<()>>()
            .await;
        if result.is_err() {
            self.discard(keys).await;
        }
        result.map(|_| ())
    }

    /// Removes content that no committed row will name. Best effort: garbage collection removes
    /// whatever this misses.
    pub(crate) async fn discard(&self, keys: Vec<String>) {
        for key in keys {
            if let Err(e) = self.blobs.delete(&key).await {
                tracing::warn!(error = %e, %key, "could not remove uncommitted content; garbage collection will");
            }
        }
    }

    /// Refuses a write before its content is uploaded when the skill is missing or the expected
    /// digest is stale. The transaction checks again, so this only spares uploads from clients that
    /// are behind.
    async fn precheck_digest(
        &self,
        skill_path: &str,
        file_path: &str,
        expected: Option<&str>,
    ) -> Result<(), WriteError> {
        let backend = |e: diesel::result::Error| WriteError::Backend(Box::new(e));
        let mut conn = self
            .conn()
            .await
            .map_err(|e| WriteError::Backend(Box::new(e)))?;
        let root: i64 = skills::table
            .filter(skills::path.eq(skill_path))
            .count()
            .get_result(&mut conn)
            .await
            .map_err(backend)?;
        if root == 0 {
            return Err(WriteError::UnknownSkill(skill_path.to_string()));
        }
        let (owner, rel) = owner_of(&mut conn, skill_path, file_path)
            .await
            .map_err(backend)?;
        // A nested SKILL.md creates a skill; the transaction checks that.
        if rel.ends_with(&format!("/{SKILL_FILE}")) {
            return Ok(());
        }
        let owner_id: Option<i64> = skills::table
            .filter(skills::path.eq(owner.as_str()))
            .select(skills::id)
            .first(&mut conn)
            .await
            .optional()
            .map_err(backend)?;
        let Some(owner_id) = owner_id else {
            return Ok(());
        };
        let current = current_digest(&mut conn, owner_id, &rel)
            .await
            .map_err(backend)?;
        check_expected(current.as_deref(), expected)
    }

    async fn create_skill_inner(
        &self,
        actor: &str,
        skill_path: &str,
        files: Vec<SkillFile>,
        allow_managed_parent: bool,
    ) -> Result<SkillSummary, WriteError> {
        validate_segments(skill_path).map_err(|e| WriteError::Invalid(e.to_string()))?;
        check_create_limits(&files)?;

        // Every SKILL.md defines a skill: the root one is `skill_path`, others are nested skills
        // named after their directory. Keyed by directory relative to `skill_path` ("" is the root).
        let mut seen = std::collections::HashSet::new();
        let mut rows: std::collections::HashMap<String, Skill> = std::collections::HashMap::new();
        for file in &files {
            if !seen.insert(file.path.as_str()) {
                return Err(WriteError::Invalid(format!("duplicate file {}", file.path)));
            }
            if let Some(fm) = check_write(skill_path, &file.path, &file.content)? {
                let dir = file
                    .path
                    .strip_suffix(SKILL_FILE)
                    .unwrap_or_default()
                    .trim_end_matches('/')
                    .to_string();
                let path = if dir.is_empty() {
                    skill_path.to_string()
                } else {
                    format!("{skill_path}/{dir}")
                };
                rows.insert(
                    dir,
                    Skill {
                        path,
                        frontmatter: fm.value,
                        files: Vec::new(),
                    },
                );
            }
        }
        if !rows.contains_key("") {
            return Err(WriteError::Invalid(format!("{SKILL_FILE} is required")));
        }

        // Each file belongs to the deepest skill whose directory holds it.
        for file in files {
            let owner = dir_prefixes(&file.path)
                .into_iter()
                .rev()
                .find(|dir| rows.contains_key(dir))
                .unwrap_or_default();
            let mut file = file;
            if !owner.is_empty() {
                file.path = file.path[owner.len() + 1..].to_string();
            }
            if let Some(row) = rows.get_mut(&owner) {
                row.files.push(file);
            }
        }

        let mut uploads = Vec::new();
        let mut planned: Vec<(String, serde_json::Value, Vec<Placed>)> = Vec::new();
        for row in rows.into_values() {
            let mut placed = Vec::with_capacity(row.files.len());
            for file in &row.files {
                let prepared = prepare(file)?;
                uploads.push((prepared.placed.key.clone(), prepared.body));
                placed.push(prepared.placed);
            }
            planned.push((row.path, row.frontmatter, placed));
        }
        let keys: Vec<String> = uploads.iter().map(|(key, _)| key.clone()).collect();
        self.upload(uploads).await.map_err(WriteError::Backend)?;

        let mut conn = self
            .conn()
            .await
            .map_err(|e| WriteError::Backend(Box::new(e)))?;
        let result = AsyncConnection::transaction::<_, TxError, _>(&mut *conn, async |conn| {
            for (path, _, _) in &planned {
                let exists: i64 = skills::table
                    .filter(skills::path.eq(path.as_str()))
                    .count()
                    .get_result(conn)
                    .await?;
                if exists > 0 {
                    return Err(TxError::Write(WriteError::AlreadyExists(path.clone())));
                }
                if !allow_managed_parent {
                    let ancestors = crate::queries::path_prefixes(path);
                    let managed: Option<String> = skills::table
                        .filter(skills::path.eq_any(ancestors))
                        .filter(skills::managed.eq(true))
                        .select(skills::path)
                        .first(conn)
                        .await
                        .optional()?;
                    if let Some(parent) = managed {
                        return Err(TxError::Write(WriteError::Managed(parent)));
                    }
                }
                check_path_free(conn, path).await?;
            }
            for (path, frontmatter, files) in &planned {
                insert_skill_for_path(conn, path, frontmatter, files, actor).await?;
            }
            for (path, _, _) in &planned {
                check_skill_limits(conn, path).await?;
            }
            Ok(load_summary(conn, skill_path).await?)
        })
        .await
        .map_err(TxError::into_write_error);
        if result.is_err() {
            self.discard(keys).await;
        }
        result
    }

    async fn write_file_inner(
        &self,
        actor: &str,
        skill_path: &str,
        file: SkillFile,
        expected_digest: Option<&str>,
        allow_managed: bool,
    ) -> Result<(), WriteError> {
        let frontmatter = check_write(skill_path, &file.path, &file.content)?;
        self.precheck_digest(skill_path, &file.path, expected_digest)
            .await?;
        let prepared = prepare(&file)?;
        let key = prepared.placed.key.clone();
        self.upload(vec![(key.clone(), prepared.body)])
            .await
            .map_err(WriteError::Backend)?;
        let placed = prepared.placed;

        let mut conn = self
            .conn()
            .await
            .map_err(|e| WriteError::Backend(Box::new(e)))?;
        let result = AsyncConnection::transaction::<_, TxError, _>(&mut *conn, async |conn| {
            if allow_managed {
                lock_skill_reconcile(conn, skill_path).await?;
            } else {
                lock_skill(conn, skill_path).await?;
            }
            let (owner, rel) = owner_of(conn, skill_path, &file.path).await?;
            let owner_id = if allow_managed {
                lock_skill_reconcile(conn, &owner).await?
            } else {
                lock_skill(conn, &owner).await?
            };

            // A SKILL.md in a directory with no skill yet creates a nested skill.
            if rel.ends_with(&format!("/{SKILL_FILE}")) {
                check_expected(None, expected_digest)?;
                let dir = &rel[..rel.len() - SKILL_FILE.len() - 1];
                let new_path = format!("{owner}/{dir}");
                check_path_free(conn, &new_path).await?;
                let fm = frontmatter.as_ref().ok_or_else(|| {
                    TxError::Write(WriteError::Invalid(format!("{SKILL_FILE} is required")))
                })?;
                let nested = Placed {
                    path: SKILL_FILE.to_string(),
                    ..placed.clone()
                };
                insert_skill_for_path(
                    conn,
                    &new_path,
                    &fm.value,
                    std::slice::from_ref(&nested),
                    actor,
                )
                .await?;
                check_skill_limits(conn, &new_path).await?;
                return Ok(());
            }

            let current = current_digest(conn, owner_id, &rel).await?;
            check_expected(current.as_deref(), expected_digest)?;
            diesel::delete(
                skill_files::table
                    .filter(skill_files::skill_id.eq(owner_id))
                    .filter(skill_files::file_path.eq(&rel)),
            )
            .execute(conn)
            .await?;
            let stored = Placed {
                path: rel.clone(),
                ..placed.clone()
            };
            insert_placed(conn, owner_id, &stored, actor).await?;

            if let Some(fm) = &frontmatter {
                diesel::update(skills::table.filter(skills::id.eq(owner_id)))
                    .set((
                        skills::description.eq(&fm.description),
                        skills::frontmatter.eq(&fm.value),
                    ))
                    .execute(conn)
                    .await?;
            }
            record_writer(conn, owner_id, actor).await?;
            check_skill_limits(conn, &owner).await?;
            Ok(())
        })
        .await
        .map_err(TxError::into_write_error);
        if result.is_err() {
            self.discard(vec![key]).await;
        }
        result
    }

    /// Stores `body` under `key`, compressed, and returns its digest and size. A body over the size
    /// limit, or one that fails to read, leaves nothing behind.
    async fn stage(
        &self,
        key: &str,
        body: impl AsyncRead + Send + Unpin,
    ) -> Result<Measured, WriteError> {
        let mut tap = DigestTap::new(body);
        let put = {
            let mut compressed = ZstdEncoder::with_quality(
                BufReader::new(&mut tap),
                Level::Precise(COMPRESSION_LEVEL),
            );
            self.blobs.put_stream(key, &mut compressed).await
        };
        if let Err(e) = put {
            self.discard(vec![key.to_string()]).await;
            return Err(if tap.too_large() {
                WriteError::Invalid(format!("file is larger than {MAX_BYTES_PER_SKILL} bytes"))
            } else if tap.reader_failed() {
                WriteError::UploadInterrupted
            } else {
                WriteError::Backend(e)
            });
        }
        Ok(tap.finish())
    }

    async fn write_file_stream_inner(
        &self,
        actor: &str,
        skill_path: &str,
        file_path: &str,
        body: impl AsyncRead + Send + Unpin,
        expected_digest: Option<&str>,
    ) -> Result<StoredFile, WriteError> {
        if file_path.rsplit('/').next() == Some(SKILL_FILE) {
            return Err(WriteError::Invalid(format!(
                "{SKILL_FILE} is read whole, so it cannot be streamed"
            )));
        }
        // Validates both paths. SKILL.md was refused above, so there is no content to parse.
        check_write(skill_path, file_path, &[])?;
        self.precheck_digest(skill_path, file_path, expected_digest)
            .await?;

        let key = new_content_key();
        let measured = self.stage(&key, body).await?;
        let placed = Placed {
            path: file_path.to_string(),
            mime_type: skills_core::mime_type(file_path),
            digest: measured.digest.clone(),
            size: measured.size,
            key: key.clone(),
        };

        let mut conn = self
            .conn()
            .await
            .map_err(|e| WriteError::Backend(Box::new(e)))?;
        let result = AsyncConnection::transaction::<_, TxError, _>(&mut *conn, async |conn| {
            lock_skill(conn, skill_path).await?;
            let (owner, rel) = owner_of(conn, skill_path, file_path).await?;
            let owner_id = lock_skill(conn, &owner).await?;
            let current = current_digest(conn, owner_id, &rel).await?;
            check_expected(current.as_deref(), expected_digest)?;
            diesel::delete(
                skill_files::table
                    .filter(skill_files::skill_id.eq(owner_id))
                    .filter(skill_files::file_path.eq(&rel)),
            )
            .execute(conn)
            .await?;
            insert_placed(
                conn,
                owner_id,
                &Placed {
                    path: rel.clone(),
                    ..placed.clone()
                },
                actor,
            )
            .await?;
            record_writer(conn, owner_id, actor).await?;
            check_skill_limits(conn, &owner).await?;
            Ok(())
        })
        .await
        .map_err(TxError::into_write_error);
        if result.is_err() {
            self.discard(vec![key]).await;
        }
        result?;

        Ok(StoredFile {
            digest: measured.digest,
            size: measured.size,
        })
    }

    async fn delete_skill_inner(
        &self,
        skill_path: &str,
        allow_managed: bool,
    ) -> Result<(), WriteError> {
        validate_segments(skill_path).map_err(|e| WriteError::Invalid(e.to_string()))?;
        let mut conn = self
            .conn()
            .await
            .map_err(|e| WriteError::Backend(Box::new(e)))?;
        AsyncConnection::transaction::<_, TxError, _>(&mut *conn, async |conn| {
            let rows: Vec<(String, bool)> = skills::table
                .filter(
                    skills::path
                        .eq(skill_path)
                        .or(skills::path.like(crate::queries::descendant_pattern(skill_path))),
                )
                .select((skills::path, skills::managed))
                .for_update()
                .load(conn)
                .await?;
            if rows.is_empty() {
                return Err(TxError::Write(WriteError::UnknownSkill(
                    skill_path.to_string(),
                )));
            }
            if !allow_managed && let Some((path, _)) = rows.iter().find(|(_, managed)| *managed) {
                return Err(TxError::Write(WriteError::Managed(path.clone())));
            }
            // Nested skills live below their parent's path, so they go too. Their content is
            // removed by garbage collection.
            diesel::delete(
                skills::table.filter(
                    skills::path
                        .eq(skill_path)
                        .or(skills::path.like(crate::queries::descendant_pattern(skill_path))),
                ),
            )
            .execute(conn)
            .await?;
            Ok(())
        })
        .await
        .map_err(TxError::into_write_error)
    }

    async fn delete_file_inner(
        &self,
        actor: &str,
        skill_path: &str,
        file_path: &str,
        expected_digest: Option<&str>,
        allow_managed: bool,
    ) -> Result<(), WriteError> {
        validate_segments(skill_path).map_err(|e| WriteError::Invalid(e.to_string()))?;
        validate_segments(file_path).map_err(|e| WriteError::Invalid(e.to_string()))?;
        let mut conn = self
            .conn()
            .await
            .map_err(|e| WriteError::Backend(Box::new(e)))?;
        AsyncConnection::transaction::<_, TxError, _>(&mut *conn, async |conn| {
            if allow_managed {
                lock_skill_reconcile(conn, skill_path).await?;
            } else {
                lock_skill(conn, skill_path).await?;
            }
            let (owner, rel) = owner_of(conn, skill_path, file_path).await?;
            if rel == SKILL_FILE {
                return Err(TxError::Write(WriteError::Invalid(
                    "SKILL.md cannot be deleted; remove the whole skill instead".into(),
                )));
            }
            let owner_id = if allow_managed {
                lock_skill_reconcile(conn, &owner).await?
            } else {
                lock_skill(conn, &owner).await?
            };
            let current = current_digest(conn, owner_id, &rel)
                .await?
                .ok_or_else(|| TxError::Write(WriteError::UnknownFile(file_path.to_string())))?;
            check_expected(Some(&current), expected_digest)?;
            diesel::delete(
                skill_files::table
                    .filter(skill_files::skill_id.eq(owner_id))
                    .filter(skill_files::file_path.eq(&rel)),
            )
            .execute(conn)
            .await?;
            record_writer(conn, owner_id, actor).await?;
            Ok(())
        })
        .await
        .map_err(TxError::into_write_error)
    }
}

#[async_trait]
impl SkillWriter for PgSkillStore {
    async fn create_skill(
        &self,
        actor: &str,
        skill_path: &str,
        files: Vec<SkillFile>,
    ) -> Result<SkillSummary, WriteError> {
        let started = Instant::now();
        let result = self
            .create_skill_inner(actor, skill_path, files, false)
            .await;
        metrics::store_operation("create_skill", started, result.is_ok());
        result
    }

    #[tracing::instrument(name = "store.skills.delete", skip_all, fields(skill.path = skill_path))]
    async fn delete_skill(&self, skill_path: &str) -> Result<(), WriteError> {
        let started = Instant::now();
        let result = self.delete_skill_inner(skill_path, false).await;
        metrics::store_operation("delete_skill", started, result.is_ok());
        result
    }

    #[tracing::instrument(name = "store.files.write", skip_all, fields(skill.path = skill_path, file.path = file.path.as_str()))]
    async fn write_file(
        &self,
        actor: &str,
        skill_path: &str,
        file: SkillFile,
        expected_digest: Option<&str>,
    ) -> Result<(), WriteError> {
        let started = Instant::now();
        let result = self
            .write_file_inner(actor, skill_path, file, expected_digest, false)
            .await;
        metrics::store_operation("write_file", started, result.is_ok());
        result
    }

    #[tracing::instrument(name = "store.files.delete", skip_all, fields(skill.path = skill_path, file.path = file_path))]
    async fn delete_file(
        &self,
        actor: &str,
        skill_path: &str,
        file_path: &str,
        expected_digest: Option<&str>,
    ) -> Result<(), WriteError> {
        let started = Instant::now();
        let result = self
            .delete_file_inner(actor, skill_path, file_path, expected_digest, false)
            .await;
        metrics::store_operation("delete_file", started, result.is_ok());
        result
    }

    async fn write_file_stream(
        &self,
        actor: &str,
        skill_path: &str,
        file_path: &str,
        body: &mut (dyn tokio::io::AsyncRead + Send + Unpin),
        expected_digest: Option<&str>,
    ) -> Result<StoredFile, WriteError> {
        PgSkillStore::write_file_stream(self, actor, skill_path, file_path, body, expected_digest)
            .await
    }
}

#[async_trait]
impl SkillReconciler for PgSkillStore {
    async fn reconcile_source(
        &self,
        source_id: &str,
        desired: Vec<DeclarativeSkill>,
    ) -> Result<(), BoxError> {
        if source_id.is_empty() || source_id.len() > 256 {
            return Err(Box::new(WriteError::Invalid(
                "source ID must contain 1 to 256 bytes".into(),
            )));
        }
        let mut paths = std::collections::BTreeSet::new();
        for skill in &desired {
            validate_segments(&skill.path).map_err(|e| {
                Box::new(WriteError::Invalid(format!("{}: {e}", skill.path))) as BoxError
            })?;
            if !paths.insert(skill.path.as_str()) {
                return Err(Box::new(WriteError::Invalid(format!(
                    "duplicate skill path {} in source snapshot",
                    skill.path
                ))));
            }
            if skill.files.is_empty() {
                return Err(Box::new(WriteError::Invalid(format!(
                    "{}: a source contribution must declare at least one file",
                    skill.path
                ))));
            }
            check_create_limits(&skill.files).map_err(|e| {
                Box::new(WriteError::Invalid(format!("{}: {e}", skill.path))) as BoxError
            })?;
            let mut seen = std::collections::HashSet::new();
            for file in &skill.files {
                if !seen.insert(file.path.as_str()) {
                    return Err(Box::new(WriteError::Invalid(format!(
                        "{}: duplicate file {}",
                        skill.path, file.path
                    ))));
                }
                if file.path.ends_with(&format!("/{SKILL_FILE}")) {
                    return Err(Box::new(WriteError::Invalid(format!(
                        "{} contains a nested {SKILL_FILE}; declare nested skills as separate source objects",
                        skill.path
                    ))));
                }
                if file.digest != skills_core::digest(&file.content) {
                    return Err(Box::new(WriteError::Invalid(format!(
                        "{}/{} has an incorrect digest",
                        skill.path, file.path
                    ))));
                }
                check_write(&skill.path, &file.path, &file.content).map_err(|e| {
                    Box::new(WriteError::Invalid(format!(
                        "{}/{}: {e}",
                        skill.path, file.path
                    ))) as BoxError
                })?;
            }
        }

        // Reject a snapshot before changing anything if another source owns the same file with
        // different content. Equal declarations may share ownership.
        let mut conn = self.conn().await?;
        for skill in &desired {
            let skill_id: Option<i64> = skills::table
                .filter(skills::path.eq(&skill.path))
                .select(skills::id)
                .first(&mut conn)
                .await
                .optional()?;
            let Some(skill_id) = skill_id else {
                if !skill.files.iter().any(|file| file.path == SKILL_FILE) {
                    return Err(Box::new(WriteError::Invalid(format!(
                        "{}: {SKILL_FILE} is required to create a skill",
                        skill.path
                    ))));
                }
                continue;
            };
            for file in &skill.files {
                let owners: Vec<(String, String)> = skill_file_sources::table
                    .filter(skill_file_sources::skill_id.eq(skill_id))
                    .filter(skill_file_sources::file_path.eq(&file.path))
                    .filter(skill_file_sources::source_id.ne(source_id))
                    .select((skill_file_sources::source_id, skill_file_sources::digest))
                    .load(&mut conn)
                    .await?;
                if let Some((_, actual)) = owners.iter().find(|(_, digest)| digest != &file.digest)
                {
                    return Err(Box::new(WriteError::Conflict {
                        expected: file.digest.clone(),
                        actual: actual.clone(),
                    }));
                }
            }
        }

        let prior: Vec<(i64, String, bool)> = skill_source_skills::table
            .inner_join(skills::table)
            .filter(skill_source_skills::source_id.eq(source_id))
            .select((skills::id, skills::path, skill_source_skills::editable))
            .load(&mut conn)
            .await?;
        let prior_declared: std::collections::HashMap<(String, String), String> =
            skill_file_sources::table
                .inner_join(skills::table)
                .filter(skill_file_sources::source_id.eq(source_id))
                .select((
                    skills::path,
                    skill_file_sources::file_path,
                    skill_file_sources::digest,
                ))
                .load::<(String, String, String)>(&mut conn)
                .await?
                .into_iter()
                .map(|(skill, file, digest)| ((skill, file), digest))
                .collect();
        if !desired.is_empty() {
            diesel::insert_into(skill_sources::table)
                .values(skill_sources::source_id.eq(source_id))
                .on_conflict(skill_sources::source_id)
                .do_update()
                .set(skill_sources::updated_at.eq(diesel::dsl::now))
                .execute(&mut conn)
                .await?;
        }
        drop(conn);

        // Apply files using the same validation and digest checks as API writes, through the
        // explicitly trusted reconciliation path. The complete snapshot was validated above.
        for skill in &desired {
            let current = skills_core::SkillSource::read_own_files(self, &skill.path).await?;
            let Some(current) = current else {
                self.create_skill_inner(source_id, &skill.path, skill.files.clone(), true)
                    .await?;
                continue;
            };
            let current: std::collections::BTreeMap<String, String> = current
                .into_iter()
                .map(|f| (f.file.path, f.file.digest))
                .collect();
            for file in &skill.files {
                let declaration_unchanged = skill.editable
                    && prior_declared
                        .get(&(skill.path.clone(), file.path.clone()))
                        .is_some_and(|digest| digest == &file.digest);
                if current.get(&file.path) != Some(&file.digest) && !declaration_unchanged {
                    self.write_file_inner(
                        source_id,
                        &skill.path,
                        file.clone(),
                        current.get(&file.path).map(String::as_str),
                        true,
                    )
                    .await?;
                }
            }
            for (path, digest) in &current {
                if !skill.files.iter().any(|f| &f.path == path) && path != SKILL_FILE {
                    let mut conn = self.conn().await?;
                    let skill_id: i64 = skills::table
                        .filter(skills::path.eq(&skill.path))
                        .select(skills::id)
                        .first(&mut conn)
                        .await?;
                    let owned: i64 = skill_file_sources::table
                        .filter(skill_file_sources::skill_id.eq(skill_id))
                        .filter(skill_file_sources::file_path.eq(path))
                        .filter(skill_file_sources::source_id.eq(source_id))
                        .count()
                        .get_result(&mut conn)
                        .await?;
                    let other_owners: i64 = skill_file_sources::table
                        .filter(skill_file_sources::skill_id.eq(skill_id))
                        .filter(skill_file_sources::file_path.eq(path))
                        .filter(skill_file_sources::source_id.ne(source_id))
                        .count()
                        .get_result(&mut conn)
                        .await?;
                    if owned == 0 || other_owners > 0 {
                        continue;
                    }
                    self.delete_file_inner(source_id, &skill.path, path, Some(digest), true)
                        .await?;
                }
            }
        }

        // Releasing a partial, non-editable source removes only files it declared. Releasing the
        // source that owns SKILL.md deletes the whole skill below in the metadata transaction.
        for (skill_id, path, editable) in &prior {
            if paths.contains(path.as_str()) || *editable {
                continue;
            }
            let owns_root = prior_declared.contains_key(&(path.clone(), SKILL_FILE.to_string()));
            if owns_root {
                continue;
            }
            let current = skills_core::SkillSource::read_own_files(self, path).await?;
            let current: std::collections::BTreeMap<String, String> = current
                .unwrap_or_default()
                .into_iter()
                .map(|f| (f.file.path, f.file.digest))
                .collect();
            for (owned_path, file_path) in prior_declared.keys() {
                if owned_path != path || file_path == SKILL_FILE {
                    continue;
                }
                let Some(digest) = current.get(file_path) else {
                    continue;
                };
                let mut conn = self.conn().await?;
                let other_owners: i64 = skill_file_sources::table
                    .filter(skill_file_sources::skill_id.eq(*skill_id))
                    .filter(skill_file_sources::file_path.eq(file_path))
                    .filter(skill_file_sources::source_id.ne(source_id))
                    .count()
                    .get_result(&mut conn)
                    .await?;
                drop(conn);
                if other_owners == 0 {
                    self.delete_file_inner(source_id, path, file_path, Some(digest), true)
                        .await?;
                }
            }
        }

        // Record the new ownership set. Keep ownership updates and the managed marker together.
        let mut conn = self.conn().await?;
        AsyncConnection::transaction::<_, diesel::result::Error, _>(&mut *conn, async |conn| {
            for (skill_id, path, editable) in &prior {
                if paths.contains(path.as_str()) {
                    continue;
                }
                let owns_root =
                    prior_declared.contains_key(&(path.clone(), SKILL_FILE.to_string()));
                if *editable || !owns_root {
                    diesel::delete(
                        skill_file_sources::table
                            .filter(skill_file_sources::source_id.eq(source_id))
                            .filter(skill_file_sources::skill_id.eq(*skill_id)),
                    )
                    .execute(conn)
                    .await?;
                    diesel::delete(
                        skill_source_skills::table
                            .filter(skill_source_skills::source_id.eq(source_id))
                            .filter(skill_source_skills::skill_id.eq(*skill_id)),
                    )
                    .execute(conn)
                    .await?;
                    let still_managed: bool = skill_source_skills::table
                        .filter(skill_source_skills::skill_id.eq(*skill_id))
                        .filter(skill_source_skills::source_id.ne(source_id))
                        .filter(skill_source_skills::editable.eq(false))
                        .count()
                        .get_result::<i64>(conn)
                        .await?
                        > 0;
                    diesel::update(skills::table.filter(skills::id.eq(*skill_id)))
                        .set(skills::managed.eq(still_managed))
                        .execute(conn)
                        .await?;
                } else {
                    // A non-editable resource owns its whole skill. Removal deletes the skill and
                    // nested skills; garbage collection later removes their unreferenced content.
                    diesel::delete(
                        skills::table.filter(
                            skills::path
                                .eq(path.as_str())
                                .or(skills::path.like(crate::queries::descendant_pattern(path))),
                        ),
                    )
                    .execute(conn)
                    .await?;
                }
            }
            for skill in &desired {
                let skill_id: i64 = skills::table
                    .filter(skills::path.eq(&skill.path))
                    .select(skills::id)
                    .first(conn)
                    .await?;
                diesel::insert_into(skill_source_skills::table)
                    .values((
                        skill_source_skills::skill_id.eq(skill_id),
                        skill_source_skills::source_id.eq(source_id),
                        skill_source_skills::editable.eq(skill.editable),
                    ))
                    .on_conflict((
                        skill_source_skills::skill_id,
                        skill_source_skills::source_id,
                    ))
                    .do_update()
                    .set(skill_source_skills::editable.eq(skill.editable))
                    .execute(conn)
                    .await?;
                for file in &skill.files {
                    diesel::insert_into(skill_file_sources::table)
                        .values((
                            skill_file_sources::skill_id.eq(skill_id),
                            skill_file_sources::file_path.eq(&file.path),
                            skill_file_sources::source_id.eq(source_id),
                            skill_file_sources::digest.eq(&file.digest),
                        ))
                        .on_conflict((
                            skill_file_sources::skill_id,
                            skill_file_sources::file_path,
                            skill_file_sources::source_id,
                        ))
                        .do_update()
                        .set(skill_file_sources::digest.eq(&file.digest))
                        .execute(conn)
                        .await?;
                }
                let desired_paths: Vec<String> =
                    skill.files.iter().map(|f| f.path.clone()).collect();
                diesel::delete(
                    skill_file_sources::table
                        .filter(skill_file_sources::skill_id.eq(skill_id))
                        .filter(skill_file_sources::source_id.eq(source_id))
                        .filter(diesel::dsl::not(
                            skill_file_sources::file_path.eq_any(&desired_paths),
                        )),
                )
                .execute(conn)
                .await?;
                let is_managed: bool = skill_source_skills::table
                    .filter(skill_source_skills::skill_id.eq(skill_id))
                    .filter(skill_source_skills::editable.eq(false))
                    .count()
                    .get_result::<i64>(conn)
                    .await?
                    > 0;
                diesel::update(skills::table.filter(skills::id.eq(skill_id)))
                    .set(skills::managed.eq(is_managed))
                    .execute(conn)
                    .await?;
            }
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn list_sources(&self, prefix: &str) -> Result<Vec<String>, BoxError> {
        let mut conn = self.conn().await?;
        let escaped = prefix
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let sources = skill_source_skills::table
            .filter(skill_source_skills::source_id.like(format!("{escaped}%")))
            .select(skill_source_skills::source_id)
            .distinct()
            .order(skill_source_skills::source_id.asc())
            .load(&mut conn)
            .await?;
        Ok(sources)
    }
}

impl PgSkillStore {
    /// Creates or replaces a file from content that arrives as a stream, recording `actor` as the
    /// writer. Nothing is held in memory: the content is hashed and compressed as it is written to
    /// object storage under a fresh key.
    ///
    /// `SKILL.md` is not accepted here, since its frontmatter must be read before the write; use
    /// [`SkillWriter::write_file`] for it. `expected_digest` works as it does there. A file over
    /// 16 MiB fails with `Invalid`.
    #[tracing::instrument(name = "store.files.stream", skip_all, fields(skill.path = skill_path, file.path = file_path))]
    pub async fn write_file_stream(
        &self,
        actor: &str,
        skill_path: &str,
        file_path: &str,
        body: impl AsyncRead + Send + Unpin,
        expected_digest: Option<&str>,
    ) -> Result<StoredFile, WriteError> {
        let started = Instant::now();
        let result = self
            .write_file_stream_inner(actor, skill_path, file_path, body, expected_digest)
            .await;
        metrics::store_operation("write_file_stream", started, result.is_ok());
        result
    }
}
