//! An in-memory store, for tests and tooling. Content is lost when the process exits.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::SystemTime;

use async_trait::async_trait;
use skills_core::BoxError;
use tokio::io::{AsyncRead, AsyncReadExt};

use super::{BlobInfo, BlobStore, LIST_PAGE_SIZE};

#[derive(Default)]
pub struct MemoryBlobs {
    objects: Mutex<HashMap<String, (Vec<u8>, SystemTime)>>,
}

impl MemoryBlobs {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (Vec<u8>, SystemTime)>> {
        self.objects.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[async_trait]
impl BlobStore for MemoryBlobs {
    async fn put(&self, key: &str, content: &[u8]) -> Result<(), BoxError> {
        self.lock()
            .insert(key.to_string(), (content.to_vec(), SystemTime::now()));
        Ok(())
    }

    async fn put_stream(
        &self,
        key: &str,
        body: &mut (dyn AsyncRead + Send + Unpin),
    ) -> Result<(), BoxError> {
        // A plain `read` loop: `read_to_end` asserts that a reader which fails has added no bytes,
        // and a compressing reader can break that on its error path.
        let mut content = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match body.read(&mut chunk).await? {
                0 => break,
                n => content.extend_from_slice(&chunk[..n]),
            }
        }
        self.put(key, &content).await
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BoxError> {
        Ok(self.lock().get(key).map(|(content, _)| content.clone()))
    }

    async fn list_page(
        &self,
        after: Option<&str>,
    ) -> Result<(Vec<BlobInfo>, Option<String>), BoxError> {
        let objects = self.lock();
        let mut keys: Vec<&String> = objects
            .keys()
            .filter(|k| after.is_none_or(|a| k.as_str() > a))
            .collect();
        keys.sort();
        let more = keys.len() > LIST_PAGE_SIZE;
        let page: Vec<BlobInfo> = keys
            .into_iter()
            .take(LIST_PAGE_SIZE)
            .map(|key| BlobInfo {
                key: key.clone(),
                last_modified: objects[key].1,
            })
            .collect();
        let next = more.then(|| page.last().map(|b| b.key.clone())).flatten();
        Ok((page, next))
    }

    async fn delete(&self, key: &str) -> Result<(), BoxError> {
        self.lock().remove(key);
        Ok(())
    }

    async fn ping(&self) -> Result<(), BoxError> {
        Ok(())
    }
}
