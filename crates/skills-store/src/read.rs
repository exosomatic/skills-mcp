//! The read side: listing and fetching skills and the files they hold. Writes are in [`write`].

use super::*;

#[derive(diesel::QueryableByName)]
struct SearchPath {
    #[diesel(sql_type = diesel::sql_types::Text)]
    path: String,
}

impl PgSkillStore {
    async fn search_skills_inner(
        &self,
        query: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SkillSummary>, BoxError> {
        use diesel::sql_types::{Nullable, Text};
        let mut conn = self.conn().await.map_err(to_box)?;
        let paths: Vec<SearchPath> = diesel::sql_query(
            "SELECT path FROM skills WHERE search_document @@ plainto_tsquery('simple', $1) \
             AND ($2 IS NULL OR path > $2) ORDER BY path LIMIT $3",
        )
        .bind::<Text, _>(query)
        .bind::<Nullable<Text>, _>(after)
        .bind::<diesel::sql_types::Int8, _>(limit as i64)
        .load(&mut conn)
        .await
        .map_err(to_box)?;
        let paths: Vec<String> = paths.into_iter().map(|row| row.path).collect();
        let rows: Vec<SkillRow> = skills::table
            .filter(skills::path.eq_any(&paths))
            .select(SkillRow::as_select())
            .load(&mut conn)
            .await
            .map_err(to_box)?;
        let mut summaries = Self::summarize(&mut conn, rows).await.map_err(to_box)?;
        summaries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(summaries)
    }

    /// The recorded creator and last writer of the skill at `skill_path`, or `None` if it does not
    /// exist.
    pub async fn skill_writers(
        &self,
        skill_path: &str,
    ) -> Result<Option<skills_core::Writers>, BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        let row: Option<(Option<String>, Option<String>)> = skills::table
            .filter(skills::path.eq(skill_path))
            .select((skills::created_by, skills::updated_by))
            .first(&mut conn)
            .await
            .optional()
            .map_err(to_box)?;
        Ok(row.map(|(created_by, updated_by)| skills_core::Writers {
            created_by,
            updated_by,
        }))
    }
    /// Fetches and decompresses one object. Its absence means the metadata is ahead of the content.
    async fn fetch_content(
        &self,
        key: &str,
        digest: &str,
        file: &str,
    ) -> Result<Vec<u8>, BoxError> {
        let stored = self.blobs.get(key).await?.ok_or_else(|| -> BoxError {
            Box::new(ContentMissing {
                file: file.to_string(),
                digest: digest.to_string(),
            })
        })?;
        zstd::decode_all(stored.as_slice()).map_err(to_box)
    }

    /// The files a skill stores itself, with their content. Files of skills nested below it are
    /// left out. `None` when there is no such skill.
    pub async fn read_own_files(
        &self,
        skill_path: &str,
    ) -> Result<Option<Vec<FileContent>>, BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        let skill_id: Option<i64> = skills::table
            .filter(skills::path.eq(skill_path))
            .select(skills::id)
            .first(&mut conn)
            .await
            .optional()
            .map_err(to_box)?;
        let Some(skill_id) = skill_id else {
            return Ok(None);
        };
        let rows: Vec<(String, String, String, i64, String)> = skill_files::table
            .filter(skill_files::skill_id.eq(skill_id))
            .select((
                skill_files::file_path,
                skill_files::mime_type,
                skill_files::digest,
                skill_files::size,
                skill_files::object_key,
            ))
            .order(skill_files::file_path.asc())
            .load(&mut conn)
            .await
            .map_err(to_box)?;
        drop(conn);

        let files: Vec<FileContent> = futures::stream::iter(rows)
            .map(|(file_path, mime_type, digest, size, key)| async move {
                let label = format!("{skill_path}/{file_path}");
                let content = self.fetch_content(&key, &digest, &label).await?;
                Ok::<_, BoxError>(FileContent {
                    skill_path: skill_path.to_string(),
                    file: SkillFile {
                        path: file_path,
                        mime_type,
                        digest,
                        size: size as u64,
                        content,
                    },
                })
            })
            .buffered(UPLOAD_CONCURRENCY)
            .try_collect()
            .await?;
        Ok(Some(files))
    }

    async fn summarize(
        conn: &mut AsyncPgConnection,
        rows: Vec<SkillRow>,
    ) -> Result<Vec<SkillSummary>, diesel::result::Error> {
        let roots: Vec<String> = rows.iter().map(|row| row.path.clone()).collect();
        let mut files = manifests(conn, &roots).await?;
        Ok(rows
            .into_iter()
            .map(|row| SkillSummary {
                files: files.remove(&row.path).unwrap_or_default(),
                path: row.path,
                frontmatter: row.frontmatter,
            })
            .collect())
    }

    async fn list_skills_inner(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SkillSummary>, BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        let mut query = skills::table
            .select(SkillRow::as_select())
            .order(skills::path.asc())
            .limit(limit as i64)
            .into_boxed();
        if let Some(after) = after {
            query = query.filter(skills::path.gt(after));
        }
        let rows: Vec<SkillRow> = query.load(&mut conn).await.map_err(to_box)?;
        Self::summarize(&mut conn, rows).await.map_err(to_box)
    }

    async fn get_skill_inner(&self, skill_path: &str) -> Result<Option<SkillSummary>, BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        let row: Option<SkillRow> = skills::table
            .filter(skills::path.eq(skill_path))
            .select(SkillRow::as_select())
            .first(&mut conn)
            .await
            .optional()
            .map_err(to_box)?;
        match row {
            None => Ok(None),
            Some(row) => Ok(Self::summarize(&mut conn, vec![row])
                .await
                .map_err(to_box)?
                .pop()),
        }
    }

    async fn read_file_inner(&self, uri_rest: &str) -> Result<Option<FileContent>, BoxError> {
        let candidates = split_candidates(uri_rest);
        if candidates.is_empty() {
            return Ok(None);
        }
        let skill_paths: Vec<&str> = candidates.iter().map(|(s, _)| s.as_str()).collect();
        let file_paths: Vec<&str> = candidates.iter().map(|(_, f)| f.as_str()).collect();

        let mut conn = self.conn().await.map_err(to_box)?;
        let rows: Vec<FileContentRow> = skill_files::table
            .inner_join(skills::table)
            .filter(skills::path.eq_any(&skill_paths))
            .filter(skill_files::file_path.eq_any(&file_paths))
            .select((
                skills::path,
                skill_files::file_path,
                skill_files::mime_type,
                skill_files::digest,
                skill_files::size,
                skill_files::object_key,
            ))
            .load(&mut conn)
            .await
            .map_err(to_box)?;
        drop(conn);

        // Prefer the longest skill path when several splits match.
        let best = rows
            .into_iter()
            .filter(|r| {
                candidates
                    .iter()
                    .any(|(s, f)| *s == r.skill_path && *f == r.file_path)
            })
            .max_by_key(|r| r.skill_path.len());
        let Some(r) = best else {
            return Ok(None);
        };
        let label = format!("{}/{}", r.skill_path, r.file_path);
        let content = self.fetch_content(&r.object_key, &r.digest, &label).await?;
        Ok(Some(FileContent {
            skill_path: r.skill_path,
            file: SkillFile {
                path: r.file_path,
                mime_type: r.mime_type,
                digest: r.digest,
                size: r.size as u64,
                content,
            },
        }))
    }
}

#[async_trait]
impl SkillSource for PgSkillStore {
    async fn search_skills(
        &self,
        query: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SkillSummary>, BoxError> {
        let started = Instant::now();
        let result = self.search_skills_inner(query, after, limit).await;
        metrics::store_operation("search_skills", started, result.is_ok());
        result
    }

    async fn list_skills(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SkillSummary>, BoxError> {
        let started = Instant::now();
        let result = self.list_skills_inner(after, limit).await;
        metrics::store_operation("list_skills", started, result.is_ok());
        result
    }

    #[tracing::instrument(name = "store.skills.get", skip_all, fields(skill.path = skill_path))]
    async fn get_skill(&self, skill_path: &str) -> Result<Option<SkillSummary>, BoxError> {
        let started = Instant::now();
        let result = self.get_skill_inner(skill_path).await;
        metrics::store_operation("get_skill", started, result.is_ok());
        result
    }

    #[tracing::instrument(name = "store.files.read", skip_all, fields(skill.uri = uri_rest))]
    async fn read_file(&self, uri_rest: &str) -> Result<Option<FileContent>, BoxError> {
        let started = Instant::now();
        let result = self.read_file_inner(uri_rest).await;
        metrics::store_operation("read_file", started, result.is_ok());
        result
    }

    async fn read_own_files(&self, skill_path: &str) -> Result<Option<Vec<FileContent>>, BoxError> {
        PgSkillStore::read_own_files(self, skill_path).await
    }

    async fn skill_writers(
        &self,
        skill_path: &str,
    ) -> Result<Option<skills_core::Writers>, BoxError> {
        PgSkillStore::skill_writers(self, skill_path).await
    }
}
