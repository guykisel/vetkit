//! Synthetic downstream graph rule. A renamed or removed task can break an unchanged caller.
use std::sync::Arc;

use anyhow::Result;
use camino::{Utf8Path, Utf8PathBuf};
use lintpile_core::{
    Diagnostic, FileContext, Linter, LintpileConfig, Location, RuleMetadata, Severity,
    WorkspaceContext,
};
use lintpile_engine::{Engine, RunOptions};
use lintpile_vcs::{ChangeScope, FsProvider, Manifest, Submission};

struct TaskReferences;

impl Linter for TaskReferences {
    fn name(&self) -> &'static str {
        "tasks"
    }
    fn rules(&self) -> Vec<RuleMetadata> {
        vec![]
    }
    fn check_file(&self, _: &FileContext, _: &LintpileConfig) -> Vec<Diagnostic> {
        vec![]
    }
    fn is_workspace_manifest(&self, path: &Utf8Path) -> bool {
        matches!(path.extension(), Some("cs" | "xml"))
    }
    fn check_workspace(&self, ctx: &WorkspaceContext, _: &LintpileConfig) -> Vec<Diagnostic> {
        let task = Utf8Path::new("Task.cs");
        let caller = Utf8Path::new("Build.xml");
        if !ctx.files.iter().any(|f| f.rel_path == caller)
            || !ctx.fs.read_bytes(caller).is_ok_and(|b| b == b"<Build/>")
            || ctx
                .fs
                .read_bytes(task)
                .is_ok_and(|b| b == b"class Build {}")
        {
            return vec![];
        }
        vec![Diagnostic::new(
            "tasks/missing",
            self.name(),
            Severity::Error,
            "missing Build task",
            Location::file(caller),
        )
        .with_related(Location::file(task), "task definition")]
    }
}

#[test]
fn proposed_changes_recheck_unchanged_callers_without_reading_the_checkout() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = Utf8PathBuf::try_from(dir.path().to_owned())?;
    let engine = Engine::new(vec![Box::new(TaskReferences)]);
    let provider = FsProvider::new(root.clone());
    let base = Manifest::from([
        ("Build.xml".into(), b"<Build/>".to_vec()),
        ("Task.cs".into(), b"class Build {}".to_vec()),
    ]);
    for replacement in [None, Some("class Other {}"), Some("class Build {}")] {
        let mut proposed = base.clone();
        proposed.remove(Utf8Path::new("Task.cs"));
        if let Some(value) = replacement {
            proposed.insert("Task.cs".into(), value.as_bytes().to_vec());
        }
        let input = Submission::from_manifests(&root, base.clone(), proposed)?;
        let options = RunOptions {
            change_scope: Some(ChangeScope::Staged),
            submission: Some(Arc::new(input)),
            ..RunOptions::default()
        };
        let result = engine.run(&root, &LintpileConfig::default(), &provider, &options)?;
        let paths: Vec<_> = result
            .diagnostics
            .iter()
            .map(|d| d.location.path.as_str())
            .collect();
        if replacement == Some("class Build {}") {
            assert_eq!(paths, Vec::<&str>::new());
        } else {
            assert_eq!(paths, ["Build.xml"]);
        }
    }
    assert_eq!(std::fs::read_dir(root)?.count(), 0);
    Ok(())
}

/// A second graph shares XML inputs with `TaskReferences`. A copied companion
/// must not trigger another graph unless the shared input itself changed.
struct Catalog;

impl Linter for Catalog {
    fn name(&self) -> &'static str {
        "catalog"
    }
    fn rules(&self) -> Vec<RuleMetadata> {
        vec![]
    }
    fn check_file(&self, _: &FileContext, _: &LintpileConfig) -> Vec<Diagnostic> {
        vec![]
    }
    fn is_workspace_manifest(&self, path: &Utf8Path) -> bool {
        matches!(path.extension(), Some("xml" | "json"))
    }
    fn needs_workspace_manifest(&self, path: &Utf8Path, cfg: &LintpileConfig) -> bool {
        cfg.targets.contains_key("catalog") && self.is_workspace_manifest(path)
    }
}

#[test]
fn snapshot_only_copies_companions_of_selected_graphs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = Utf8PathBuf::try_from(dir.path().to_owned())?;
    let engine = Engine::new(vec![Box::new(TaskReferences), Box::new(Catalog)]);
    let provider = FsProvider::new(root.clone());
    let base = Manifest::from([
        ("Build.xml".into(), b"<Build/>".to_vec()),
        ("Task.cs".into(), b"class Build {}".to_vec()),
        ("large.json".into(), vec![b' '; 524_416]),
        ("ignored.json".into(), b"{}".to_vec()),
        ("note.txt".into(), vec![0]),
    ]);
    let mut cfg = LintpileConfig::default();
    cfg.workspace.exclude = vec!["ignored.json".into()];
    for (changed, catalog, expected) in [
        ("Task.cs", true, vec!["Build.xml"]),
        ("Build.xml", true, vec!["Task.cs", "large.json"]),
        ("Build.xml", false, vec!["Task.cs"]),
        ("large.json", true, vec!["Build.xml"]),
        ("large.json", false, vec![]),
        ("ignored.json", true, vec![]),
    ] {
        cfg.targets.clear();
        if catalog {
            cfg.targets.insert("catalog".into(), "1".into());
        }
        let mut proposed = base.clone();
        proposed.remove(Utf8Path::new(changed));
        proposed.insert("note.txt".into(), vec![1]);
        let input = Submission::from_manifests(&root, base.clone(), proposed)?;
        let result = engine.run(
            &root,
            &cfg,
            &provider,
            &RunOptions {
                change_scope: Some(ChangeScope::Staged),
                submission: Some(Arc::new(input)),
                ..Default::default()
            },
        )?;
        let snapshot = result.snapshot.unwrap();
        assert_eq!(snapshot.paths, ["note.txt"]);
        assert_eq!(std::fs::read(snapshot.root.join("note.txt"))?, [1]);
        for (path, bytes) in &base {
            if path == "note.txt" {
                continue;
            }
            let file = snapshot.root.join(path);
            assert_eq!(
                file.exists(),
                expected.contains(&path.as_str()),
                "deleted {changed}, checking {path}"
            );
            if file.exists() {
                assert_eq!(file.metadata()?.len(), bytes.len() as u64);
            }
        }
    }
    Ok(())
}
