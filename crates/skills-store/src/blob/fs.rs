//! Content kept in a directory on the local filesystem, such as a mounted volume.

use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use skills_core::BoxError;
use tokio::fs;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

use super::{BlobInfo, BlobStore, LIST_PAGE_SIZE, Unavailable};

/// Holds writes in progress. Listings skip it, and keys cannot name it.
const STAGING_DIR: &str = ".tmp";

/// Content kept in a directory on the local filesystem. Keys are relative paths under the directory,
/// e.g. `content/<uuid>`.
///
/// A write is staged in `<root>/.tmp`, synced, and renamed into place, so a reader never sees a
/// partial object. Listing walks the whole tree for every page, so garbage collection slows as the
/// number of objects grows. That suits stores of tens of thousands of files; use S3 beyond that.
pub struct FsBlobs {
    root: PathBuf,
}

impl FsBlobs {
    /// Stores content under `root`, creating the directory if it does not exist.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, BoxError> {
        let root = root.into();
        std::fs::create_dir_all(root.join(STAGING_DIR))
            .map_err(|e| format!("cannot use content directory {}: {e}", root.display()))?;
        Ok(Self { root })
    }

    /// The file for `key`. Only plain path components are accepted, so a key cannot leave the root
    /// or reach the staging directory.
    fn path(&self, key: &str) -> Result<PathBuf, BoxError> {
        let relative = Path::new(key);
        let plain = relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
        if key.is_empty() || !plain || key.split('/').next() == Some(STAGING_DIR) {
            return Err(format!("invalid content key {key:?}").into());
        }
        Ok(self.root.join(relative))
    }

    fn staging_file(&self) -> PathBuf {
        self.root.join(STAGING_DIR).join(Uuid::new_v4().to_string())
    }

    /// Writes `body` to a staged file, then renames it to `key`. A failing reader is the caller's
    /// error, not an outage, so it is not [`Unavailable`].
    async fn store(
        &self,
        key: &str,
        body: &mut (dyn AsyncRead + Send + Unpin),
    ) -> Result<(), BoxError> {
        let target = self.path(key)?;
        let staged = self.staging_file();
        let result: Result<(), BoxError> = async {
            write_file(&staged, key, body).await?;
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .await
                    .map_err(|e| io_error(format!("create the directory for {key}"), e))?;
            }
            fs::rename(&staged, &target)
                .await
                .map_err(|e| io_error(format!("rename {key} into place"), e))
        }
        .await;
        if result.is_err() {
            let _ = fs::remove_file(&staged).await;
        }
        result
    }
}

/// Copies `body` into the file at `path` and syncs it to disk.
async fn write_file(
    path: &Path,
    key: &str,
    body: &mut (dyn AsyncRead + Send + Unpin),
) -> Result<(), BoxError> {
    let mut file = fs::File::create(path)
        .await
        .map_err(|e| io_error(format!("create a file for {key}"), e))?;
    let mut chunk = [0u8; 8192];
    loop {
        let n = body.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        file.write_all(&chunk[..n])
            .await
            .map_err(|e| io_error(format!("write {key}"), e))?;
    }
    file.sync_all()
        .await
        .map_err(|e| io_error(format!("sync {key}"), e))
}

/// A disk error is treated like an outage, so the retry and breaker logic applies to it.
fn io_error(action: String, e: std::io::Error) -> BoxError {
    Box::new(Unavailable(format!("filesystem: {action}: {e}")))
}

/// The key for a path relative to the root, joined with `/`. `None` for names that are not UTF-8.
fn key_of(relative: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = relative
        .components()
        .map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    parts.map(|p| p.join("/"))
}

#[async_trait]
impl BlobStore for FsBlobs {
    async fn put(&self, key: &str, content: &[u8]) -> Result<(), BoxError> {
        let mut body: &[u8] = content;
        self.store(key, &mut body).await
    }

    async fn put_stream(
        &self,
        key: &str,
        body: &mut (dyn AsyncRead + Send + Unpin),
    ) -> Result<(), BoxError> {
        self.store(key, body).await
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BoxError> {
        match fs::read(self.path(key)?).await {
            Ok(content) => Ok(Some(content)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(format!("read {key}"), e)),
        }
    }

    async fn list_page(
        &self,
        after: Option<&str>,
    ) -> Result<(Vec<BlobInfo>, Option<String>), BoxError> {
        // Collect every key first, then stat only the page that is returned.
        let staging = self.root.join(STAGING_DIR);
        let mut found: Vec<(String, PathBuf)> = Vec::new();
        let mut pending = vec![self.root.clone()];
        while let Some(dir) = pending.pop() {
            let list_err = |e| io_error(format!("list {}", dir.display()), e);
            let mut entries = fs::read_dir(&dir).await.map_err(list_err)?;
            while let Some(entry) = entries.next_entry().await.map_err(list_err)? {
                let path = entry.path();
                if path == staging {
                    continue;
                }
                let kind = entry.file_type().await.map_err(list_err)?;
                if kind.is_dir() {
                    pending.push(path);
                } else if kind.is_file()
                    && let Ok(relative) = path.strip_prefix(&self.root)
                    && let Some(key) = key_of(relative)
                {
                    found.push((key, path));
                }
            }
        }
        found.sort();
        found.retain(|(key, _)| after.is_none_or(|a| key.as_str() > a));
        let more = found.len() > LIST_PAGE_SIZE;
        found.truncate(LIST_PAGE_SIZE);
        let mut page = Vec::with_capacity(found.len());
        for (key, path) in found {
            let last_modified = fs::metadata(&path)
                .await
                .and_then(|meta| meta.modified())
                .map_err(|e| io_error(format!("stat {key}"), e))?;
            page.push(BlobInfo { key, last_modified });
        }
        let next = more.then(|| page.last().map(|b| b.key.clone())).flatten();
        Ok((page, next))
    }

    async fn delete(&self, key: &str) -> Result<(), BoxError> {
        match fs::remove_file(self.path(key)?).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_error(format!("delete {key}"), e)),
        }
    }

    async fn ping(&self) -> Result<(), BoxError> {
        // Writes a probe file, so a read-only or missing volume fails the check too.
        let probe = self.staging_file();
        fs::write(&probe, b"")
            .await
            .map_err(|e| io_error("write a probe file".into(), e))?;
        fs::remove_file(&probe)
            .await
            .map_err(|e| io_error("remove the probe file".into(), e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_root() -> PathBuf {
        std::env::temp_dir().join(format!("skills-blobs-{}", Uuid::new_v4()))
    }

    #[tokio::test]
    async fn round_trips_pages_and_deletes() {
        let root = scratch_root();
        let blobs = FsBlobs::new(&root).unwrap();
        blobs.put("content/abc", b"hello").await.unwrap();
        assert_eq!(
            blobs.get("content/abc").await.unwrap(),
            Some(b"hello".to_vec())
        );
        assert_eq!(blobs.get("content/missing").await.unwrap(), None);
        for i in 0..LIST_PAGE_SIZE + 5 {
            blobs.put(&format!("content/{i:06}"), b"x").await.unwrap();
        }

        let mut seen = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let (page, next) = blobs.list_page(after.as_deref()).await.unwrap();
            seen.extend(page.into_iter().map(|b| b.key));
            match next {
                Some(cursor) => after = Some(cursor),
                None => break,
            }
        }
        assert_eq!(seen.len(), LIST_PAGE_SIZE + 5 + 1);
        assert!(seen.windows(2).all(|w| w[0] < w[1]), "keys in order");
        assert!(!seen.iter().any(|k| k.starts_with(STAGING_DIR)));

        blobs.delete("content/abc").await.unwrap();
        assert_eq!(blobs.get("content/abc").await.unwrap(), None);
        blobs.delete("content/abc").await.unwrap();
        blobs.ping().await.unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn rejects_keys_outside_the_root() {
        let root = scratch_root();
        let blobs = FsBlobs::new(&root).unwrap();
        for key in [
            "",
            "/etc/passwd",
            "../escape",
            "content/../../escape",
            ".tmp/x",
        ] {
            assert!(blobs.put(key, b"x").await.is_err(), "accepted {key:?}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
