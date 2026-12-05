//! Object storage for skill file content.
//!
//! Every upload gets a new random key, so an object is written once and never overwritten. That
//! lets garbage collection judge an object by its last-modified time alone.

mod fs;
mod memory;
mod resilience;
mod s3;

use std::time::SystemTime;

use async_trait::async_trait;
use skills_core::BoxError;
use tokio::io::AsyncRead;
use uuid::Uuid;

pub use fs::FsBlobs;
pub use memory::MemoryBlobs;
pub use resilience::{ResiliencePolicy, ResilientBlobs};
pub use s3::{S3Blobs, S3Config};

/// Keys per listing page. Garbage collection holds one page in memory at a time.
pub const LIST_PAGE_SIZE: usize = 1000;

/// Prefix of content objects.
pub const CONTENT_PREFIX: &str = "content/";

/// A fresh key for one upload.
pub fn new_content_key() -> String {
    format!("{CONTENT_PREFIX}{}", Uuid::new_v4().simple())
}

/// Where file content lives. Implementations must be safe to call from many tasks.
#[async_trait]
pub trait BlobStore: Send + Sync {
    async fn put(&self, key: &str, content: &[u8]) -> Result<(), BoxError>;
    /// Stores whatever `body` yields under `key`, without holding it all in memory. The reader is
    /// consumed, so a failed call cannot be retried with the same reader.
    async fn put_stream(
        &self,
        key: &str,
        body: &mut (dyn AsyncRead + Send + Unpin),
    ) -> Result<(), BoxError>;
    /// `Ok(None)` when the key does not exist.
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BoxError>;
    /// Up to [`LIST_PAGE_SIZE`] keys in key order, after `after`, with the cursor for the next page
    /// (`None` when the listing is complete).
    async fn list_page(
        &self,
        after: Option<&str>,
    ) -> Result<(Vec<BlobInfo>, Option<String>), BoxError>;
    /// Removes an object. A missing key is not an error.
    async fn delete(&self, key: &str) -> Result<(), BoxError>;
    /// Checks that the store is reachable.
    async fn ping(&self) -> Result<(), BoxError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobInfo {
    pub key: String,
    pub last_modified: SystemTime,
}

/// The object store could not be reached or failed. Callers can answer with a retryable error.
#[derive(Debug, thiserror::Error)]
#[error("object storage is unavailable: {0}")]
pub struct Unavailable(pub String);
