//! Integration tests for the filesystem content backend, which is the default when
//! `CONTENT_BACKEND` is unset. They need Postgres and run with `just test-integration`.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::Cleanup;
use skills_core::{SkillFile, SkillSource, SkillWriter};
use skills_store::blob::FsBlobs;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn filesystem_content_round_trips_and_survives_gc() {
    let root = std::env::temp_dir().join(format!("skills-fs-it-{}", std::process::id()));
    let blobs = Arc::new(FsBlobs::new(&root).expect("create the content directory"));
    let store = common::connect(blobs).await;

    let base = format!("it-fs-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let skill_md = format!("---\nname: {base}\ndescription: d\n---\n");
    store
        .create_skill(
            "test",
            &base,
            vec![
                SkillFile::new("SKILL.md".into(), skill_md.into_bytes()),
                SkillFile::new("notes.md".into(), b"buffered notes".to_vec()),
            ],
        )
        .await
        .unwrap();
    store
        .write_file_stream("test", &base, "stream.md", &b"streamed to disk"[..], None)
        .await
        .unwrap();

    let notes = store
        .read_file(&format!("{base}/notes.md"))
        .await
        .unwrap()
        .expect("found");
    assert_eq!(notes.file.content, b"buffered notes");
    let streamed = store
        .read_file(&format!("{base}/stream.md"))
        .await
        .unwrap()
        .expect("found");
    assert_eq!(streamed.file.content, b"streamed to disk");

    // Every object is named by a row, so a pass with no age floor deletes nothing.
    let deleted = store
        .delete_unreferenced_content(Duration::ZERO)
        .await
        .unwrap();
    assert_eq!(deleted, 0, "referenced content is never collected");
    let still_there = store
        .read_file(&format!("{base}/stream.md"))
        .await
        .unwrap()
        .expect("found");
    assert_eq!(still_there.file.content, b"streamed to disk");

    std::fs::remove_dir_all(&root).expect("remove the content directory");
}
