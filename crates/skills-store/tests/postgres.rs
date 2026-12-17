//! Integration tests against a real Postgres. They are `#[ignore]`d so that a plain
//! `cargo test` stays database-free; run them with `just test-integration`, which
//! needs `TEST_DATABASE_URL`. Each test uses its own skill path prefix and cleans up.

use skills_core::{
    AuthError, Authenticator, DeclarativeSkill, Scope, SkillFile, SkillReconciler, SkillSource,
    SkillWriter, WriteError,
};
use std::sync::Arc;

use skills_core::auth::{LoginRequest, NewSession};
use skills_store::PgSkillStore;
use skills_store::blob::{BlobStore, MemoryBlobs};

mod common;
use common::Cleanup;

async fn store() -> PgSkillStore {
    common::connect(Arc::new(MemoryBlobs::default())).await
}

/// Files for a valid skill at `path`: a `SKILL.md` whose name matches the path, plus `extra`.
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

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn nested_skill_wins_over_parent_prefix() {
    let store = store().await;
    let base = format!("it-nest-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let child = format!("{base}/billing/refunds");
    store
        .create_skill("test", &base, files(&base, &[("notes.md", "parent")]))
        .await
        .unwrap();
    store
        .create_skill("test", &child, files(&child, &[]))
        .await
        .unwrap();

    let hit = store
        .read_file(&format!("{child}/SKILL.md"))
        .await
        .unwrap()
        .expect("found");
    assert_eq!(hit.skill_path, child, "longest skill path should win");
    assert_eq!(hit.file.path, "SKILL.md");

    let parent_file = store
        .read_file(&format!("{base}/notes.md"))
        .await
        .unwrap()
        .expect("found");
    assert_eq!(parent_file.skill_path, base);
    assert!(
        store
            .read_file(&format!("{base}/nope.md"))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn list_pages_by_path_and_get_returns_manifest() {
    let store = store().await;
    let base = format!("it-list-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    for leaf in ["a", "b", "c"] {
        let path = format!("{base}/{leaf}");
        store
            .create_skill("test", &path, files(&path, &[("notes.txt", "hi")]))
            .await
            .unwrap();
    }

    let first = store
        .list_skills(Some(&format!("{base}/a")), 1)
        .await
        .unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].path, format!("{base}/b"));

    let got = store
        .get_skill(&format!("{base}/c"))
        .await
        .unwrap()
        .expect("exists");
    let names: Vec<&str> = got.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(names, vec!["SKILL.md", "notes.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn delete_then_create_replaces_all_files() {
    let store = store().await;
    let path = format!("it-replace-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &path);
    store
        .create_skill("test", &path, files(&path, &[("old.md", "old")]))
        .await
        .unwrap();
    store.delete_skill(&path).await.unwrap();
    store
        .create_skill("test", &path, files(&path, &[]))
        .await
        .unwrap();

    let got = store.get_skill(&path).await.unwrap().unwrap();
    assert_eq!(got.files.len(), 1);
    assert!(
        store
            .read_file(&format!("{path}/old.md"))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn write_checks_expected_digest_and_updates_frontmatter() {
    let store = store().await;
    let path = format!("it-write-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &path);
    store
        .create_skill("test", &path, files(&path, &[("notes.md", "v1")]))
        .await
        .unwrap();
    let before = store
        .read_file(&format!("{path}/notes.md"))
        .await
        .unwrap()
        .unwrap()
        .file
        .digest;

    // Stale digest is rejected and leaves the file alone.
    let stale = SkillFile::new("notes.md".into(), b"v2".to_vec());
    let err = store
        .write_file("test", &path, stale, Some("sha256:stale"))
        .await
        .unwrap_err();
    assert!(matches!(err, WriteError::Conflict { .. }), "{err:?}");
    let still = store
        .read_file(&format!("{path}/notes.md"))
        .await
        .unwrap()
        .unwrap()
        .file;
    assert_eq!(still.content, b"v1");

    // Matching digest succeeds.
    store
        .write_file(
            "test",
            &path,
            SkillFile::new("notes.md".into(), b"v2".to_vec()),
            Some(&before),
        )
        .await
        .unwrap();
    let after = store
        .read_file(&format!("{path}/notes.md"))
        .await
        .unwrap()
        .unwrap()
        .file;
    assert_eq!(after.content, b"v2");

    // Writing SKILL.md updates the stored description and frontmatter.
    let name = path.rsplit('/').next().unwrap();
    let md = format!("---\nname: {name}\ndescription: updated text\n---\nbody");
    let current = store
        .read_file(&format!("{path}/SKILL.md"))
        .await
        .unwrap()
        .unwrap()
        .file
        .digest;
    // An existing file must be written with its current digest, never without one.
    assert!(matches!(
        store
            .write_file(
                "test",
                &path,
                SkillFile::new("SKILL.md".into(), md.clone().into_bytes()),
                None,
            )
            .await,
        Err(WriteError::Conflict { .. })
    ));
    store
        .write_file(
            "test",
            &path,
            SkillFile::new("SKILL.md".into(), md.into_bytes()),
            Some(&current),
        )
        .await
        .unwrap();
    let summary = store.get_skill(&path).await.unwrap().unwrap();
    assert_eq!(summary.frontmatter["description"], "updated text");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn write_rejects_invalid_skill_md_nested_files_and_unknown_skills() {
    let store = store().await;
    let base = format!("it-reject-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    store
        .create_skill("test", &base, files(&base, &[]))
        .await
        .unwrap();
    let child = format!("{base}/child");
    store
        .create_skill("test", &child, files(&child, &[]))
        .await
        .unwrap();

    // Name must match the skill directory.
    let bad_name = SkillFile::new(
        "SKILL.md".into(),
        b"---\nname: other\ndescription: d\n---\n".to_vec(),
    );
    assert!(matches!(
        store.write_file("test", &base, bad_name, None).await,
        Err(WriteError::Invalid(_))
    ));

    // A nested SKILL.md's name must match its directory.
    let nested_bad = SkillFile::new(
        "sub/SKILL.md".into(),
        b"---\nname: other\ndescription: d\n---\n".to_vec(),
    );
    assert!(matches!(
        store.write_file("test", &base, nested_bad, None).await,
        Err(WriteError::Invalid(_))
    ));

    // A file inside an existing nested skill belongs to that skill.
    let inside = SkillFile::new("child/notes.md".into(), b"x".to_vec());
    store.write_file("test", &base, inside, None).await.unwrap();
    assert!(
        store
            .get_skill(&child)
            .await
            .unwrap()
            .unwrap()
            .files
            .iter()
            .any(|f| f.path == "notes.md")
    );
    assert!(
        store
            .get_skill(&base)
            .await
            .unwrap()
            .unwrap()
            .files
            .iter()
            .any(|f| f.path == "child/notes.md")
    );

    // SKILL.md cannot be deleted.
    assert!(matches!(
        store.delete_file("test", &base, "SKILL.md", None).await,
        Err(WriteError::Invalid(_))
    ));

    // Unknown skill.
    let orphan = SkillFile::new("a.md".into(), b"x".to_vec());
    assert!(matches!(
        store
            .write_file("test", &format!("{base}-missing"), orphan, None)
            .await,
        Err(WriteError::UnknownSkill(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn delete_removes_file_and_respects_digest() {
    let store = store().await;
    let path = format!("it-delete-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &path);
    store
        .create_skill("test", &path, files(&path, &[("tmp.md", "t")]))
        .await
        .unwrap();
    assert!(matches!(
        store
            .delete_file("test", &path, "tmp.md", Some("sha256:wrong"))
            .await,
        Err(WriteError::Conflict { .. })
    ));
    // Deleting an existing file without a digest is a conflict too.
    assert!(matches!(
        store.delete_file("test", &path, "tmp.md", None).await,
        Err(WriteError::Conflict { .. })
    ));
    let current = store
        .read_file(&format!("{path}/tmp.md"))
        .await
        .unwrap()
        .unwrap()
        .file
        .digest;
    store
        .delete_file("test", &path, "tmp.md", Some(&current))
        .await
        .unwrap();
    assert!(
        store
            .read_file(&format!("{path}/tmp.md"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        store
            .delete_file("test", &path, "tmp.md", Some(&current))
            .await,
        Err(WriteError::UnknownFile(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn create_and_delete_whole_skills() {
    let store = store().await;
    let path = format!("it-create-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &path);
    let md = format!(
        "---\nname: {}\ndescription: made by test\n---\n",
        path.rsplit('/').next().unwrap()
    );
    let skill_files = vec![SkillFile::new("SKILL.md".into(), md.into_bytes())];
    store
        .create_skill("test", &path, skill_files.clone())
        .await
        .unwrap();
    let got = store.get_skill(&path).await.unwrap().unwrap();
    assert_eq!(got.frontmatter["description"], "made by test");

    assert!(matches!(
        store.create_skill("test", &path, skill_files).await,
        Err(WriteError::AlreadyExists(_))
    ));
    assert!(matches!(
        store
            .create_skill(
                "test",
                &format!("{path}-x"),
                vec![SkillFile::new("notes.md".into(), b"x".to_vec())]
            )
            .await,
        Err(WriteError::Invalid(_))
    ));

    store.delete_skill(&path).await.unwrap();
    assert!(store.get_skill(&path).await.unwrap().is_none());
    assert!(matches!(
        store.delete_skill(&path).await,
        Err(WriteError::UnknownSkill(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn streamed_write_stores_content_under_a_fresh_key() {
    let blobs = Arc::new(MemoryBlobs::default());
    let store = PgSkillStore::connect(&test_url(), blobs.clone())
        .await
        .expect("connect");
    store.migrate().expect("migrate");
    let path = format!("it-stream-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &path);
    store
        .create_skill("test", &path, files(&path, &[]))
        .await
        .unwrap();

    let body: &[u8] = b"streamed";
    let stored = store
        .write_file_stream("test", &path, "notes.md", body, None)
        .await
        .unwrap();
    assert_eq!(stored.digest, skills_core::digest(b"streamed"));
    assert_eq!(stored.size, 8);

    let read = store
        .read_file(&format!("{path}/notes.md"))
        .await
        .unwrap()
        .unwrap()
        .file;
    assert_eq!(read.content, b"streamed");
    assert_eq!(read.digest, stored.digest);
    assert_eq!(read.mime_type, "text/markdown");

    // One object for SKILL.md and one for the streamed file, each under the content prefix.
    let (keys, _) = blobs.list_page(None).await.unwrap();
    assert_eq!(keys.len(), 2, "no staged copy is left behind");
    assert!(keys.iter().all(|b| b.key.starts_with("content/")));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn streamed_write_checks_expected_digest() {
    let store = store().await;
    let path = format!("it-stream-cas-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &path);
    store
        .create_skill("test", &path, files(&path, &[]))
        .await
        .unwrap();

    // A new file must be written without a digest.
    let err = store
        .write_file_stream("test", &path, "a.txt", &b"v1"[..], Some("sha256:stale"))
        .await
        .unwrap_err();
    assert!(matches!(err, WriteError::Conflict { .. }), "{err:?}");

    let first = store
        .write_file_stream("test", &path, "a.txt", &b"v1"[..], None)
        .await
        .unwrap();

    // Replacing needs the current digest.
    let err = store
        .write_file_stream("test", &path, "a.txt", &b"v2"[..], Some("sha256:stale"))
        .await
        .unwrap_err();
    assert!(matches!(err, WriteError::Conflict { .. }), "{err:?}");
    store
        .write_file_stream("test", &path, "a.txt", &b"v2"[..], Some(&first.digest))
        .await
        .unwrap();
    let read = store
        .read_file(&format!("{path}/a.txt"))
        .await
        .unwrap()
        .unwrap()
        .file;
    assert_eq!(read.content, b"v2");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn streamed_write_refuses_oversized_content_and_skill_md() {
    let store = store().await;
    let path = format!("it-stream-limit-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &path);
    store
        .create_skill("test", &path, files(&path, &[]))
        .await
        .unwrap();

    let too_big = vec![b'x'; (skills_core::MAX_BYTES_PER_SKILL + 1) as usize];
    let err = store
        .write_file_stream("test", &path, "big.bin", too_big.as_slice(), None)
        .await
        .unwrap_err();
    assert!(matches!(err, WriteError::Invalid(_)), "{err:?}");
    assert!(
        store
            .read_file(&format!("{path}/big.bin"))
            .await
            .unwrap()
            .is_none()
    );

    let err = store
        .write_file_stream("test", &path, "SKILL.md", &b"---\n"[..], None)
        .await
        .unwrap_err();
    assert!(matches!(err, WriteError::Invalid(_)), "{err:?}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn streamed_write_reports_a_client_that_disconnects() {
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, ReadBuf};

    /// Yields some bytes, then fails the way a dropped connection does.
    struct Dropped(usize);
    impl AsyncRead for Dropped {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            if self.0 == 0 {
                return Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "client went away",
                )));
            }
            let n = self.0.min(buf.remaining());
            buf.put_slice(&vec![b'a'; n]);
            self.0 -= n;
            Poll::Ready(Ok(()))
        }
    }

    let store = store().await;
    let path = format!("it-stream-drop-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &path);
    store
        .create_skill("test", &path, files(&path, &[]))
        .await
        .unwrap();

    let err = store
        .write_file_stream("test", &path, "partial.bin", Dropped(100_000), None)
        .await
        .unwrap_err();
    assert!(matches!(err, WriteError::UploadInterrupted), "{err:?}");
    assert!(
        store
            .read_file(&format!("{path}/partial.bin"))
            .await
            .unwrap()
            .is_none()
    );
}

fn test_url() -> String {
    std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set to run the Postgres integration tests")
}

// API keys.

/// Key names are unique per run, since the table is shared across runs.
fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn created_key_authenticates_with_its_scopes() {
    let store = common::connect(Arc::new(MemoryBlobs::default())).await;
    let name = unique("it-reader");

    let key = store
        .create_api_key(&name, &[Scope::Read], "test")
        .await
        .expect("create");
    assert!(key.starts_with("sk_"));

    let principal = store.authenticate(&key).await.expect("authenticate");
    assert_eq!(principal.name, name);
    assert_eq!(principal.scopes, [Scope::Read]);
    assert!(!principal.has(Scope::Write));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn unknown_and_malformed_keys_are_refused() {
    let store = common::connect(Arc::new(MemoryBlobs::default())).await;
    assert!(matches!(
        store.authenticate("sk_not_a_real_key").await,
        Err(AuthError::Unauthenticated)
    ));
    assert!(matches!(
        store.authenticate("Basic abc").await,
        Err(AuthError::Unauthenticated)
    ));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn revoked_key_is_refused_and_listed_as_revoked() {
    let store = common::connect(Arc::new(MemoryBlobs::default())).await;
    let name = unique("it-revoked");
    let key = store
        .create_api_key(&name, &[Scope::Read, Scope::Write], "test")
        .await
        .expect("create");

    assert!(store.revoke_api_key(&name).await.expect("revoke"));
    assert!(matches!(
        store.authenticate(&key).await,
        Err(AuthError::Unauthenticated)
    ));
    // Revoking again finds no active key.
    assert!(!store.revoke_api_key(&name).await.expect("revoke again"));

    let listed = store
        .list_api_keys()
        .await
        .expect("list")
        .into_iter()
        .find(|k| k.name == name)
        .expect("listed");
    assert!(listed.revoked);
    assert_eq!(listed.scopes, [Scope::Read, Scope::Write]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn duplicate_names_are_refused() {
    let store = common::connect(Arc::new(MemoryBlobs::default())).await;
    let name = unique("it-dup");
    store
        .create_api_key(&name, &[Scope::Read], "test")
        .await
        .expect("first");
    let err = store
        .create_api_key(&name, &[Scope::Read], "test")
        .await
        .expect_err("second must fail");
    assert!(err.to_string().contains("already exists"), "{err}");
}

// Browser sessions and sign-ins in progress.

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn session_round_trips_and_its_tokens_can_be_replaced() {
    let store = common::connect(Arc::new(MemoryBlobs::default())).await;
    let id = unique("it-session");
    store
        .create_session(
            &id,
            &NewSession {
                principal_name: "oidc:alice".into(),
                scopes: vec![Scope::Read],
                api_key_name: None,
                access_token: Some("access-1".into()),
                refresh_token: Some("refresh-1".into()),
                access_expires_at: Some(now() + 300),
                expires_at: now() + 3600,
            },
        )
        .await
        .expect("create");

    let row = store
        .find_session(&id)
        .await
        .expect("find")
        .expect("present");
    assert_eq!(row.principal_name, "oidc:alice");
    assert_eq!(row.scopes, [Scope::Read]);
    assert_eq!(row.refresh_token.as_deref(), Some("refresh-1"));

    store
        .update_session_tokens(
            &id,
            "access-2",
            None,
            now() + 600,
            &[Scope::Read, Scope::Write],
        )
        .await
        .expect("update");
    let row = store.find_session(&id).await.unwrap().unwrap();
    assert_eq!(row.access_token.as_deref(), Some("access-2"));
    // No new refresh token was issued, so the old one is kept.
    assert_eq!(row.refresh_token.as_deref(), Some("refresh-1"));
    assert_eq!(row.scopes, [Scope::Read, Scope::Write]);

    store.delete_session(&id).await.expect("delete");
    assert!(store.find_session(&id).await.unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn sign_in_request_is_single_use_and_expires() {
    let store = common::connect(Arc::new(MemoryBlobs::default())).await;
    let fresh = unique("state-fresh");
    store
        .create_login_request(
            &fresh,
            &LoginRequest {
                verifier: "v".into(),
                next: "/skills".into(),
            },
            now() + 600,
        )
        .await
        .expect("create");
    let taken = store.take_login_request(&fresh, now()).await.expect("take");
    assert_eq!(
        taken,
        Some(LoginRequest {
            verifier: "v".into(),
            next: "/skills".into()
        })
    );
    assert_eq!(store.take_login_request(&fresh, now()).await.unwrap(), None);

    let stale = unique("state-stale");
    store
        .create_login_request(
            &stale,
            &LoginRequest {
                verifier: "v".into(),
                next: "/".into(),
            },
            now() - 1,
        )
        .await
        .expect("create");
    assert_eq!(store.take_login_request(&stale, now()).await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn revoking_a_key_ends_the_sessions_made_from_it() {
    let store = common::connect(Arc::new(MemoryBlobs::default())).await;
    let name = unique("it-session-key");
    store
        .create_api_key(&name, &[Scope::Write], "test")
        .await
        .expect("create key");
    let id = unique("it-key-session");
    store
        .create_session(
            &id,
            &NewSession {
                principal_name: name.clone(),
                scopes: vec![Scope::Write],
                api_key_name: Some(name.clone()),
                access_token: None,
                refresh_token: None,
                access_expires_at: None,
                expires_at: now() + 3600,
            },
        )
        .await
        .expect("create session");
    assert!(store.find_session(&id).await.unwrap().is_some());

    assert!(store.revoke_api_key(&name).await.expect("revoke"));
    assert!(store.find_session(&id).await.unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn writes_record_who_created_and_last_changed_a_skill() {
    let store = common::connect(Arc::new(MemoryBlobs::default())).await;
    let name = unique("it-actors");
    let md = format!("---\nname: {name}\ndescription: d\n---\n");
    store
        .create_skill(
            "alice",
            &name,
            vec![SkillFile::new("SKILL.md".into(), md.into_bytes())],
        )
        .await
        .expect("create");
    let writers = store.skill_writers(&name).await.unwrap().expect("exists");
    assert_eq!(writers.created_by.as_deref(), Some("alice"));
    assert_eq!(writers.updated_by.as_deref(), Some("alice"));

    store
        .write_file(
            "bob",
            &name,
            SkillFile::new("notes.md".into(), b"x".to_vec()),
            None,
        )
        .await
        .expect("write");
    let writers = store.skill_writers(&name).await.unwrap().expect("exists");
    assert_eq!(writers.created_by.as_deref(), Some("alice"));
    assert_eq!(writers.updated_by.as_deref(), Some("bob"));

    store.delete_skill(&name).await.expect("cleanup");
    assert!(store.skill_writers(&name).await.unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn declarative_skill_is_read_only_until_opted_editable_and_survives_source_removal() {
    let store = store().await;
    let path = format!("it-managed-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &path);
    let declared = || DeclarativeSkill {
        path: path.clone(),
        files: files(&path, &[("notes.md", "source")]),
        editable: false,
    };

    store
        .reconcile_source("test:managed", vec![declared()])
        .await
        .unwrap();
    assert!(store.get_skill(&path).await.unwrap().unwrap().managed);
    assert!(matches!(
        store
            .write_file(
                "api",
                &path,
                SkillFile::new("notes.md".into(), b"api".to_vec()),
                Some(&skills_core::digest(b"source")),
            )
            .await,
        Err(WriteError::Managed(_))
    ));
    assert!(matches!(
        store.delete_skill(&path).await,
        Err(WriteError::Managed(_))
    ));

    let mut editable = declared();
    editable.editable = true;
    store
        .reconcile_source("test:managed", vec![editable])
        .await
        .unwrap();
    assert!(!store.get_skill(&path).await.unwrap().unwrap().managed);
    store
        .write_file(
            "api",
            &path,
            SkillFile::new("notes.md".into(), b"edited".to_vec()),
            Some(&skills_core::digest(b"source")),
        )
        .await
        .unwrap();

    store
        .reconcile_source("test:managed", vec![declared_editable(&path)])
        .await
        .unwrap();
    let edited = store.read_own_files(&path).await.unwrap().unwrap();
    assert_eq!(
        edited
            .iter()
            .find(|file| file.file.path == "notes.md")
            .unwrap()
            .file
            .content,
        b"edited"
    );

    store
        .reconcile_source("test:managed", Vec::new())
        .await
        .unwrap();
    let retained = store.get_skill(&path).await.unwrap().unwrap();
    assert!(!retained.managed);
    assert!(store.read_own_files(&path).await.unwrap().is_some());
}

fn declared_editable(path: &str) -> DeclarativeSkill {
    DeclarativeSkill {
        path: path.to_string(),
        files: files(path, &[("notes.md", "source")]),
        editable: true,
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn declarative_sources_reject_file_conflicts_and_delete_noneditable_skills() {
    let store = store().await;
    let path = format!("it-source-conflict-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &path);
    store
        .reconcile_source(
            "test:first",
            vec![DeclarativeSkill {
                path: path.clone(),
                files: files(&path, &[("notes.md", "first")]),
                editable: false,
            }],
        )
        .await
        .unwrap();
    let conflict = store
        .reconcile_source(
            "test:second",
            vec![DeclarativeSkill {
                path: path.clone(),
                files: files(&path, &[("notes.md", "different")]),
                editable: false,
            }],
        )
        .await;
    assert!(conflict.is_err());
    assert!(store.get_skill(&path).await.unwrap().unwrap().managed);
    store
        .reconcile_source("test:first", Vec::new())
        .await
        .unwrap();
    assert!(store.get_skill(&path).await.unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn removing_a_partial_source_removes_only_its_files() {
    let store = store().await;
    let path = format!("it-source-part-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &path);
    store
        .create_skill("api", &path, files(&path, &[("keep.md", "keep")]))
        .await
        .unwrap();
    store
        .reconcile_source(
            "test:partial",
            vec![DeclarativeSkill {
                path: path.clone(),
                files: vec![SkillFile::new("contribution.md".into(), b"remove".to_vec())],
                editable: false,
            }],
        )
        .await
        .unwrap();
    assert!(store.get_skill(&path).await.unwrap().unwrap().managed);

    store
        .reconcile_source("test:partial", Vec::new())
        .await
        .unwrap();
    let skill = store.get_skill(&path).await.unwrap().unwrap();
    assert!(!skill.managed);
    let files = store.read_own_files(&path).await.unwrap().unwrap();
    assert!(files.iter().any(|file| file.file.path == "keep.md"));
    assert!(!files.iter().any(|file| file.file.path == "contribution.md"));
}
