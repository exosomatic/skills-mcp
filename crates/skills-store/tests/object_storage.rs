//! Tests for content in S3-compatible storage. They are `#[ignore]`d and run with
//! `just test-integration`, which needs `TEST_DATABASE_URL`, `TEST_S3_ENDPOINT`, `TEST_S3_BUCKET`,
//! `TEST_S3_REGION` and the `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` pair.
//!
//! The garbage-collection tests sweep the whole bucket, so `TEST_S3_BUCKET` must be a bucket that
//! holds nothing else. The dev setup in `deploy/garage` creates one for this, separate from the dev
//! `skills` bucket.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::Cleanup;
use skills_core::{SkillFile, SkillSource, SkillWriter, WriteError};
use skills_store::PgSkillStore;
use skills_store::blob::{BlobStore, S3Blobs, S3Config, new_content_key};

/// The tests share one bucket, and the GC tests sweep all of it. Each S3 test holds this lock for
/// its whole run, so one test's garbage collection cannot delete another test's fresh upload.
static BUCKET_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn s3() -> Arc<S3Blobs> {
    let endpoint = std::env::var("TEST_S3_ENDPOINT").expect("TEST_S3_ENDPOINT must be set");
    let bucket = std::env::var("TEST_S3_BUCKET").expect("TEST_S3_BUCKET must be set");
    let region = std::env::var("TEST_S3_REGION").unwrap_or_else(|_| "garage".into());
    Arc::new(
        S3Blobs::new(&S3Config {
            bucket,
            region,
            endpoint: Some(endpoint),
            path_style: true,
            request_timeout: std::time::Duration::from_secs(10),
        })
        .expect("build S3 client"),
    )
}

async fn store(blobs: Arc<S3Blobs>) -> PgSkillStore {
    common::connect(blobs).await
}

/// Content as the store writes it: zstd-compressed.
fn pack(bytes: &[u8]) -> Vec<u8> {
    zstd::encode_all(bytes, 3).unwrap()
}

fn files(path: &str, extra: &[(&str, &str)]) -> Vec<SkillFile> {
    let name = path.rsplit('/').next().unwrap();
    let md = format!("---\nname: {name}\ndescription: {name} skill\n---\n");
    let mut out = vec![SkillFile::new("SKILL.md".into(), md.into_bytes())];
    out.extend(
        extra
            .iter()
            .map(|(p, c)| SkillFile::new(p.to_string(), c.as_bytes().to_vec())),
    );
    out
}

/// Every object in the bucket, counted one listing page at a time.
async fn object_count(blobs: &S3Blobs) -> usize {
    let mut count = 0;
    let mut after = None;
    loop {
        let (page, next) = blobs.list_page(after.as_deref()).await.unwrap();
        count += page.len();
        match next {
            Some(cursor) => after = Some(cursor),
            None => return count,
        }
    }
}

/// The key of the object that holds `content`. The store writes each upload under a fresh key, so
/// the test finds it by its bytes.
async fn key_holding(blobs: &S3Blobs, content: &[u8]) -> String {
    let wanted = pack(content);
    let mut after = None;
    loop {
        let (page, next) = blobs.list_page(after.as_deref()).await.unwrap();
        for object in &page {
            if blobs.get(&object.key).await.unwrap().as_deref() == Some(wanted.as_slice()) {
                return object.key.clone();
            }
        }
        match next {
            Some(cursor) => after = Some(cursor),
            None => panic!("no object holds {content:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an S3 endpoint; run with `just test-integration`"]
async fn s3_round_trip() {
    let _bucket = BUCKET_LOCK.lock().await;
    let blobs = s3();
    let key = format!("tests/{}", std::process::id());
    blobs.put(&key, b"hello object storage").await.unwrap();
    assert_eq!(
        blobs.get(&key).await.unwrap().as_deref(),
        Some(&b"hello object storage"[..])
    );
    let (page, _) = blobs.list_page(None).await.unwrap();
    assert!(page.iter().any(|b| b.key == key));
    blobs.delete(&key).await.unwrap();
    assert_eq!(blobs.get(&key).await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres and S3; run with `just test-integration`"]
async fn file_content_is_read_back_from_s3() {
    let _bucket = BUCKET_LOCK.lock().await;
    let blobs = s3();
    let store = store(blobs.clone()).await;
    let base = format!("it-s3-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let text = format!("content for {base}");
    store
        .create_skill("test", &base, files(&base, &[("guide.md", &text)]))
        .await
        .unwrap();

    let stored = blobs
        .get(&key_holding(&blobs, text.as_bytes()).await)
        .await
        .unwrap()
        .unwrap();
    let decoded = zstd::decode_all(stored.as_slice()).unwrap();
    assert_eq!(decoded, text.as_bytes(), "content is in S3, compressed");

    let hit = store
        .read_file(&format!("{base}/guide.md"))
        .await
        .unwrap()
        .expect("found");
    assert_eq!(hit.file.content, text.as_bytes());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres and S3; run with `just test-integration`"]
async fn gc_keeps_referenced_content_and_removes_orphans() {
    let _bucket = BUCKET_LOCK.lock().await;
    let blobs = s3();
    let store = store(blobs.clone()).await;
    let base = format!("it-gc-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let kept = format!("kept {base}");
    store
        .create_skill("test", &base, files(&base, &[("kept.md", &kept)]))
        .await
        .unwrap();

    // An upload from a write that never commits: nothing names its key.
    let orphan = format!("orphan {base}");
    let orphan_key = new_content_key();
    blobs
        .put(&orphan_key, &pack(orphan.as_bytes()))
        .await
        .unwrap();

    // Age limit of zero makes the fresh orphan eligible.
    let deleted = store
        .delete_unreferenced_content(Duration::ZERO)
        .await
        .unwrap();
    assert!(deleted >= 1, "the orphan is deleted");
    assert_eq!(blobs.get(&orphan_key).await.unwrap(), None);

    assert!(
        blobs
            .get(&key_holding(&blobs, kept.as_bytes()).await)
            .await
            .unwrap()
            .is_some(),
        "referenced content survives"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres and S3; run with `just test-integration`"]
async fn young_orphans_are_kept() {
    let _bucket = BUCKET_LOCK.lock().await;
    let blobs = s3();
    let store = store(blobs.clone()).await;
    let content = format!("young orphan {}", std::process::id());
    let key = new_content_key();
    blobs.put(&key, &pack(content.as_bytes())).await.unwrap();

    store
        .delete_unreferenced_content(Duration::from_secs(3600))
        .await
        .unwrap();
    assert!(
        blobs.get(&key).await.unwrap().is_some(),
        "an upload that may still be committing is not touched"
    );
    blobs.delete(&key).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres and S3; run with `just test-integration`"]
async fn content_deleted_from_s3_is_reported_as_missing() {
    let _bucket = BUCKET_LOCK.lock().await;
    let blobs = s3();
    let store = store(blobs.clone()).await;
    let base = format!("it-missing-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let text = format!("gone {base}");
    store
        .create_skill("test", &base, files(&base, &[("gone.md", &text)]))
        .await
        .unwrap();
    blobs
        .delete(&key_holding(&blobs, text.as_bytes()).await)
        .await
        .unwrap();

    let err = store
        .read_file(&format!("{base}/gone.md"))
        .await
        .expect_err("the metadata names content that is gone");
    assert!(
        err.is::<skills_store::ContentMissing>(),
        "missing content is distinguished from an outage: {err}"
    );
}

/// Content written by a committed write is kept by a garbage collection pass with the usual one-hour
/// age floor. The object is younger than that, and it is named by a row.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres and S3; run with `just test-integration`"]
async fn gc_keeps_content_of_a_committed_write() {
    let _bucket = BUCKET_LOCK.lock().await;
    let blobs = s3();
    let store = store(blobs.clone()).await;
    let base = format!("it-gcrace-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let text = format!("in flight {base}");
    store
        .create_skill("test", &base, files(&base, &[("flight.md", &text)]))
        .await
        .unwrap();

    store
        .delete_unreferenced_content(Duration::from_secs(3600))
        .await
        .unwrap();
    let hit = store
        .read_file(&format!("{base}/flight.md"))
        .await
        .unwrap()
        .expect("found");
    assert_eq!(hit.file.content, text.as_bytes());
}

/// A refused write uploads nothing: a stale digest, a write to a missing skill, and a create over
/// the file limit are all checked before any content is sent.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres and S3; run with `just test-integration`"]
async fn refused_writes_upload_nothing() {
    let _bucket = BUCKET_LOCK.lock().await;
    let blobs = s3();
    let store = store(blobs.clone()).await;
    let base = format!("it-refuse-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    store
        .create_skill("test", &base, files(&base, &[("a.md", "v1")]))
        .await
        .unwrap();

    let before = object_count(&blobs).await;

    let err = store
        .write_file(
            "test",
            &base,
            SkillFile::new("a.md".into(), b"never sent".to_vec()),
            Some("sha256:stale"),
        )
        .await
        .expect_err("the expected digest is stale");
    assert!(matches!(err, WriteError::Conflict { .. }), "got {err:?}");

    let err = store
        .write_file(
            "test",
            &format!("{base}-missing"),
            SkillFile::new("a.md".into(), b"never sent".to_vec()),
            None,
        )
        .await
        .expect_err("the skill does not exist");
    assert!(matches!(err, WriteError::UnknownSkill(_)), "got {err:?}");

    let too_many: Vec<SkillFile> = (0..=skills_core::MAX_FILES_PER_SKILL)
        .map(|i| SkillFile::new(format!("f{i}.md"), b"x".to_vec()))
        .collect();
    let err = store
        .create_skill("test", &format!("{base}-big"), too_many)
        .await
        .expect_err("over the file limit");
    assert!(matches!(err, WriteError::Invalid(_)), "got {err:?}");

    assert_eq!(
        object_count(&blobs).await,
        before,
        "no refused write left content behind"
    );
}

/// A streamed file bigger than one S3 chunk goes up as a multipart upload under its own key, and
/// reads back intact.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres and S3; run with `just test-integration`"]
async fn streamed_write_uploads_large_content_in_parts() {
    let _bucket = BUCKET_LOCK.lock().await;
    let blobs = s3();
    let store = store(blobs.clone()).await;
    let base = format!("it-bigstream-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    store
        .create_skill("test", &base, files(&base, &[]))
        .await
        .unwrap();
    let before = object_count(&blobs).await;

    // 15 MiB, the most one file may be, with a pattern that does not compress away.
    let content: Vec<u8> = (0..15 * 1024 * 1024u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let stored = store
        .write_file_stream("test", &base, "big.bin", content.as_slice(), None)
        .await
        .unwrap();
    assert_eq!(stored.size, content.len() as u64);
    assert_eq!(stored.digest, skills_core::digest(&content));

    let read = store
        .read_file(&format!("{base}/big.bin"))
        .await
        .unwrap()
        .expect("found")
        .file;
    assert!(read.content == content, "content read back differs");
    assert_eq!(
        object_count(&blobs).await,
        before + 1,
        "one object for the streamed file, and no staged copy"
    );
}
