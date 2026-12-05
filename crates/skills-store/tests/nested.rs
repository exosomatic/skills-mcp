//! Integration tests for nested skills: a `SKILL.md` below a skill's root defines a skill of its
//! own, and the enclosing skill's resources include the nested skill's files. Like the other
//! Postgres tests, these are `#[ignore]`d and run with `just test-integration`.

use skills_core::{SkillFile, SkillSource, SkillSummary, SkillWriter, WriteError};
use std::sync::Arc;

use skills_store::PgSkillStore;
use skills_store::blob::MemoryBlobs;

mod common;
use common::Cleanup;

async fn store() -> PgSkillStore {
    common::connect(Arc::new(MemoryBlobs::default())).await
}

/// A `SKILL.md` at `path` whose name is the directory name of `path`'s parent.
fn skill_md(path: &str) -> SkillFile {
    let name = path
        .rsplit('/')
        .nth(1)
        .unwrap_or_else(|| path.rsplit('/').next().unwrap());
    let md = format!("---\nname: {name}\ndescription: {name} skill\n---\n");
    SkillFile::new(path.into(), md.into_bytes())
}

fn text(path: &str, content: &str) -> SkillFile {
    SkillFile::new(path.into(), content.as_bytes().to_vec())
}

/// Files for a skill rooted at `path`: its root `SKILL.md` plus `extra`.
fn root_files(path: &str, extra: Vec<SkillFile>) -> Vec<SkillFile> {
    let name = path.rsplit('/').next().unwrap();
    let mut out = vec![SkillFile::new(
        "SKILL.md".into(),
        format!("---\nname: {name}\ndescription: {name} skill\n---\n").into_bytes(),
    )];
    out.extend(extra);
    out
}

async fn paths(store: &PgSkillStore, skill: &str) -> Vec<String> {
    store
        .get_skill(skill)
        .await
        .unwrap()
        .unwrap_or_else(|| panic!("skill {skill} should exist"))
        .files
        .into_iter()
        .map(|f| f.path)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn create_splits_nested_skill_and_lists_its_files_in_the_parent() {
    let store = store().await;
    let base = format!("it-nested-create-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let child = format!("{base}/refunds");
    store
        .create_skill(
            "test",
            &base,
            root_files(
                &base,
                vec![
                    skill_md("refunds/SKILL.md"),
                    text("refunds/references/policy.md", "policy"),
                ],
            ),
        )
        .await
        .unwrap();

    // The nested skill is its own entry, holding its own files.
    let mut child_paths = paths(&store, &child).await;
    child_paths.sort();
    assert_eq!(child_paths, ["SKILL.md", "references/policy.md"]);

    // The enclosing skill's resources include the nested skill's files.
    let mut parent_paths = paths(&store, &base).await;
    parent_paths.sort();
    assert_eq!(
        parent_paths,
        [
            "SKILL.md",
            "refunds/SKILL.md",
            "refunds/references/policy.md"
        ]
    );

    // Reads resolve to the nested skill, whichever way the URI is addressed.
    let hit = store
        .read_file(&format!("{base}/refunds/references/policy.md"))
        .await
        .unwrap()
        .expect("found");
    assert_eq!(hit.skill_path, child);
    assert_eq!(hit.file.path, "references/policy.md");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn writes_under_a_nested_skill_go_to_that_skill() {
    let store = store().await;
    let base = format!("it-nested-route-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let child = format!("{base}/refunds");
    store
        .create_skill(
            "test",
            &base,
            root_files(&base, vec![skill_md("refunds/SKILL.md")]),
        )
        .await
        .unwrap();

    store
        .write_file(
            "test",
            &base,
            text("refunds/references/policy.md", "updated"),
            None,
        )
        .await
        .unwrap();

    let hit = store
        .read_file(&format!("{child}/references/policy.md"))
        .await
        .unwrap()
        .expect("found");
    assert_eq!(hit.file.content, b"updated");
    assert!(
        paths(&store, &base)
            .await
            .contains(&"refunds/references/policy.md".to_string())
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn writing_a_nested_skill_md_creates_the_skill() {
    let store = store().await;
    let base = format!("it-nested-write-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let child = format!("{base}/tools");
    store
        .create_skill("test", &base, root_files(&base, vec![]))
        .await
        .unwrap();

    store
        .write_file("test", &base, skill_md("tools/SKILL.md"), None)
        .await
        .unwrap();

    assert!(store.get_skill(&child).await.unwrap().is_some());
    assert!(
        paths(&store, &base)
            .await
            .contains(&"tools/SKILL.md".to_string())
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn nested_skill_is_refused_over_existing_files_in_its_directory() {
    let store = store().await;
    let base = format!("it-nested-clash-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    store
        .create_skill(
            "test",
            &base,
            root_files(&base, vec![text("tools/notes.md", "mine")]),
        )
        .await
        .unwrap();

    assert!(matches!(
        store
            .write_file("test", &base, skill_md("tools/SKILL.md"), None)
            .await,
        Err(WriteError::Invalid(_))
    ));
    // Creating the nested skill directly is refused for the same reason.
    assert!(matches!(
        store
            .create_skill(
                "test",
                &format!("{base}/tools"),
                root_files(&format!("{base}/tools"), vec![])
            )
            .await,
        Err(WriteError::Invalid(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn nested_skill_md_cannot_be_deleted_through_either_skill() {
    let store = store().await;
    let base = format!("it-nested-delete-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let child = format!("{base}/refunds");
    store
        .create_skill(
            "test",
            &base,
            root_files(&base, vec![skill_md("refunds/SKILL.md")]),
        )
        .await
        .unwrap();

    assert!(matches!(
        store
            .delete_file("test", &base, "refunds/SKILL.md", None)
            .await,
        Err(WriteError::Invalid(_))
    ));
    assert!(matches!(
        store.delete_file("test", &child, "SKILL.md", None).await,
        Err(WriteError::Invalid(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn deleting_a_nested_skill_removes_its_files_from_the_parent() {
    let store = store().await;
    let base = format!("it-nested-drop-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let child = format!("{base}/refunds");
    store
        .create_skill(
            "test",
            &base,
            root_files(
                &base,
                vec![skill_md("refunds/SKILL.md"), text("keep.md", "k")],
            ),
        )
        .await
        .unwrap();

    store.delete_skill(&child).await.unwrap();

    let parent = paths(&store, &base).await;
    assert!(!parent.iter().any(|p| p.starts_with("refunds/")));
    assert!(parent.contains(&"keep.md".to_string()));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn skills_nest_to_any_depth() {
    let store = store().await;
    let base = format!("it-nested-depth-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let mid = format!("{base}/a");
    let deep = format!("{mid}/b");
    store
        .create_skill(
            "test",
            &base,
            root_files(
                &base,
                vec![skill_md("a/SKILL.md"), skill_md("a/b/SKILL.md")],
            ),
        )
        .await
        .unwrap();

    assert!(
        paths(&store, &mid)
            .await
            .contains(&"b/SKILL.md".to_string())
    );
    assert!(
        paths(&store, &base)
            .await
            .contains(&"a/b/SKILL.md".to_string())
    );
    assert!(store.get_skill(&deep).await.unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn limits_count_files_of_nested_skills() {
    let store = store().await;
    let base = format!("it-nested-limit-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let mut extra: Vec<SkillFile> = (0..300).map(|i| text(&format!("f{i}.md"), "x")).collect();
    extra.push(skill_md("n/SKILL.md"));
    extra.extend((0..250).map(|i| text(&format!("n/g{i}.md"), "x")));

    // 300 + 250 + 2 root and nested SKILL.md files is over the 512-file limit for the root.
    let result = store
        .create_skill("test", &base, root_files(&base, extra))
        .await;
    assert!(matches!(result, Err(WriteError::Invalid(_))));
    assert!(store.get_skill(&base).await.unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Postgres; run with `just test-integration`"]
async fn list_page_gives_each_skill_its_own_manifest() {
    let store = store().await;
    let base = format!("it-page-{}", std::process::id());
    let _cleanup = Cleanup::new(&store, &base);
    let child = format!("{base}/child");
    let sibling = format!("{base}/sibling");
    store
        .create_skill(
            "test",
            &base,
            root_files(&base, vec![text("parent.md", "p")]),
        )
        .await
        .unwrap();
    store
        .create_skill("test", &child, root_files(&child, vec![text("c.md", "c")]))
        .await
        .unwrap();
    store
        .create_skill(
            "test",
            &sibling,
            root_files(&sibling, vec![text("s.md", "s")]),
        )
        .await
        .unwrap();

    // One query covers the whole page, so every skill must see only its own tree.
    let page = store
        .list_skills(Some(&format!("{base}/")), 100)
        .await
        .unwrap();
    let by_path = |p: &str| {
        page.iter()
            .find(|s| s.path == p)
            .unwrap_or_else(|| panic!("{p} is on the page"))
    };
    let names =
        |s: &SkillSummary| -> Vec<String> { s.files.iter().map(|f| f.path.clone()).collect() };
    assert_eq!(
        names(by_path(&child)),
        vec!["SKILL.md".to_string(), "c.md".to_string()]
    );
    assert_eq!(
        names(by_path(&sibling)),
        vec!["SKILL.md".to_string(), "s.md".to_string()]
    );
    let parent = store.get_skill(&base).await.unwrap().unwrap();
    assert!(parent.files.iter().any(|f| f.path == "parent.md"));
    assert!(
        !parent.files.iter().any(|f| f.path == "c.md"),
        "child files stay in the child"
    );
}
