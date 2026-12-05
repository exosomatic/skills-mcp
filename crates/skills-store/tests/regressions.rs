//! Regression tests for store behaviour that once failed: nested skills surviving their parent's
//! delete, racing creates surfacing as backend errors, digests taken from caller fields, and the
//! per-skill size limit. Run with `just test-integration`.

use std::sync::Arc;

use skills_core::{MAX_BYTES_PER_SKILL, SkillFile, SkillSource, SkillWriter, WriteError};

use skills_store::PgSkillStore;
use skills_store::blob::MemoryBlobs;

mod common;
use common::Cleanup;

async fn store() -> PgSkillStore {
    common::connect(Arc::new(MemoryBlobs::default())).await
}

/// A `SKILL.md` at the root of `path`, whose name matches the last segment.
fn root_md(path: &str) -> SkillFile {
    let name = path.rsplit('/').next().unwrap();
    SkillFile::new(
        "SKILL.md".into(),
        format!("---\nname: {name}\ndescription: {name} skill\n---\n").into_bytes(),
    )
}

fn text(path: &str, content: &str) -> SkillFile {
    SkillFile::new(path.into(), content.as_bytes().to_vec())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn deleting_a_parent_removes_its_nested_skills() {
    let store = store().await;
    let base = format!("it-reg-orphan-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let child = format!("{base}/child");
    store
        .create_skill(
            "test",
            &base,
            vec![root_md(&base), text("notes.md", "parent")],
        )
        .await
        .unwrap();
    store
        .create_skill("test", &child, vec![root_md(&child), text("c.md", "child")])
        .await
        .unwrap();

    store.delete_skill(&base).await.unwrap();
    assert!(store.get_skill(&child).await.unwrap().is_none());

    // Recreating the parent must not inherit the old child's files.
    store
        .create_skill("test", &base, vec![root_md(&base)])
        .await
        .unwrap();
    let files: Vec<String> = store
        .get_skill(&base)
        .await
        .unwrap()
        .unwrap()
        .files
        .into_iter()
        .map(|f| f.path)
        .collect();
    assert_eq!(files, ["SKILL.md"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn racing_creates_of_one_path_conflict_instead_of_failing() {
    let store = store().await;
    let path = format!("it-reg-race-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &path);

    const RACERS: usize = 8;
    let barrier = Arc::new(tokio::sync::Barrier::new(RACERS));
    let handles: Vec<_> = (0..RACERS)
        .map(|_| {
            let (store, path, barrier) = (store.clone(), path.clone(), barrier.clone());
            tokio::spawn(async move {
                let files = vec![root_md(&path)];
                barrier.wait().await;
                store.create_skill("test", &path, files).await
            })
        })
        .collect();
    let mut results = Vec::new();
    for handle in handles {
        results.push(handle.await.unwrap());
    }

    let created = results.iter().filter(|r| r.is_ok()).count();
    assert_eq!(created, 1, "exactly one create should win");
    for result in results.iter().filter(|r| r.is_err()) {
        assert!(
            matches!(result, Err(WriteError::AlreadyExists(_))),
            "losers must get AlreadyExists, got {result:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn create_returns_the_skill_as_stored() {
    let store = store().await;
    let base = format!("it-reg-return-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let summary = store
        .create_skill("test", &base, vec![root_md(&base), text("notes.md", "hi")])
        .await
        .unwrap();
    assert_eq!(summary.path, base);
    let mut paths: Vec<String> = summary.files.iter().map(|f| f.path.clone()).collect();
    paths.sort();
    assert_eq!(paths, ["SKILL.md", "notes.md"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn stored_digest_is_computed_from_content() {
    let store = store().await;
    let base = format!("it-reg-digest-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let mut lying = text("notes.md", "real content");
    lying.digest = "sha256:bogus".into();
    lying.size = 1;
    store
        .create_skill("test", &base, vec![root_md(&base), lying])
        .await
        .unwrap();

    let stored = store
        .read_file(&format!("{base}/notes.md"))
        .await
        .unwrap()
        .unwrap()
        .file;
    assert_eq!(stored.digest, skills_core::digest(b"real content"));
    assert_eq!(stored.size, "real content".len() as u64);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn write_refuses_to_exceed_the_skill_size_limit() {
    let store = store().await;
    let base = format!("it-reg-size-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    store
        .create_skill("test", &base, vec![root_md(&base)])
        .await
        .unwrap();

    let too_big = SkillFile::new(
        "big.bin".into(),
        vec![0u8; MAX_BYTES_PER_SKILL as usize + 1],
    );
    assert!(matches!(
        store.write_file("test", &base, too_big, None).await,
        Err(WriteError::Invalid(_))
    ));
    assert!(
        store
            .read_file(&format!("{base}/big.bin"))
            .await
            .unwrap()
            .is_none()
    );
}
