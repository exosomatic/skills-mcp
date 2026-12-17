//! `skills-mcp sync`: makes the store match a directory of skills, such as a volume projected from
//! ConfigMaps. The directory is authoritative. Each directory holding a `SKILL.md` is a skill, and
//! its path is the directory's path under the prefix. Sync creates and updates those skills, and
//! with `--prune` it deletes skills under the prefix that the directory no longer holds.
//!
//! It works through the store traits, so the write rules are the API's: every file goes through
//! `check_write` and the store's transactional methods.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use skills_core::path::validate_segments;
use skills_core::{
    BoxError, DeclarativeSkill, SKILL_FILE, SkillFile, SkillReconciler, SkillSource, check_write,
};

/// Skills read per page when listing the store.
const PAGE: usize = 500;

/// Every regular file under `root` as its `/`-separated path and content, sorted by path. Symlinks
/// are followed, since ConfigMap volumes hold their files as symlinks. Entries whose names start
/// with `..`, such as the kubelet's `..data` directory, are skipped.
pub(crate) fn read_dir(root: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut files = Vec::new();
    collect(root, root, &mut files).map_err(|e| format!("reading {}: {e}", root.display()))?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let name = file_name
            .to_str()
            .ok_or_else(|| invalid(format!("{file_name:?} is not UTF-8")))?;
        if name.starts_with("..") {
            continue;
        }
        let path = entry.path();
        let meta = std::fs::metadata(&path)?;
        if meta.is_dir() {
            collect(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| invalid(e.to_string()))?;
            let rel = rel
                .to_str()
                .ok_or_else(|| invalid(format!("{rel:?} is not UTF-8")))?;
            out.push((rel.to_string(), std::fs::read(&path)?));
        }
    }
    Ok(())
}

fn invalid(message: String) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}

/// The skills the files describe: each skill's store path, and its own files. A skill's own files
/// leave out those of skills nested below it, which are skills of their own. Every file is checked
/// here, before anything is written, so a bad skill fails the whole run.
pub(crate) fn plan(
    prefix: &str,
    files: &[(String, Vec<u8>)],
) -> Result<BTreeMap<String, Vec<SkillFile>>, String> {
    if !prefix.is_empty() {
        validate_segments(prefix).map_err(|e| format!("SYNC_PREFIX: {e}"))?;
    }
    let dirs: BTreeSet<String> = files
        .iter()
        .filter_map(|(path, _)| skill_dir(path))
        .map(str::to_string)
        .collect();

    let mut skills: BTreeMap<String, Vec<SkillFile>> = BTreeMap::new();
    for (path, content) in files {
        let Some(dir) = owner_of(path, &dirs) else {
            return Err(format!(
                "{path} is not inside a skill: put a {SKILL_FILE} in its directory or in a parent"
            ));
        };
        let skill_path = join(prefix, dir);
        if skill_path.is_empty() {
            return Err(format!(
                "{SKILL_FILE} at the top of the directory needs a prefix (SYNC_PREFIX)"
            ));
        }
        let own = if dir.is_empty() {
            path.as_str()
        } else {
            &path[dir.len() + 1..]
        };
        check_write(&skill_path, own, content).map_err(|e| format!("{path}: {e}"))?;
        skills
            .entry(skill_path)
            .or_default()
            .push(SkillFile::new(own.to_string(), content.clone()));
    }
    for files in skills.values_mut() {
        files.sort_by(|a, b| a.path.cmp(&b.path));
    }
    Ok(skills)
}

/// The directory of a `SKILL.md` path: `""` for one at the top, `None` for any other file.
fn skill_dir(path: &str) -> Option<&str> {
    match path.strip_suffix(SKILL_FILE)? {
        "" => Some(""),
        dir => dir.strip_suffix('/'),
    }
}

/// The deepest directory above `path` that holds a `SKILL.md`. `""` is the top of the directory.
fn owner_of<'a>(path: &'a str, dirs: &BTreeSet<String>) -> Option<&'a str> {
    let mut dir = parent_of(path);
    loop {
        if dirs.contains(dir) {
            return Some(dir);
        }
        if dir.is_empty() {
            return None;
        }
        dir = parent_of(dir);
    }
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// The store path of a directory under the prefix.
fn join(prefix: &str, dir: &str) -> String {
    match (prefix.is_empty(), dir.is_empty()) {
        (true, _) => dir.to_string(),
        (false, true) => prefix.to_string(),
        (false, false) => format!("{prefix}/{dir}"),
    }
}

fn in_scope(path: &str, prefix: &str) -> bool {
    prefix.is_empty() || path == prefix || path.starts_with(&format!("{prefix}/"))
}

/// The stored skills under the prefix that the directory does not hold, parents first. A skill
/// nested under another one that is also removed is left out, since deleting its parent deletes it.
pub(crate) fn prune_targets(
    stored: &[String],
    desired: &BTreeMap<String, Vec<SkillFile>>,
    prefix: &str,
) -> Vec<String> {
    let mut missing: Vec<&String> = stored
        .iter()
        .filter(|path| in_scope(path, prefix) && !desired.contains_key(path.as_str()))
        .collect();
    missing.sort();
    let mut removed: Vec<String> = Vec::new();
    for path in missing {
        let covered = removed
            .iter()
            .any(|ancestor| path.starts_with(&format!("{ancestor}/")));
        if !covered {
            removed.push(path.clone());
        }
    }
    removed
}

/// What a sync run changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    pub created: usize,
    pub written: usize,
    pub removed_files: usize,
    pub deleted_skills: usize,
    pub unchanged: usize,
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "created {} skill(s), wrote {} file(s), removed {} file(s), deleted {} skill(s), \
             {} skill(s) unchanged",
            self.created, self.written, self.removed_files, self.deleted_skills, self.unchanged
        )
    }
}

/// Makes the store match `desired`. Pruning runs first, because deleting a skill also deletes the
/// skills nested below it, and those may be in `desired`. Each skill is then reconciled in path
/// order, so a parent drops the files it held in a directory before a skill nested there is created.
pub(crate) async fn apply<S>(
    store: &S,
    desired: &BTreeMap<String, Vec<SkillFile>>,
    prefix: &str,
    prune: bool,
) -> Result<Summary, BoxError>
where
    S: SkillSource + SkillReconciler,
{
    let mut summary = Summary::default();
    if prune {
        if desired.is_empty() {
            return Err(
                "refusing to prune: the directory holds no skills, so its mount may be empty"
                    .into(),
            );
        }
        let stored = list_all(store).await?;
        for path in prune_targets(&stored, desired, prefix) {
            store
                .reconcile_source(&source_id(prefix, &path), Vec::new())
                .await
                .map_err(|e| format!("deleting {path}: {e}"))?;
            if store
                .get_skill(&path)
                .await
                .map_err(|e| format!("checking {path}: {e}"))?
                .is_none()
            {
                summary.deleted_skills += 1;
            }
        }
    }

    for (path, files) in desired {
        let stored = store
            .read_own_files(path)
            .await
            .map_err(|e| format!("reading {path}: {e}"))?;
        let Some(stored) = stored else {
            store
                .reconcile_source(
                    &source_id(prefix, path),
                    vec![DeclarativeSkill {
                        path: path.clone(),
                        files: files.clone(),
                        editable: false,
                    }],
                )
                .await
                .map_err(|e| format!("creating {path}: {e}"))?;
            summary.created += 1;
            continue;
        };
        let stored: BTreeMap<String, String> = stored
            .into_iter()
            .map(|f| (f.file.path, f.file.digest))
            .collect();
        let written = files
            .iter()
            .filter(|file| stored.get(&file.path) != Some(&file.digest))
            .count();
        let removed = stored
            .keys()
            .filter(|file| !files.iter().any(|desired| &desired.path == *file))
            .count();
        store
            .reconcile_source(
                &source_id(prefix, path),
                vec![DeclarativeSkill {
                    path: path.clone(),
                    files: files.clone(),
                    editable: false,
                }],
            )
            .await
            .map_err(|e| format!("reconciling {path}: {e}"))?;
        summary.written += written;
        summary.removed_files += removed;
        let changed = written > 0 || removed > 0;
        if !changed {
            summary.unchanged += 1;
        }
    }
    Ok(summary)
}

fn source_id(prefix: &str, path: &str) -> String {
    format!(
        "filesystem:{}",
        skills_core::digest(format!("{prefix}\0{path}").as_bytes())
    )
}

async fn list_all<S: SkillSource>(store: &S) -> Result<Vec<String>, BoxError> {
    let mut paths = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let page = store.list_skills(after.as_deref(), PAGE).await?;
        let Some(last) = page.last() else {
            break;
        };
        after = Some(last.path.clone());
        let done = page.len() < PAGE;
        paths.extend(page.into_iter().map(|skill| skill.path));
        if done {
            break;
        }
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use skills_core::SkillWriter;
    use skills_store::PgSkillStore;
    use skills_store::blob::MemoryBlobs;

    use super::*;

    fn skill_md(name: &str) -> Vec<u8> {
        format!("---\nname: {name}\ndescription: {name} skill\n---\n").into_bytes()
    }

    fn file(path: &str, content: &[u8]) -> (String, Vec<u8>) {
        (path.to_string(), content.to_vec())
    }

    fn paths(desired: &BTreeMap<String, Vec<SkillFile>>) -> Vec<(String, Vec<String>)> {
        desired
            .iter()
            .map(|(skill, files)| {
                (
                    skill.clone(),
                    files.iter().map(|f| f.path.clone()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn nested_skill_gets_its_own_files() {
        let files = vec![
            file("acme/SKILL.md", &skill_md("acme")),
            file("acme/notes.md", b"notes"),
            file("acme/refunds/SKILL.md", &skill_md("refunds")),
            file("acme/refunds/policy.md", b"policy"),
        ];
        let desired = plan("", &files).unwrap();
        assert_eq!(
            paths(&desired),
            [
                (
                    "acme".to_string(),
                    vec!["SKILL.md".to_string(), "notes.md".to_string()]
                ),
                (
                    "acme/refunds".to_string(),
                    vec!["SKILL.md".to_string(), "policy.md".to_string()]
                ),
            ]
        );
    }

    #[test]
    fn prefix_is_joined_to_every_skill_path() {
        let files = vec![
            file("acme/SKILL.md", &skill_md("acme")),
            file("acme/refunds/SKILL.md", &skill_md("refunds")),
        ];
        let desired = plan("team", &files).unwrap();
        assert_eq!(
            desired.keys().map(String::as_str).collect::<Vec<_>>(),
            ["team/acme", "team/acme/refunds"]
        );
    }

    #[test]
    fn file_outside_any_skill_is_an_error() {
        let files = vec![file("README.md", b"hi")];
        let err = plan("", &files).unwrap_err();
        assert!(err.contains("README.md is not inside a skill"), "{err}");
    }

    #[test]
    fn skill_at_top_needs_a_prefix() {
        // Under the prefix `team`, the top skill is `team`, so its name must be `team`.
        let files = vec![file("SKILL.md", &skill_md("team"))];
        assert!(plan("", &files).unwrap_err().contains("needs a prefix"));
        assert!(plan("team", &files).is_ok());
    }

    #[test]
    fn bad_skill_file_names_the_file() {
        let files = vec![file("acme/SKILL.md", &skill_md("other"))];
        let err = plan("", &files).unwrap_err();
        assert!(err.starts_with("acme/SKILL.md:"), "{err}");
    }

    #[test]
    fn prune_skips_skills_under_a_removed_skill() {
        let stored: Vec<String> = ["team/a", "team/a/b", "team/c", "other"]
            .map(String::from)
            .to_vec();
        let mut desired = BTreeMap::new();
        desired.insert("team/c".to_string(), Vec::new());
        assert_eq!(prune_targets(&stored, &desired, "team"), ["team/a"]);
    }

    #[test]
    fn read_dir_skips_kubelet_entries_and_reads_skill_files() {
        let root = std::env::temp_dir().join(format!("skills-sync-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("..data")).unwrap();
        std::fs::write(root.join("..data/SKILL.md"), b"hidden").unwrap();
        std::fs::create_dir_all(root.join("acme")).unwrap();
        std::fs::write(root.join("acme/SKILL.md"), b"visible").unwrap();
        let files = read_dir(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(files, [file("acme/SKILL.md", b"visible")]);
    }

    /// Skill files for `billing`, with a nested `refunds` skill. `policy` is the nested file's body.
    fn tree(policy: &str, nested: bool) -> Vec<(String, Vec<u8>)> {
        let mut files = vec![
            file("billing/SKILL.md", &skill_md("billing")),
            file("billing/notes.md", b"notes"),
        ];
        if nested {
            files.push(file("billing/refunds/SKILL.md", &skill_md("refunds")));
            files.push(file("billing/refunds/policy.md", policy.as_bytes()));
        }
        files
    }

    async fn store() -> PgSkillStore {
        let url = std::env::var("TEST_DATABASE_URL")
            .expect("TEST_DATABASE_URL must be set to run the Postgres integration tests");
        let store = PgSkillStore::connect(&url, Arc::new(MemoryBlobs::default()))
            .await
            .expect("connect");
        store.migrate().expect("migrate");
        store
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs Postgres; run with `just test-integration`"]
    async fn sync_creates_updates_and_prunes() {
        let store = store().await;
        let prefix = format!("it-sync-{}", std::process::id());
        // The tree's top skill is `{prefix}/billing`; deleting it removes its nested skill too.
        let top = format!("{prefix}/billing");
        let _ = store.delete_skill(&top).await;

        let desired = plan(&prefix, &tree("v1", true)).unwrap();
        let summary = apply(&store, &desired, &prefix, true).await.unwrap();
        assert_eq!(summary.created, 2);

        // Running again with the same files changes nothing.
        let summary = apply(&store, &desired, &prefix, true).await.unwrap();
        assert_eq!(summary.unchanged, 2);
        assert_eq!(summary.written + summary.created, 0);

        let desired = plan(&prefix, &tree("v2", true)).unwrap();
        let summary = apply(&store, &desired, &prefix, true).await.unwrap();
        assert_eq!(summary.written, 1);
        assert_eq!(summary.unchanged, 1);

        // Dropping the nested skill removes it; its parent stays.
        let desired = plan(&prefix, &tree("", false)).unwrap();
        let summary = apply(&store, &desired, &prefix, true).await.unwrap();
        assert_eq!(summary.deleted_skills, 1);
        let nested = format!("{prefix}/billing/refunds");
        assert!(store.get_skill(&nested).await.unwrap().is_none());
        assert!(
            store
                .get_skill(&format!("{prefix}/billing"))
                .await
                .unwrap()
                .is_some()
        );

        // An empty directory must not prune the store.
        let empty = BTreeMap::new();
        assert!(apply(&store, &empty, &prefix, true).await.is_err());

        let _ = store.delete_skill(&top).await;
    }
}
