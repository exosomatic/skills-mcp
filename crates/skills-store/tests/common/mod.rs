//! Helpers shared by the Postgres integration tests. Each test binary includes this module with
//! `mod common;`.

use std::sync::Arc;

use skills_store::PgSkillStore;
use skills_store::blob::BlobStore;

/// Connects to the test database with `blobs` for content. Applies the migrations once per test
/// binary, since concurrent tests must not race on the migration table.
pub async fn connect(blobs: Arc<dyn BlobStore>) -> PgSkillStore {
    let url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set to run the Postgres integration tests");
    let store = PgSkillStore::connect(&url, blobs).await.expect("connect");
    static MIGRATED: std::sync::Once = std::sync::Once::new();
    MIGRATED.call_once(|| {
        store.migrate().expect("migrate");
    });
    store
}

/// Removes every skill at or below `prefix` when dropped, so a failed assertion leaves no rows.
pub struct Cleanup {
    store: PgSkillStore,
    prefix: String,
    handle: tokio::runtime::Handle,
}

impl Cleanup {
    pub fn new(store: &PgSkillStore, prefix: &str) -> Self {
        Self {
            store: store.clone(),
            prefix: prefix.to_string(),
            handle: tokio::runtime::Handle::current(),
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        // Drop is synchronous, so the deletes run on the test's multi-threaded runtime.
        let (store, prefix) = (self.store.clone(), self.prefix.clone());
        tokio::task::block_in_place(|| self.handle.block_on(remove_prefix(&store, &prefix)));
    }
}

async fn remove_prefix(store: &PgSkillStore, prefix: &str) {
    let Ok(all) = skills_core::SkillSource::list_skills(store, None, 10_000).await else {
        return;
    };
    let nested = format!("{prefix}/");
    let mut doomed: Vec<String> = all
        .into_iter()
        .map(|s| s.path)
        .filter(|p| p == prefix || p.starts_with(&nested))
        .collect();
    // Deepest first, so no delete is left pointing at a skill its parent already removed.
    doomed.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for path in doomed {
        let _ = skills_core::SkillWriter::delete_skill(store, &path).await;
    }
}
