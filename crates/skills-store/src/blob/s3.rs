//! Content in an S3 bucket, or an S3-compatible service such as Garage or MinIO.

use std::time::SystemTime;

use async_trait::async_trait;
use s3::creds::Credentials;
use s3::error::S3Error;
use s3::{Bucket, Region};
use skills_core::BoxError;
use tokio::io::AsyncRead;

use super::{BlobInfo, BlobStore, LIST_PAGE_SIZE, Unavailable};

/// Connection settings for an S3 bucket. Credentials come from the standard AWS environment
/// variables (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`), the AWS profile, or instance metadata.
#[derive(Debug, Clone)]
pub struct S3Config {
    pub bucket: String,
    pub region: String,
    /// Endpoint of an S3-compatible service such as Garage or MinIO. Empty means AWS.
    pub endpoint: Option<String>,
    pub path_style: bool,
    /// Longest one request may take.
    pub request_timeout: std::time::Duration,
}

pub struct S3Blobs {
    bucket: Box<Bucket>,
}

impl S3Blobs {
    pub fn new(config: &S3Config) -> Result<Self, BoxError> {
        let region = match &config.endpoint {
            Some(endpoint) => Region::Custom {
                region: config.region.clone(),
                endpoint: endpoint.clone(),
            },
            None => config.region.parse::<Region>()?,
        };
        let credentials = Credentials::default()?;
        let mut bucket = Bucket::new(&config.bucket, region, credentials)?;
        if config.path_style || config.endpoint.is_some() {
            bucket = bucket.with_path_style();
        }
        let bucket = bucket.with_request_timeout(config.request_timeout)?;
        Ok(Self { bucket })
    }
}

/// A transport error. These are transient: the network or the service did not answer.
fn transport<E: std::fmt::Display>(action: &str, key: &str, e: E) -> BoxError {
    Box::new(Unavailable(format!("S3 {action} {key}: {e}")))
}

/// The error for an unexpected HTTP status. Server errors and throttling are transient.
fn status_error(status: u16, action: &str, key: &str) -> BoxError {
    let message = format!("S3 {action} {key} failed with HTTP {status}");
    if status >= 500 || status == 429 {
        Box::new(Unavailable(message))
    } else {
        message.into()
    }
}

fn check_status(status: u16, expected: &[u16], action: &str, key: &str) -> Result<(), BoxError> {
    if expected.contains(&status) {
        Ok(())
    } else {
        Err(status_error(status, action, key))
    }
}

#[async_trait]
impl BlobStore for S3Blobs {
    async fn put(&self, key: &str, content: &[u8]) -> Result<(), BoxError> {
        let response = self
            .bucket
            .put_object(key, content)
            .await
            .map_err(|e| transport("PUT", key, e))?;
        check_status(response.status_code(), &[200], "PUT", key)
    }

    async fn put_stream(
        &self,
        key: &str,
        body: &mut (dyn AsyncRead + Send + Unpin),
    ) -> Result<(), BoxError> {
        // Large bodies go out as multipart uploads, a chunk at a time.
        let response = self
            .bucket
            .put_object_stream(body, key)
            .await
            .map_err(|e| match e {
                // The reader failed, which is the client's stream rather than S3. Not an outage.
                S3Error::Io(e) => Box::new(e) as BoxError,
                other => transport("PUT", key, other),
            })?;
        check_status(response.status_code(), &[200], "PUT", key)
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BoxError> {
        let response = self
            .bucket
            .get_object(key)
            .await
            .map_err(|e| transport("GET", key, e))?;
        match response.status_code() {
            200 => Ok(Some(response.to_vec())),
            404 => Ok(None),
            status => Err(status_error(status, "GET", key)),
        }
    }

    async fn list_page(
        &self,
        after: Option<&str>,
    ) -> Result<(Vec<BlobInfo>, Option<String>), BoxError> {
        let (result, status) = self
            .bucket
            .list_page(
                String::new(),
                None,
                None,
                after.map(str::to_string),
                Some(LIST_PAGE_SIZE),
            )
            .await
            .map_err(|e| transport("LIST", "", e))?;
        check_status(status, &[200], "LIST", "")?;
        let mut blobs = Vec::with_capacity(result.contents.len());
        for object in result.contents {
            let last_modified = time::OffsetDateTime::parse(
                &object.last_modified,
                &time::format_description::well_known::Rfc3339,
            )?;
            blobs.push(BlobInfo {
                key: object.key,
                last_modified: SystemTime::from(last_modified),
            });
        }
        let next = if result.is_truncated {
            blobs.last().map(|b| b.key.clone())
        } else {
            None
        };
        Ok((blobs, next))
    }

    async fn delete(&self, key: &str) -> Result<(), BoxError> {
        let response = self
            .bucket
            .delete_object(key)
            .await
            .map_err(|e| transport("DELETE", key, e))?;
        // S3 answers 204 for a delete; a missing key is also fine.
        check_status(response.status_code(), &[200, 204, 404], "DELETE", key)
    }

    async fn ping(&self) -> Result<(), BoxError> {
        let exists = self
            .bucket
            .exists()
            .await
            .map_err(|e| transport("bucket check", "", e))?;
        if exists {
            Ok(())
        } else {
            Err(Box::new(Unavailable("the bucket does not exist".into())))
        }
    }
}
