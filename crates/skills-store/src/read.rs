//! The read side: listing and fetching skills and the files they hold. Writes are in [`write`].

use super::*;

#[derive(diesel::QueryableByName)]
struct SearchPath {
    #[diesel(sql_type = diesel::sql_types::Text)]
    path: String,
    #[diesel(sql_type = diesel::sql_types::Float)]
    rank: f32,
}

fn query_fingerprint(query: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(query.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn decode_search_cursor<'a>(cursor: &'a str, query: &str) -> Result<(f32, &'a str), BoxError> {
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid search cursor");
    let mut parts = cursor.splitn(3, ':');
    let rank = parts.next().ok_or_else(invalid)?;
    let fingerprint = parts.next().ok_or_else(invalid)?;
    let path = parts.next().ok_or_else(invalid)?;
    let bits = u32::from_str_radix(rank, 16).map_err(|_| invalid())?;
    let rank = f32::from_bits(bits);
    if !rank.is_finite() || rank < 0.0 || path.is_empty() || fingerprint != query_fingerprint(query)
    {
        return Err(Box::new(invalid()));
    }
    Ok((rank, path))
}

fn encode_search_cursor(rank: f32, path: &str, query: &str) -> String {
    format!("{:08x}:{}:{path}", rank.to_bits(), query_fingerprint(query))
}

impl PgSkillStore {
    async fn search_skills_inner(
        &self,
        query: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<skills_core::SkillSearchPage, BoxError> {
        use diesel::sql_types::{Float, Nullable, Text};
        if limit == 0 {
            return Ok(skills_core::SkillSearchPage {
                skills: Vec::new(),
                next_cursor: None,
            });
        }
        let mut conn = self.conn().await.map_err(to_box)?;
        let decoded = after
            .map(|cursor| decode_search_cursor(cursor, query))
            .transpose()?;
        let (after_rank, after_path) = decoded
            .as_ref()
            .map(|(rank, path)| (Some(*rank), Some(*path)))
            .unwrap_or((None, None));
        let mut matches: Vec<SearchPath> = diesel::sql_query(
            "WITH query AS (SELECT plainto_tsquery('simple', $1) AS terms), \
             strict_matches AS (SELECT path, ts_rank(search_document, query.terms) AS rank \
                                FROM skills CROSS JOIN query \
                                WHERE search_document @@ query.terms), \
             fallback_matches AS (SELECT skills.path, count(DISTINCT terms.term)::float AS rank \
                                  FROM skills CROSS JOIN LATERAL ( \
                                      SELECT DISTINCT plainto_tsquery('simple', word) AS term \
                                      FROM regexp_split_to_table($1, '[[:space:]]+') AS word \
                                      WHERE plainto_tsquery('simple', word) <> ''::tsquery \
                                  ) AS terms \
                                  WHERE skills.search_document @@ terms.term \
                                  GROUP BY skills.path), \
             matches AS (SELECT path, rank FROM strict_matches \
                         UNION ALL \
                         SELECT path, rank FROM fallback_matches \
                         WHERE NOT EXISTS (SELECT 1 FROM strict_matches)) \
             SELECT path, rank FROM matches \
             WHERE ($2 IS NULL OR rank < $2 OR (rank = $2 AND path > $3)) \
             ORDER BY rank DESC, path ASC LIMIT $4",
        )
        .bind::<Text, _>(query)
        .bind::<Nullable<Float>, _>(after_rank)
        .bind::<Nullable<Text>, _>(after_path)
        .bind::<diesel::sql_types::Int8, _>((limit + 1) as i64)
        .load(&mut conn)
        .await
        .map_err(to_box)?;
        let has_more = matches.len() > limit;
        matches.truncate(limit);
        let paths: Vec<String> = matches.iter().map(|row| row.path.clone()).collect();
        let rows: Vec<SkillRow> = skills::table
            .filter(skills::path.eq_any(&paths))
            .select(SkillRow::as_select())
            .load(&mut conn)
            .await
            .map_err(to_box)?;
        let mut summaries = Self::summarize(&mut conn, rows).await.map_err(to_box)?;
        summaries.sort_by_key(|summary| {
            paths
                .iter()
                .position(|path| path == &summary.path)
                .unwrap_or(usize::MAX)
        });
        let next_cursor = has_more.then(|| {
            let last = matches.last().expect("a non-empty page has a last match");
            encode_search_cursor(last.rank, &last.path, query)
        });
        Ok(skills_core::SkillSearchPage {
            skills: summaries,
            next_cursor,
        })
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
    ) -> Result<skills_core::SkillSearchPage, BoxError> {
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

#[cfg(test)]
mod search_cursor_tests {
    use super::*;

    #[test]
    fn search_cursor_round_trips_rank_and_path_for_its_query() {
        let cursor = encode_search_cursor(0.375, "acme/tools:git", "git workflow");
        let (rank, path) = decode_search_cursor(&cursor, "git workflow").unwrap();
        assert_eq!(rank, 0.375);
        assert_eq!(path, "acme/tools:git");
        assert!(decode_search_cursor(&cursor, "other query").is_err());
    }

    #[test]
    fn search_cursor_rejects_invalid_ranks_and_shapes() {
        assert!(decode_search_cursor("not-a-cursor", "query").is_err());
        let nan = encode_search_cursor(f32::NAN, "skill", "query");
        assert!(decode_search_cursor(&nan, "query").is_err());
    }
}
