//! Storage for skills: metadata in Postgres (diesel-async), file content in object storage.
//!
//! Writes live in [`write`], the shared database helpers in `queries`. This module holds the read
//! side, garbage collection and the pool.

// Vendored OpenSSL is linked through libpq's bundled build (see Cargo.toml).
use openssl as _;

mod auth;
pub mod blob;
mod metrics;
mod models;
mod queries;
mod read;
mod schema;
mod sessions;
mod stream;
mod write;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;

use async_trait::async_trait;
use deadpool::Runtime;
use diesel::prelude::*;
use diesel_async::pooled_connection::AsyncDieselConnectionManager;
use diesel_async::pooled_connection::deadpool::{Object, Pool};
use diesel_async::{AsyncPgConnection, RunQueryDsl};
use diesel_migrations::{EmbeddedMigrations, MigrationHarness, embed_migrations};
use futures::{StreamExt, TryStreamExt};
use skills_core::path::split_candidates;
use skills_core::{BoxError, FileContent, Health, SkillFile, SkillSource, SkillSummary};
use thiserror::Error;

pub use auth::normalize_scopes;
pub use skills_core::auth::hash_key;
pub use skills_core::auth::{KeyError, KeyInfo};

use blob::{BlobInfo, BlobStore, CONTENT_PREFIX};
use models::{FileContentRow, SkillRow};
use queries::manifests;
use schema::{skill_files, skills};

pub const MIGRATIONS: EmbeddedMigrations = embed_migrations!("migrations");

/// Zstd level for stored content. Skill files are small text, so a fast level is enough.
const COMPRESSION_LEVEL: i32 = 3;
/// Uploads and reads in flight for one request.
const UPLOAD_CONCURRENCY: usize = 8;

/// The metadata names content that is not in object storage. The data is lost, not just
/// unreachable.
#[derive(Debug, Error)]
#[error("the content of {file} ({digest}) is missing from object storage")]
pub struct ContentMissing {
    /// The skill file whose content is missing, as `skill/path`.
    pub file: String,
    pub digest: String,
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("connection pool error: {0}")]
    Pool(String),
    #[error("could not build connection pool: {0}")]
    PoolBuild(String),
    #[error("database error: {0}")]
    Db(#[from] diesel::result::Error),
    #[error("migration error: {0}")]
    Migration(BoxError),
}

/// Applies pending migrations over a single synchronous connection, without a pool or object
/// storage. Used by the `migrate` command. Returns the number applied.
pub fn run_migrations(database_url: &str) -> Result<usize, StoreError> {
    let mut conn = diesel::PgConnection::establish(database_url)
        .map_err(|e| StoreError::Migration(Box::new(e)))?;
    let applied = conn
        .run_pending_migrations(MIGRATIONS)
        .map_err(StoreError::Migration)?;
    Ok(applied.len())
}

pub type PgPool = Pool<AsyncPgConnection>;

/// Connection pool settings. Each process holds its own pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolOptions {
    pub max_size: u32,
    /// How long a request waits for a free connection before it fails.
    pub connection_timeout: std::time::Duration,
}

impl Default for PoolOptions {
    fn default() -> Self {
        Self {
            max_size: 8,
            connection_timeout: std::time::Duration::from_secs(5),
        }
    }
}

#[derive(Clone)]
pub struct PgSkillStore {
    pool: PgPool,
    database_url: Arc<str>,
    blobs: Arc<dyn BlobStore>,
}

impl PgSkillStore {
    /// Creates a connection pool for `database_url`, with `blobs` for file content, using the
    /// default [`PoolOptions`]. Does not run migrations.
    pub async fn connect(
        database_url: &str,
        blobs: Arc<dyn BlobStore>,
    ) -> Result<Self, StoreError> {
        Self::connect_with(database_url, blobs, PoolOptions::default()).await
    }

    /// Like [`PgSkillStore::connect`], with explicit pool settings.
    /// The pool's timers need a running Tokio runtime, so this must be called from one.
    pub async fn connect_with(
        database_url: &str,
        blobs: Arc<dyn BlobStore>,
        options: PoolOptions,
    ) -> Result<Self, StoreError> {
        let manager = AsyncDieselConnectionManager::<AsyncPgConnection>::new(database_url);
        let pool = Pool::builder(manager)
            .runtime(Runtime::Tokio1)
            .max_size(options.max_size as usize)
            .wait_timeout(Some(options.connection_timeout))
            .create_timeout(Some(options.connection_timeout))
            .build()
            .map_err(|e| StoreError::PoolBuild(e.to_string()))?;
        metrics::register_pool_gauges(pool.clone());
        Ok(Self {
            pool,
            database_url: Arc::from(database_url),
            blobs,
        })
    }

    async fn conn(&self) -> Result<Object<AsyncPgConnection>, StoreError> {
        let started = Instant::now();
        let conn = self
            .pool
            .get()
            .await
            .map_err(|e| StoreError::Pool(e.to_string()))?;
        metrics::connection_wait(started);
        Ok(conn)
    }

    /// Checks that the database accepts a connection and a trivial query. Readiness probes use
    /// this. Object storage is not checked here: a storage outage fails the requests that need it,
    /// and leaves the rest of the API up.
    #[tracing::instrument(name = "store.ping", skip_all)]
    pub async fn ping(&self) -> Result<(), BoxError> {
        let mut conn = self.conn().await.map_err(to_box)?;
        diesel::sql_query("SELECT 1")
            .execute(&mut conn)
            .await
            .map_err(to_box)?;
        Ok(())
    }

    /// Applies all pending embedded migrations. Returns the number applied.
    #[tracing::instrument(name = "store.migrate", skip_all)]
    pub fn migrate(&self) -> Result<usize, StoreError> {
        run_migrations(&self.database_url)
    }

    /// Deletes content objects that no file row names, and that are older than `min_age`. Returns
    /// the number deleted.
    ///
    /// Each object is written once, under a fresh key, and never overwritten. So its last-modified
    /// time is its upload time, and an object younger than `min_age` may belong to a write still in
    /// progress. `min_age` must therefore exceed the longest write. Listing runs one page at a
    /// time, and each page is checked against the database.
    #[tracing::instrument(name = "store.content.gc", skip_all)]
    pub async fn delete_unreferenced_content(&self, min_age: Duration) -> Result<usize, BoxError> {
        let now = SystemTime::now();
        let mut deleted = 0;
        let mut after: Option<String> = None;
        loop {
            let (page, next) = self.blobs.list_page(after.as_deref()).await?;
            let old: Vec<BlobInfo> = page
                .into_iter()
                .filter(|b| is_content_key(&b.key))
                .filter(|b| now.duration_since(b.last_modified).unwrap_or_default() >= min_age)
                .collect();
            if !old.is_empty() {
                let keys: Vec<String> = old.iter().map(|b| b.key.clone()).collect();
                let mut conn = self.conn().await.map_err(to_box)?;
                let referenced: Vec<String> = skill_files::table
                    .filter(skill_files::object_key.eq_any(&keys))
                    .select(skill_files::object_key)
                    .distinct()
                    .load(&mut conn)
                    .await
                    .map_err(to_box)?;
                drop(conn);
                let referenced: HashSet<String> = referenced.into_iter().collect();
                for blob in old.iter().filter(|b| !referenced.contains(&b.key)) {
                    self.blobs.delete(&blob.key).await?;
                    deleted += 1;
                }
            }
            match next {
                Some(cursor) => after = Some(cursor),
                None => {
                    metrics::content_deleted(deleted as u64);
                    return Ok(deleted);
                }
            }
        }
    }
}

/// Objects under the content prefix belong to the store. Anything else in the bucket is left alone.
fn is_content_key(key: &str) -> bool {
    key.starts_with(CONTENT_PREFIX)
}

fn to_box<E: std::error::Error + Send + Sync + 'static>(e: E) -> BoxError {
    Box::new(e)
}

#[async_trait]
impl Health for PgSkillStore {
    async fn ping(&self) -> Result<(), BoxError> {
        PgSkillStore::ping(self).await
    }
}
