mod submission;
pub use submission::{Change, Manifest, Snapshot, StagedSource, Submission};

use std::collections::BTreeSet;
use std::env;
use std::process::Command;

use anyhow::{bail, Context, Result};
use camino::{Utf8Path, Utf8PathBuf};
use lintpile_core::VcsSetting;
use tracing::debug;

/// Scope for querying modified files from a VCS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeScope {
    /// Working tree changes (modified, added, untracked/reconciled).
    WorkingTree,
    /// Staged / pending-submit changes (e.g. git index or pending CL).
    Staged,
    /// Changes relative to a base ref / revision / changelist.
    SinceRef(String),
    /// Current local files opened in one pending Perforce changelist.
    PendingChangelist(String),
}

/// Pluggable VCS interface supporting Git, Perforce, Epic's Lore, and arbitrary filesystems.
pub trait VcsProvider: Send + Sync {
    fn kind(&self) -> VcsSetting;
    fn root(&self) -> &Utf8Path;

    fn staged_source(&self) -> StagedSource {
        StagedSource::Unsupported
    }

    fn submission(&self) -> Result<Submission> {
        bail!(
            "exact proposed submission unavailable for {:?}",
            self.kind()
        )
    }

    /// Returns workspace-relative paths of files changed in `scope`.
    fn changed_files(&self, scope: &ChangeScope) -> Result<Vec<Utf8PathBuf>>;

    /// Prepares a file for writing prior to applying autofixes.
    /// For Perforce and Lore, this checks out read-only files (`p4 edit` / `lore edit`).
    fn prepare_for_edit(&self, _abs_path: &Utf8Path) -> Result<()> {
        Ok(())
    }
}

/// Detects or instantiates the configured VCS provider rooted at or above `start_dir`.
pub fn detect_provider(start_dir: &Utf8Path, setting: VcsSetting) -> Result<Box<dyn VcsProvider>> {
    match setting {
        VcsSetting::None => Ok(Box::new(FsProvider::new(start_dir.to_path_buf()))),
        VcsSetting::Git => {
            let root =
                find_upward(start_dir, ".git", false).unwrap_or_else(|| start_dir.to_path_buf());
            Ok(Box::new(GitProvider::new(root)))
        }
        VcsSetting::Perforce => {
            let root = find_perforce_root(start_dir).unwrap_or_else(|| start_dir.to_path_buf());
            Ok(Box::new(PerforceProvider::new(root)))
        }
        VcsSetting::Lore => {
            let root =
                find_upward(start_dir, ".lore", false).unwrap_or_else(|| start_dir.to_path_buf());
            Ok(Box::new(LoreProvider::new(root)))
        }
        VcsSetting::Auto => Ok(auto_detect_provider(start_dir)),
    }
}

fn find_perforce_root(start_dir: &Utf8Path) -> Option<Utf8PathBuf> {
    let custom = env::var("P4CONFIG")
        .ok()
        .filter(|name| Utf8Path::new(name).file_name() == Some(name.as_str()));
    start_dir
        .ancestors()
        .find(|dir| {
            custom
                .iter()
                .map(String::as_str)
                .chain([".p4config", "p4config.txt"])
                .any(|name| dir.join(name).is_file())
        })
        .map(Utf8Path::to_path_buf)
}

fn auto_detect_provider(start_dir: &Utf8Path) -> Box<dyn VcsProvider> {
    let p4 = find_perforce_root(start_dir);
    for dir in start_dir.ancestors() {
        if dir.join(".lore").exists() {
            return Box::new(LoreProvider::new(dir.to_path_buf()));
        }
        if dir.join(".git").exists() {
            return Box::new(GitProvider::new(dir.to_path_buf()));
        }
        if p4.as_deref() == Some(dir) {
            return Box::new(PerforceProvider::new(dir.to_path_buf()));
        }
    }
    if env::var_os("P4CLIENT").is_some_and(|name| !name.is_empty()) {
        return Box::new(PerforceProvider::new(start_dir.to_path_buf()));
    }
    Box::new(FsProvider::new(start_dir.to_path_buf()))
}

fn find_upward(start: &Utf8Path, marker: &str, must_be_file: bool) -> Option<Utf8PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        let candidate = dir.join(marker);
        let hit = if must_be_file {
            candidate.is_file()
        } else {
            candidate.exists()
        };
        if hit {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

fn run_vcs_cmd(bin: &str, root: &Utf8Path, args: &[&str]) -> Result<String> {
    let output = Command::new(bin)
        .current_dir(root.as_std_path())
        .args(args)
        .output()
        .with_context(|| format!("failed to execute `{bin} {}`", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("`{bin} {}` failed: {}", args.join(" "), stderr.trim());
    }
    String::from_utf8(output.stdout).context("VCS returned non-UTF-8 paths")
}

/// Plain filesystem fallback when running outside any VCS.
#[derive(Debug, Clone)]
pub struct FsProvider {
    root: Utf8PathBuf,
}

impl FsProvider {
    pub fn new(root: Utf8PathBuf) -> Self {
        Self { root }
    }
}

impl VcsProvider for FsProvider {
    fn kind(&self) -> VcsSetting {
        VcsSetting::None
    }

    fn root(&self) -> &Utf8Path {
        &self.root
    }

    fn changed_files(&self, _scope: &ChangeScope) -> Result<Vec<Utf8PathBuf>> {
        bail!("--changed/--staged/--since/--changelist require a VCS (git, perforce, or lore); none detected")
    }
}

/// Git VCS provider.
#[derive(Debug, Clone)]
pub struct GitProvider {
    root: Utf8PathBuf,
}

impl GitProvider {
    pub fn new(root: Utf8PathBuf) -> Self {
        Self { root }
    }
}

impl VcsProvider for GitProvider {
    fn staged_source(&self) -> StagedSource {
        StagedSource::Exact
    }

    fn submission(&self) -> Result<Submission> {
        Submission::git(&self.root)
    }

    fn kind(&self) -> VcsSetting {
        VcsSetting::Git
    }

    fn root(&self) -> &Utf8Path {
        &self.root
    }

    fn changed_files(&self, scope: &ChangeScope) -> Result<Vec<Utf8PathBuf>> {
        let mut files = BTreeSet::new();
        let mut collect = |args: &[&str]| -> Result<()> {
            let raw = run_vcs_cmd("git", &self.root, args)?;
            files.extend(raw.split_terminator('\0').map(Utf8PathBuf::from));
            Ok(())
        };
        match scope {
            ChangeScope::PendingChangelist(_) => bail!("--changelist requires Perforce"),
            ChangeScope::WorkingTree => {
                collect(&["diff", "--name-only", "-z", "--diff-filter=ACMR"])?;
                collect(&[
                    "diff",
                    "--cached",
                    "--name-only",
                    "-z",
                    "--diff-filter=ACMR",
                ])?;
                collect(&["ls-files", "--others", "--exclude-standard", "-z"])?;
            }
            ChangeScope::Staged => collect(&[
                "diff",
                "--cached",
                "--ignore-submodules=none",
                "--name-only",
                "-z",
                "--diff-filter=ACMR",
            ])?,
            ChangeScope::SinceRef(base) => collect(&[
                "diff",
                "--name-only",
                "-z",
                "--diff-filter=ACMR",
                "--end-of-options",
                &format!("{base}...HEAD"),
                "--",
            ])?,
        }
        Ok(files.into_iter().collect())
    }
}

fn copy_index_blob(
    git_root: &Utf8Path,
    root: &Utf8Path,
    path: &Utf8Path,
    mode: &str,
    oid: &str,
) -> Result<()> {
    anyhow::ensure!(
        matches!(mode, "100644" | "100755"),
        "unsupported staged file mode {mode} for {path}"
    );
    let dest = root.join(path);
    let output = std::fs::File::create_new(&dest)?;
    let status = Command::new("git")
        .current_dir(git_root)
        .args(["cat-file", "blob", oid])
        .stdout(output)
        .status()?;
    anyhow::ensure!(status.success(), "could not read staged blob for {path}");
    #[cfg(unix)]
    if mode == "100755" {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Perforce (Helix Core / `p4`) VCS provider.
#[derive(Debug, Clone)]
pub struct PerforceProvider {
    root: Utf8PathBuf,
}

impl PerforceProvider {
    pub fn new(root: Utf8PathBuf) -> Self {
        Self { root }
    }
}

impl VcsProvider for PerforceProvider {
    fn staged_source(&self) -> StagedSource {
        StagedSource::LocalPaths
    }

    fn kind(&self) -> VcsSetting {
        VcsSetting::Perforce
    }

    fn root(&self) -> &Utf8Path {
        &self.root
    }

    fn changed_files(&self, scope: &ChangeScope) -> Result<Vec<Utf8PathBuf>> {
        // Unlike opened, fstat returns clientFile in local filesystem syntax.
        match scope {
            ChangeScope::WorkingTree | ChangeScope::Staged => {
                let args = ["-ztag", "fstat", "-Ro", "-T", "clientFile", "..."];
                parse_p4_paths(&self.root, &run_vcs_cmd("p4", &self.root, &args)?)
            }
            ChangeScope::PendingChangelist(cl) => {
                perforce_pending(&self.root, cl, |args| run_vcs_cmd("p4", &self.root, args))
            }
            ChangeScope::SinceRef(cl) => {
                perforce_since(&self.root, cl, |args| run_vcs_cmd("p4", &self.root, args))
            }
        }
    }

    fn prepare_for_edit(&self, abs_path: &Utf8Path) -> Result<()> {
        debug!(path = %abs_path, "checking out file via p4 edit");
        let _ = run_vcs_cmd("p4", &self.root, &["edit", abs_path.as_str()])?;
        Ok(())
    }
}

fn perforce_pending(
    root: &Utf8Path,
    cl: &str,
    mut p4: impl FnMut(&[&str]) -> Result<String>,
) -> Result<Vec<Utf8PathBuf>> {
    if cl != "default" {
        if !cl
            .parse::<u32>()
            .is_ok_and(|n| n > 0 && n.to_string() == cl)
        {
            bail!("--changelist requires a positive Perforce change number or default");
        }
        // An empty fstat result alone cannot distinguish an empty change from a foreign one.
        let info = p4(&["-ztag", "-F", "%clientName%", "info", "-s"])?;
        let client = info.trim();
        if client.is_empty() || client == "*unknown*" || client.lines().count() != 1 {
            bail!("expected an active Perforce client");
        }
        let found = p4(&[
            "-ztag", "-F", "%change%", "changes", "-s", "pending", "-c", client, "-e", cl, "-r",
            "-m", "1",
        ])?;
        if found.trim() != cl {
            bail!("expected pending Perforce changelist {cl} in client {client}");
        }
    }
    // fstat -e also emits a free-form description even with -T. Filter records instead.
    let filter = format!("change={cl}");
    let output = p4(&[
        "-ztag",
        "fstat",
        "-Ro",
        "-F",
        &filter,
        "-T",
        "clientFile,action,change",
        "...",
    ])?;
    mapped_files(root, &output, Some(cl))
}

fn perforce_since(
    root: &Utf8Path,
    cl: &str,
    mut p4: impl FnMut(&[&str]) -> Result<String>,
) -> Result<Vec<Utf8PathBuf>> {
    let base = cl
        .strip_prefix('@')
        .unwrap_or(cl)
        .parse::<u32>()
        .context("Perforce --since requires a numeric base changelist")?;
    let first = base
        .checked_add(1)
        .context("Perforce base changelist is too large")?;
    if base != 0 {
        // -e is inclusive. A gap can return a later submission, so compare the number.
        let number = base.to_string();
        let found = p4(&[
            "-ztag",
            "-F",
            "%change%",
            "changes",
            "-s",
            "submitted",
            "-e",
            &number,
            "-r",
            "-m",
            "1",
        ])?;
        if found.trim() != number {
            bail!("Perforce --since requires a visible submitted changelist, got {base}");
        }
    }
    let range = format!("...@{first},#head");
    let output = p4(&["-ztag", "fstat", "-T", "clientFile,headAction", &range])?;
    mapped_files(root, &output, None)
}

fn mapped_files(root: &Utf8Path, output: &str, pending: Option<&str>) -> Result<Vec<Utf8PathBuf>> {
    let tag = if pending.is_some() {
        "... action "
    } else {
        "... headAction "
    };
    let mut files = BTreeSet::new();
    let mut lines = output.lines();
    while let Some(line) = lines.next() {
        if line.is_empty() {
            continue;
        }
        let rel = p4_client_path(root, line)?;
        let action = lines
            .next()
            .and_then(|s| s.strip_prefix(tag))
            .context("expected action for mapped p4 fstat record")?;
        if let Some(cl) = pending {
            if lines.next().and_then(|s| s.strip_prefix("... change ")) != Some(cl) {
                bail!("expected changelist {cl} for {rel}");
            }
        }
        match action {
            "delete" | "move/delete" => {}
            "add" | "edit" | "move/add" | "branch" | "integrate" => {
                if !root.join(&rel).is_file() {
                    bail!("missing mapped Perforce file: {rel} ({action})");
                }
                files.insert(rel);
            }
            _ => bail!("unexpected Perforce action for {rel}: {action}"),
        }
    }
    Ok(files.into_iter().collect())
}

fn p4_client_path(root: &Utf8Path, line: &str) -> Result<Utf8PathBuf> {
    let path = line
        .strip_prefix("... clientFile ")
        .context("expected a local clientFile from p4 fstat")?;
    let rel = Utf8Path::new(path)
        .strip_prefix(root)
        .context("p4 fstat returned a path outside the workspace")?;
    if rel.as_str().is_empty() || rel.components().any(|part| part.as_str() == "..") {
        bail!("invalid workspace-relative path from p4 fstat");
    }
    Ok(rel.to_path_buf())
}

fn parse_p4_paths(root: &Utf8Path, output: &str) -> Result<Vec<Utf8PathBuf>> {
    output
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| p4_client_path(root, line))
        .collect::<Result<BTreeSet<_>>>()
        .map(|files| files.into_iter().collect())
}

/// Epic Games' Lore VCS provider (extensible CLI adapter).
///
/// Honors `LINTPILE_LORE_BIN` (defaults to `lore`) so studios can point to custom wrapper binaries.
#[derive(Debug, Clone)]
pub struct LoreProvider {
    root: Utf8PathBuf,
    bin: String,
}

impl LoreProvider {
    pub fn new(root: Utf8PathBuf) -> Self {
        let bin = env::var("LINTPILE_LORE_BIN").unwrap_or_else(|_| "lore".to_string());
        Self { root, bin }
    }
}

impl VcsProvider for LoreProvider {
    fn staged_source(&self) -> StagedSource {
        StagedSource::LocalPaths
    }

    fn kind(&self) -> VcsSetting {
        VcsSetting::Lore
    }

    fn root(&self) -> &Utf8Path {
        &self.root
    }

    fn changed_files(&self, scope: &ChangeScope) -> Result<Vec<Utf8PathBuf>> {
        let args: Vec<&str> = match scope {
            ChangeScope::WorkingTree | ChangeScope::Staged => vec!["status", "--short"],
            ChangeScope::PendingChangelist(_) => bail!("--changelist requires Perforce"),
            ChangeScope::SinceRef(rev) => vec!["diff", "--name-only", rev.as_str()],
        };
        let out = run_vcs_cmd(&self.bin, &self.root, &args)?;
        parse_lore_paths(&out, scope)
    }

    fn prepare_for_edit(&self, abs_path: &Utf8Path) -> Result<()> {
        debug!(path = %abs_path, "preparing file for edit via lore");
        let _ = run_vcs_cmd(&self.bin, &self.root, &["edit", abs_path.as_str()])?;
        Ok(())
    }
}

fn parse_lore_paths(out: &str, scope: &ChangeScope) -> Result<Vec<Utf8PathBuf>> {
    let mut paths = BTreeSet::new();
    for line in out.lines().filter(|line| !line.is_empty()) {
        let path = if matches!(scope, ChangeScope::SinceRef(_)) {
            line
        } else {
            let (status, path) = line
                .trim_start()
                .split_once(char::is_whitespace)
                .context("expected Lore short status and path")?;
            match status {
                "D" => continue,
                "M" | "A" | "?" | "??" => path,
                _ => bail!("unsupported Lore status {status}"),
            }
        };
        let path = Utf8Path::new(path);
        submission::validate(path)?;
        paths.insert(path.to_owned());
    }
    Ok(paths.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_selections_never_claim_exact_shelf_bytes() {
        let root = Utf8Path::new("workspace");
        let p4 = PerforceProvider::new(root.to_owned());
        let lore = LoreProvider::new(root.to_owned());
        let fs = FsProvider::new(root.to_owned());
        for provider in [&p4 as &dyn VcsProvider, &lore] {
            assert_eq!(provider.staged_source(), StagedSource::LocalPaths);
            assert!(provider.submission().is_err());
        }
        assert_eq!(fs.staged_source(), StagedSource::Unsupported);
        assert!(fs
            .changed_files(&ChangeScope::SinceRef("yesterday".into()))
            .is_err());
        assert!(fs.submission().is_err());
    }

    #[test]
    fn lore_retains_full_paths_and_refuses_ambiguous_records() -> Result<()> {
        let path = "content/été asset.xml";
        for scope in [ChangeScope::Staged, ChangeScope::WorkingTree] {
            assert_eq!(
                parse_lore_paths(&format!(" M {path}\r\nD removed.xml\n"), &scope)?,
                [Utf8PathBuf::from(path)]
            );
            for invalid in ["M ../escape", "R old -> new", "unrecognized"] {
                assert!(parse_lore_paths(invalid, &scope).is_err());
            }
        }
        assert_eq!(
            parse_lore_paths(path, &ChangeScope::SinceRef("ref".into()))?,
            [Utf8PathBuf::from(path)]
        );
        Ok(())
    }

    #[test]
    fn submission_paths_preserve_nested_entries_and_reject_invalid_inputs() -> Result<()> {
        let root = Utf8Path::new("workspace");
        let nested = Utf8Path::new("Game/Maps/World.umap");
        let input = Manifest::from([
            (nested.to_owned(), vec![0, 255, 10]),
            ("Game/Config.ini".into(), vec![13, 10]),
        ]);
        let submission = Submission::from_manifests(root, Manifest::new(), input)?;
        assert_eq!(
            submission.proposed_id,
            "9548d865e499647c51dc16c488cd6315c95b3d7b4f155ad978908ce84ca71574"
        );
        assert_eq!(
            submission.inventory().collect::<Vec<_>>(),
            [Utf8Path::new("Game/Config.ini"), nested]
        );
        let snapshot = submission.extract(root, [nested])?;
        assert_eq!(std::fs::read(snapshot.root.join(nested))?, [0, 255, 10]);
        for path in ["", "Game/../Map", "/absolute", "../outside"] {
            let invalid = Manifest::from([(path.into(), vec![])]);
            assert!(Submission::from_manifests(root, invalid.clone(), Manifest::new()).is_err());
            assert!(Submission::from_manifests(root, Manifest::new(), invalid).is_err());
            let err = submission.extract(root, [Utf8Path::new(path)]).unwrap_err();
            assert_eq!(err.to_string(), format!("invalid submission path {path}"));
        }
        Ok(())
    }

    #[test]
    fn offline_inventory_tracks_both_sides_of_moves_and_empty_files() -> Result<()> {
        let root = Utf8Path::new("workspace");
        let base = Manifest::from([
            ("old.txt".into(), vec![1]),
            ("edit".into(), vec![2]),
            ("same".into(), vec![3]),
        ]);
        let proposed = Manifest::from([
            ("Old.txt".into(), vec![1]),
            ("edit".into(), vec![]),
            ("same".into(), vec![3]),
        ]);
        let snapshot = Submission::from_manifests(root, base, proposed.clone())?;
        let next = Submission::from_manifests(root, proposed, Manifest::new())?;
        assert_eq!(snapshot.proposed_id, next.base_id);
        assert_ne!(snapshot.base_id, snapshot.proposed_id);
        assert_eq!(snapshot.inventory().count(), 3);
        assert_eq!(snapshot.changes().len(), 3);
        assert_eq!(
            snapshot.changes()[Utf8Path::new("old.txt")],
            Change::Deleted
        );
        assert_eq!(snapshot.changes()[Utf8Path::new("Old.txt")], Change::Added);
        assert_eq!(snapshot.changes()[Utf8Path::new("edit")], Change::Modified);
        assert_eq!(snapshot.read(Utf8Path::new("old.txt"))?, None);
        assert_eq!(snapshot.read(Utf8Path::new("edit"))?, Some(vec![]));
        assert!(Submission::from_manifests(
            root,
            Manifest::new(),
            Manifest::from([("../escape".into(), vec![])])
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn pending_requires_exact_client_and_change_before_accepting_empty_results() -> Result<()> {
        let root = Utf8Path::new("workspace");
        for invalid in ["", "0", "@4", "-1", "4|change=5", "+4", "04", "4294967296"] {
            assert!(perforce_pending(root, invalid, |_| panic!("unexpected p4 call")).is_err());
        }
        let select = |client: &str, found: &str| {
            perforce_pending(root, "4", |args| match args {
                ["-ztag", "-F", "%clientName%", "info", "-s"] => Ok(client.into()),
                ["-ztag", "-F", "%change%", "changes", "-s", "pending", "-c", "fixture", "-e", "4", "-r", "-m", "1"] => {
                    Ok(found.into())
                }
                ["-ztag", "fstat", "-Ro", "-F", "change=4", "-T", "clientFile,action,change", "..."] => {
                    Ok(String::new())
                }
                _ => panic!("unexpected query: {args:?}"),
            })
        };
        for client in ["", "*unknown*", "a\nb"] {
            assert!(select(client, "4").is_err());
        }
        for wrong in ["", "5", "4\n5"] {
            assert!(select("fixture", wrong).is_err());
        }
        assert_eq!(select("fixture\r\n", "4\n")?, Vec::<Utf8PathBuf>::new());
        Ok(())
    }

    #[test]
    fn pending_checks_membership_and_every_live_mapping() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = Utf8Path::from_path(temp.path()).unwrap();
        std::fs::write(root.join("asset.py"), "pass\n")?;
        let scan = |extra: &str| {
            perforce_pending(root, "default", |args| {
                assert!(args.contains(&"change=default"));
                Ok(format!(
                    "... clientFile {root}/asset.py\n... action add\n... change default\n\n{extra}"
                ))
            })
        };
        let record = |path: &str, action: &str, cl: &str| {
            format!("... clientFile {root}/{path}\n... action {action}\n... change {cl}\n")
        };
        for action in ["delete", "move/delete"] {
            assert_eq!(
                scan(&record("gone.py", action, "default"))?,
                [Utf8PathBuf::from("asset.py")]
            );
        }
        assert!(scan(&record("asset.py", "edit", "4")).is_err());
        assert!(scan(&record("missing.py", "move/add", "default")).is_err());
        assert!(scan(&record("../asset.py", "delete", "default")).is_err());
        assert!(scan("... depotFile //depot/unmapped.py").is_err());
        Ok(())
    }

    #[test]
    fn perforce_since_requires_an_exact_submission_before_accepting_empty_ranges() {
        let root = Utf8Path::new("workspace");
        for invalid in ["bad", "4294967295"] {
            assert!(perforce_since(root, invalid, |_| panic!("unexpected p4 call")).is_err());
        }
        for unresolved in ["", "4\n"] {
            assert!(perforce_since(root, "3", |args| {
                assert!(args.contains(&"submitted"));
                Ok(unresolved.into())
            })
            .is_err());
        }
        let mut calls = 0;
        let files = perforce_since(root, "@2", |args| {
            calls += 1;
            if calls == 1 {
                assert!(args.contains(&"2"));
                return Ok("2\r\n".into());
            }
            assert_eq!(args.last(), Some(&"...@3,#head"));
            Ok(String::new())
        })
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(files, Vec::<Utf8PathBuf>::new());
    }

    #[test]
    fn perforce_since_checks_every_live_mapping_and_skips_deletes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = Utf8Path::from_path(temp.path()).unwrap();
        std::fs::write(root.join("new asset.py"), "pass\n")?;
        let records = format!(
            "... clientFile {root}/old.py\r\n... headAction move/delete\r\n\r\n\
             ... clientFile {root}/gone.py\n... headAction delete\n\n\
             ... clientFile {root}/new asset.py\n... headAction move/add\n\n"
        );
        let scan = |extra: &str| {
            perforce_since(root, "0", |args| {
                assert_eq!(args.last(), Some(&"...@1,#head"));
                Ok(format!("{records}{extra}"))
            })
        };
        assert_eq!(scan("")?, [Utf8PathBuf::from("new asset.py")]);
        assert!(scan("... depotFile //depot/unmapped.py").is_err());
        let missing = format!("... clientFile {root}/missing.py\n");
        assert!(scan(&missing).is_err());
        for action in ["add", "edit", "move/add", "branch", "integrate", "unknown"] {
            let error = scan(&format!("{missing}... headAction {action}")).unwrap_err();
            assert!(error.to_string().contains("missing.py"));
        }
        Ok(())
    }

    #[test]
    fn perforce_distinguishes_empty_and_unmapped_results() {
        let root = Utf8Path::new("workspace");
        assert_eq!(parse_p4_paths(root, "").unwrap(), Vec::<Utf8PathBuf>::new());
        for invalid in [
            "... depotFile //depot/file.py",
            "... clientFile //fixture/file.py",
            "... clientFile workspace/../other.py",
            "... clientFile workspace",
        ] {
            assert!(parse_p4_paths(root, invalid).is_err());
        }
        let records =
            "... clientFile workspace/new asset.py\r\n\r\n... clientFile workspace/new asset.py\n";
        assert_eq!(
            parse_p4_paths(root, records).unwrap(),
            [Utf8PathBuf::from("new asset.py")]
        );
    }
}
