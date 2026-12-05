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
    BoxError, MAX_BYTES_PER_SKILL, MAX_FILES_PER_SKILL, Skill, SkillFile, SkillSummary,
    SkillWriter, WriteError, check_write,
};
use tokio::io::{AsyncRead, BufReader};

use crate::blob::new_content_key;
use crate::queries::{
    Placed, TxError, check_expected, check_path_free, check_skill_limits, current_digest,
    dir_prefixes, insert_placed, insert_skill_for_path, load_summary, lock_skill, owner_of,
    record_writer,
};
use crate::schema::{skill_files, skills};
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
            lock_skill(conn, skill_path).await?;
            let (owner, rel) = owner_of(conn, skill_path, &file.path).await?;
            let owner_id = lock_skill(conn, &owner).await?;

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

    async fn delete_skill_inner(&self, skill_path: &str) -> Result<(), WriteError> {
        validate_segments(skill_path).map_err(|e| WriteError::Invalid(e.to_string()))?;
        let mut conn = self
            .conn()
            .await
            .map_err(|e| WriteError::Backend(Box::new(e)))?;
        // Nested skills live below their parent's path, so they go too. Their content is removed
        // by garbage collection.
        let deleted = diesel::delete(
            skills::table.filter(
                skills::path
                    .eq(skill_path)
                    .or(skills::path.like(crate::queries::descendant_pattern(skill_path))),
            ),
        )
        .execute(&mut conn)
        .await
        .map_err(|e| WriteError::Backend(Box::new(e)))?;
        if deleted == 0 {
            return Err(WriteError::UnknownSkill(skill_path.to_string()));
        }
        Ok(())
    }

    async fn delete_file_inner(
        &self,
        actor: &str,
        skill_path: &str,
        file_path: &str,
        expected_digest: Option<&str>,
    ) -> Result<(), WriteError> {
        validate_segments(skill_path).map_err(|e| WriteError::Invalid(e.to_string()))?;
        validate_segments(file_path).map_err(|e| WriteError::Invalid(e.to_string()))?;
        let mut conn = self
            .conn()
            .await
            .map_err(|e| WriteError::Backend(Box::new(e)))?;
        AsyncConnection::transaction::<_, TxError, _>(&mut *conn, async |conn| {
            lock_skill(conn, skill_path).await?;
            let (owner, rel) = owner_of(conn, skill_path, file_path).await?;
            if rel == SKILL_FILE {
                return Err(TxError::Write(WriteError::Invalid(
                    "SKILL.md cannot be deleted; remove the whole skill instead".into(),
                )));
            }
            let owner_id = lock_skill(conn, &owner).await?;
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
        let result = self.create_skill_inner(actor, skill_path, files).await;
        metrics::store_operation("create_skill", started, result.is_ok());
        result
    }

    #[tracing::instrument(name = "store.skills.delete", skip_all, fields(skill.path = skill_path))]
    async fn delete_skill(&self, skill_path: &str) -> Result<(), WriteError> {
        let started = Instant::now();
        let result = self.delete_skill_inner(skill_path).await;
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
            .write_file_inner(actor, skill_path, file, expected_digest)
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
            .delete_file_inner(actor, skill_path, file_path, expected_digest)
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
