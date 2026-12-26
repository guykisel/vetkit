//! Immutable proposed inputs. A local path listing alone cannot construct this type.
mod attributes;
mod paths;

use paths::{PathMap, SubmissionPath};

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use camino::{Utf8Path, Utf8PathBuf};
use lintpile_core::PathFilter;

use super::run_vcs_cmd;

/// What a provider can supply for a staged check, independent of its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StagedSource {
    Unsupported,
    LocalPaths,
    Exact,
}

/// A complete offline inventory. Omission means absence, never an unreadable file.
pub type Manifest = BTreeMap<Utf8PathBuf, Vec<u8>>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Blob {
    Git { mode: String, oid: String },
    Bytes(Vec<u8>),
}

impl Blob {
    fn is_symlink_with_oid(&self, expected: &str) -> bool {
        let Self::Git { mode, oid } = self else {
            return false;
        };
        mode == "120000" && oid == expected
    }

    fn read(&self, root: &Utf8Path) -> Result<Vec<u8>> {
        match self {
            Self::Bytes(bytes) => Ok(bytes.clone()),
            Self::Git { mode, oid } => {
                ensure!(
                    matches!(mode.as_str(), "100644" | "100755"),
                    "unsupported staged file mode {mode}"
                );
                let output = Command::new("git")
                    .current_dir(root)
                    .args(["cat-file", "blob", oid])
                    .output()?;
                ensure!(output.status.success(), "could not read staged blob {oid}");
                Ok(output.stdout)
            }
        }
    }
}

/// Paths are relative to the provider root. Moves are a deletion and an addition,
/// so even ambiguous renames preserve both spellings without guessing lineage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Modified,
    Deleted,
}

type Inventory = PathMap<Blob>;

#[derive(Debug)]
pub struct Submission {
    root: Utf8PathBuf,
    pub base_id: String,
    pub proposed_id: String,
    changes: PathMap<Change>,
    files: Inventory,
    base_attributes: Inventory,
    replaced_symlinks: BTreeSet<Utf8PathBuf>,
}

pub(super) fn validate(path: &Utf8Path) -> Result<()> {
    ensure!(
        !path.as_str().is_empty()
            && path
                .as_std_path()
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
        "invalid submission path {path}"
    );
    Ok(())
}

fn identity(files: &Inventory) -> String {
    let mut hash = blake3::Hasher::new();
    for (path, blob) in files.iter() {
        hash.update(path.as_str().as_bytes()).update(&[0]);
        match blob {
            Blob::Git { mode, oid } => hash
                .update(mode.as_bytes())
                .update(&[0])
                .update(oid.as_bytes()),
            Blob::Bytes(bytes) => hash.update(blake3::hash(bytes).as_bytes()),
        };
        hash.update(&[0]);
    }
    hash.finalize().to_hex().to_string()
}

impl Submission {
    /// Compare two complete inventories supplied by a trusted exporter.
    pub fn from_manifests(root: &Utf8Path, base: Manifest, proposed: Manifest) -> Result<Self> {
        let mut changes = PathMap::new();
        let mut previous = Inventory::new();
        for (path, bytes) in base {
            let path = SubmissionPath::try_from(path)?;
            if !proposed.contains_key(path.path()) {
                changes.insert(path.clone(), Change::Deleted);
            }
            previous.insert(path, Blob::Bytes(bytes));
        }
        let base_id = identity(&previous);
        let mut files = Inventory::new();
        for (path, bytes) in proposed {
            let path = SubmissionPath::try_from(path)?;
            let blob = Blob::Bytes(bytes);
            match previous.get(path.path()) {
                Some(old) if old == &blob => (),
                Some(_) => changes.insert(path.clone(), Change::Modified),
                None => changes.insert(path.clone(), Change::Added),
            }
            files.insert(path, blob);
        }
        Ok(Self {
            root: root.to_owned(),
            base_id,
            proposed_id: identity(&files),
            changes,
            files,
            base_attributes: Inventory::new(),
            replaced_symlinks: BTreeSet::new(),
        })
    }

    pub fn changes(&self) -> &BTreeMap<Utf8PathBuf, Change> {
        &self.changes
    }

    /// Discover policy from the proposed inventory even when the checkout lacks it.
    pub fn config(&self, cwd: &Utf8Path) -> Result<(lintpile_core::LintpileConfig, Utf8PathBuf)> {
        use lintpile_core::LintpileConfig;
        let start = cwd.strip_prefix(&self.root)?;
        for dir in start.ancestors() {
            let candidate = dir.join(LintpileConfig::FILE_NAME);
            if self.files.contains_key(&candidate) {
                let cfg = LintpileConfig::load_from(&candidate, |path| {
                    let mut rel = Utf8PathBuf::new();
                    for part in path.components() {
                        match part {
                            camino::Utf8Component::Normal(name) => rel.push(name),
                            camino::Utf8Component::CurDir => (),
                            camino::Utf8Component::ParentDir if rel.pop() => (),
                            _ => anyhow::bail!("configuration outside submission: {path}"),
                        }
                    }
                    let bytes = self
                        .read(&rel)?
                        .with_context(|| format!("missing proposed configuration {rel}"))?;
                    Ok((rel, String::from_utf8(bytes)?))
                })?;
                return Ok((cfg, self.root.join(dir)));
            }
        }
        Ok((LintpileConfig::default(), cwd.to_owned()))
    }

    pub fn inventory(&self) -> impl Iterator<Item = &Utf8Path> {
        self.files.keys().map(Utf8PathBuf::as_path)
    }

    pub fn contains(&self, path: &Utf8Path) -> bool {
        self.files.contains_key(path)
    }

    /// Absent paths return None. An unavailable object is an error.
    pub fn read(&self, path: &Utf8Path) -> Result<Option<Vec<u8>>> {
        self.files
            .get(path)
            .map(|blob| blob.read(&self.root))
            .transpose()
    }

    pub(super) fn git(root: &Utf8Path) -> Result<Self> {
        // Pin the base before reading the diff. Never run write-tree or refresh the index.
        let head = Command::new("git")
            .current_dir(root)
            .args(["rev-parse", "--verify", "--quiet", "HEAD"])
            .output()?;
        let mut files = Inventory::new();
        let mut base_attributes = Inventory::new();
        let mut args = vec![
            "diff",
            "--cached",
            // A diff display preference must not hide staged gitlink changes.
            "--ignore-submodules=none",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "-z",
        ];
        let revision = std::str::from_utf8(&head.stdout)?.trim();
        if head.status.success() {
            args.push(revision);
            let tree = run_vcs_cmd("git", root, &["ls-tree", "-r", "-z", revision])?;
            for record in tree.split_terminator('\0') {
                let (header, path) = record.split_once('\t').context("missing base path")?;
                let mut fields = header.split_whitespace();
                let mode = fields.next().context("missing base mode")?.to_owned();
                let oid = fields.nth(1).context("missing base object")?.to_owned();
                let path = SubmissionPath::try_from(Utf8PathBuf::from(path))?;
                let blob = Blob::Git { mode, oid };
                if path.path().file_name() == Some(".gitattributes") {
                    base_attributes.insert(path.clone(), blob.clone());
                }
                files.insert(path, blob);
            }
        } else {
            ensure!(head.status.code() == Some(1), "cannot resolve Git HEAD");
            run_vcs_cmd("git", root, &["symbolic-ref", "HEAD"])?;
        }
        let base_id = identity(&files);
        args.push("--");
        let raw = run_vcs_cmd("git", root, &args)?;
        let mut records = raw.split_terminator('\0');
        let mut changes = PathMap::new();
        let mut replaced_symlinks = BTreeSet::new();
        while let Some(header) = records.next() {
            let path = Utf8PathBuf::from(records.next().context("missing staged path")?);
            let path = SubmissionPath::try_from(path)?;
            let mut fields = header.split_whitespace();
            let mode = fields.nth(1).context("missing staged mode")?.to_owned();
            let oid = fields.nth(1).context("missing staged object")?.to_owned();
            let change = match fields.next() {
                Some("D") => Change::Deleted,
                Some("A") => Change::Added,
                Some("M" | "T") => Change::Modified,
                _ => anyhow::bail!("unmerged or unsupported staged path {}", path.path()),
            };
            if change == Change::Deleted {
                files.remove(&path);
            } else {
                // A Git symlink blob holds the target name, not the target contents.
                // Compare the same path in the pinned base before replacing it.
                if matches!(mode.as_str(), "100644" | "100755")
                    && files
                        .get(path.path())
                        .is_some_and(|old| old.is_symlink_with_oid(&oid))
                {
                    replaced_symlinks.insert(path.path().to_owned());
                }
                files.insert(path.clone(), Blob::Git { mode, oid });
            }
            changes.insert(path, change);
        }
        Ok(Self {
            root: root.to_owned(),
            base_id,
            proposed_id: identity(&files),
            changes,
            files,
            base_attributes,
            replaced_symlinks,
        })
    }

    pub fn materialize(
        &self,
        project: &Utf8Path,
        filter: &PathFilter,
        is_manifest: impl Fn(&Utf8Path) -> bool,
    ) -> Result<Snapshot> {
        self.materialize_graphs(project, filter, [is_manifest])
    }

    /// Each predicate describes one independent graph. Only selected changes
    /// (including deletions) trigger expansion, never copied companions.
    pub fn materialize_graphs(
        &self,
        project: &Utf8Path,
        filter: &PathFilter,
        graphs: impl IntoIterator<Item = impl Fn(&Utf8Path) -> bool>,
    ) -> Result<Snapshot> {
        let prefix = project
            .strip_prefix(&self.root)
            .context("project outside submission")?;
        let mut paths = Vec::new();
        let mut deleted = Vec::new();
        let mut replaced_symlinks = Vec::new();
        for (path, change) in self.changes.iter() {
            let Ok(rel) = path.strip_prefix(prefix) else {
                continue;
            };
            if !filter.matches(rel) {
                continue;
            }
            if *change == Change::Deleted {
                deleted.push(rel.to_owned());
            } else {
                if self.replaced_symlinks.contains(path) {
                    replaced_symlinks.push(rel.to_owned());
                }
                paths.push(rel.to_owned());
            }
        }
        let mut copy: BTreeSet<_> = paths.iter().map(Utf8PathBuf::as_path).collect();
        let active: Vec<_> = graphs
            .into_iter()
            .filter(|matches| paths.iter().chain(&deleted).any(|p| matches(p)))
            .collect();
        if !active.is_empty() {
            copy.extend(
                self.inventory()
                    .filter_map(|p| p.strip_prefix(prefix).ok())
                    .filter(|p| active.iter().any(|matches| matches(p)) && filter.matches(p)),
            );
        }
        let mut view = self.extract(project, copy)?;
        view.paths = paths;
        view.deleted = deleted;
        view.replaced_symlinks = replaced_symlinks;
        Ok(view)
    }

    /// Copy selected policy inputs without exposing working-tree content.
    pub fn extract<'a>(
        &self,
        project: &Utf8Path,
        paths: impl IntoIterator<Item = &'a Utf8Path>,
    ) -> Result<Snapshot> {
        let prefix = project.strip_prefix(&self.root)?;
        let dir = tempfile::tempdir()?;
        let root = Utf8PathBuf::try_from(dir.path().to_owned())?;
        for path in paths {
            validate(path)?;
            let blob = self
                .files
                .get(&prefix.join(path))
                .context("missing submission entry")?;
            let dest = root.join(path);
            std::fs::create_dir_all(dest.parent().context("missing snapshot parent")?)?;
            match blob {
                Blob::Git { mode, oid } => {
                    super::copy_index_blob(&self.root, &root, path, mode, oid)?;
                }
                Blob::Bytes(bytes) => {
                    use std::io::Write;
                    std::fs::File::create_new(dest)?.write_all(bytes)?;
                }
            }
        }
        Ok(Snapshot {
            _dir: Arc::new(dir),
            root,
            paths: Vec::new(),
            deleted: Vec::new(),
            replaced_symlinks: Vec::new(),
        })
    }
}

/// Keeps the isolated analysis directory alive through report rendering.
#[derive(Debug, Clone)]
pub struct Snapshot {
    _dir: Arc<tempfile::TempDir>,
    pub root: Utf8PathBuf,
    pub paths: Vec<Utf8PathBuf>,
    pub deleted: Vec<Utf8PathBuf>,
    /// Selected regular files whose blobs were symlinks at the same path in HEAD.
    pub replaced_symlinks: Vec<Utf8PathBuf>,
}
