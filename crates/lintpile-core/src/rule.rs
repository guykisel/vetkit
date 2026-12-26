use std::collections::BTreeMap;
use std::sync::Arc;

use camino::Utf8PathBuf;
use serde::{Deserialize, Serialize};

use crate::{
    Confidence, Diagnostic, FileMetadata, LineCol, LineIndex, LintpileConfig, MemoryReadOnlyFs,
    ReadOnlyFs, RuleCategory, Severity, Span,
};

/// Static metadata describing a rule exposed by any linter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleMetadata {
    pub id: String,
    pub linter: String,
    pub name: String,
    pub description: String,
    pub default_severity: Severity,
    #[serde(default)]
    pub category: RuleCategory,
    #[serde(default)]
    pub confidence: Confidence,
    pub fixable: bool,
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requires: BTreeMap<String, String>,
    pub docs_url: Option<String>,
}

/// Read-only view of a single file passed to linters.
/// Rules never perform direct filesystem I/O; file metadata is pre-populated here.
#[derive(Debug, Clone)]
pub struct FileContext {
    pub abs_path: Utf8PathBuf,
    pub rel_path: Utf8PathBuf,
    pub bytes: Vec<u8>,
    pub metadata: FileMetadata,
    pub is_binary: bool,
    pub text: Option<String>,
    pub line_index: Option<LineIndex>,
}

impl FileContext {
    pub fn from_bytes(abs_path: Utf8PathBuf, rel_path: Utf8PathBuf, bytes: Vec<u8>) -> Self {
        let metadata = FileMetadata {
            size: bytes.len() as u64,
            ..FileMetadata::default()
        };
        Self::from_bytes_with_meta(abs_path, rel_path, bytes, metadata)
    }

    pub fn from_bytes_with_meta(
        abs_path: Utf8PathBuf,
        rel_path: Utf8PathBuf,
        bytes: Vec<u8>,
        metadata: FileMetadata,
    ) -> Self {
        let inspected = content_inspector::inspect(&bytes);
        let is_binary = inspected.is_binary();
        let (text, line_index) = if is_binary {
            (None, None)
        } else {
            match String::from_utf8(bytes.clone()) {
                Ok(s) => {
                    let idx = LineIndex::new(&s);
                    (Some(s), Some(idx))
                }
                Err(_) => (None, None),
            }
        };

        Self {
            abs_path,
            rel_path,
            bytes,
            metadata,
            is_binary,
            text,
            line_index,
        }
    }

    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    pub fn line_col(&self, offset: usize) -> Option<LineCol> {
        let text = self.text.as_deref()?;
        let idx = self.line_index.as_ref()?;
        Some(idx.line_col(text, offset))
    }

    pub fn snippet(&self, span: Span) -> Option<&str> {
        let text = self.text.as_deref()?;
        text.get(span.start..span.end)
    }

    pub fn extension(&self) -> Option<&str> {
        self.rel_path.extension()
    }
}

/// Lightweight metadata for workspace-wide checks (case collisions, symlinks, dependency graphs).
#[derive(Debug, Clone)]
pub struct WorkspaceFileSummary {
    pub abs_path: Utf8PathBuf,
    pub rel_path: Utf8PathBuf,
    pub is_binary: bool,
    pub size: usize,
    pub metadata: FileMetadata,
}

pub struct WorkspaceContext {
    pub root: Utf8PathBuf,
    pub files: Vec<WorkspaceFileSummary>,
    pub fs: Arc<dyn ReadOnlyFs>,
}

impl WorkspaceContext {
    /// Read a complete UTF-8 graph input, never a truncated prefix. Ask for
    /// one extra byte to detect growth since the summary was collected.
    pub fn read_text(
        &self,
        file: &WorkspaceFileSummary,
        config: &LintpileConfig,
    ) -> Option<String> {
        if file.is_binary
            || file.metadata.is_symlink
            || file.metadata.size > config.workspace.max_text_read_bytes
            || file.metadata.size != file.size as u64
        {
            return None;
        }
        let bytes = self
            .fs
            .read_prefix(&file.rel_path, file.size.checked_add(1)?)
            .ok()?;
        if bytes.len() != file.size || bytes.contains(&0) {
            return None;
        }
        String::from_utf8(bytes).ok()
    }

    pub fn with_memory_fs(root: Utf8PathBuf, files: Vec<WorkspaceFileSummary>) -> Self {
        Self {
            root,
            files,
            fs: Arc::new(MemoryReadOnlyFs::new()),
        }
    }
}

/// Optional authoring evidence for a declarative rule. Origins are in load order.
#[derive(Default)]
pub struct RuleAudit {
    pub id: String,
    pub origins: Vec<String>,
    pub changed_override: bool,
    pub eligible: std::collections::BTreeSet<Utf8PathBuf>,
    /// For each deletion that changed diagnostics, lines losing the last hit for this ID.
    /// An empty map means only diagnostic details or multiplicity changed.
    pub branch_losses: BTreeMap<usize, BTreeMap<Utf8PathBuf, Vec<usize>>>,
    pub warnings: Vec<(&'static str, String)>,
}

/// A staged rule that needs versioned text conversion and binary prefix evidence.
pub struct GitTextRule {
    pub extensions: &'static [&'static str],
    pub check: fn(&GitTextFile) -> Option<Diagnostic>,
}

/// Prefix of a staged blob subject to forced Git text conversion.
pub struct GitTextFile {
    pub path: Utf8PathBuf,
    pub prefix: Vec<u8>,
    pub export_crlf: bool,
}

/// Core trait implemented by every native Rust linter and declarative rule engine.
pub trait Linter: Send + Sync {
    fn audit_rules(&self, _fixtures: &[(FileContext, LintpileConfig)]) -> Vec<RuleAudit> {
        Vec::new()
    }

    /// Whether skipping the text of this selected path or graph input leaves source checks incomplete.
    fn expects_source(&self, _path: &camino::Utf8Path, _config: &LintpileConfig) -> bool {
        false
    }

    fn name(&self) -> &str;
    fn rules(&self) -> Vec<RuleMetadata>;

    /// Return an index (even if empty) when a parser recognizes this source language.
    fn suppressions(
        &self,
        _ctx: &FileContext,
        _config: &LintpileConfig,
    ) -> Option<crate::SuppressionIndex> {
        None
    }

    /// The staged regular file has exactly the former Git symlink's target bytes.
    fn check_replaced_symlink(
        &self,
        _path: &camino::Utf8Path,
        _config: &LintpileConfig,
    ) -> Option<Diagnostic> {
        None
    }

    /// Opt in to versioned text-conversion evidence for selected asset types.
    fn git_text_rule(&self, _config: &LintpileConfig) -> Option<GitTextRule> {
        None
    }

    /// Manifests needed to build the dependency graph even in a scoped run.
    fn is_workspace_manifest(&self, _path: &camino::Utf8Path) -> bool {
        false
    }

    /// Configuration-aware graph selection. Metadata-only graphs need not
    /// opt into source coverage to request companions.
    fn needs_workspace_manifest(&self, path: &camino::Utf8Path, _config: &LintpileConfig) -> bool {
        self.is_workspace_manifest(path)
    }

    /// Additional analysis inputs that are absent from the workspace configuration.
    fn cache_key(&self) -> &str {
        self.name()
    }

    /// Reject rewrites that introduce parse errors in a previously valid file.
    fn accepts_rewrite(
        &self,
        _before: &FileContext,
        _after: &str,
        _config: &LintpileConfig,
    ) -> bool {
        true
    }
    fn check_file(&self, ctx: &FileContext, config: &LintpileConfig) -> Vec<Diagnostic>;

    /// Optional reference execution for fixture tests, bypassing only search optimizations.
    fn check_file_unfiltered(
        &self,
        _ctx: &FileContext,
        _config: &LintpileConfig,
    ) -> Option<Vec<Diagnostic>> {
        None
    }

    fn check_workspace(
        &self,
        _ctx: &WorkspaceContext,
        _config: &LintpileConfig,
    ) -> Vec<Diagnostic> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_text_checks_size_before_reading_and_rejects_partial_input() {
        use anyhow::Result;
        use camino::Utf8Path;
        use std::sync::Mutex;

        #[derive(Default)]
        struct Probe(Mutex<Vec<usize>>);
        impl ReadOnlyFs for Probe {
            fn exists(&self, _: &Utf8Path) -> bool {
                unreachable!()
            }
            fn metadata(&self, _: &Utf8Path) -> Result<FileMetadata> {
                unreachable!()
            }
            fn read_dir(&self, _: &Utf8Path) -> Result<Vec<Utf8PathBuf>> {
                unreachable!()
            }
            fn read_bytes(&self, _: &Utf8Path) -> Result<Vec<u8>> {
                panic!("unbounded read")
            }
            fn read_prefix(&self, _: &Utf8Path, limit: usize) -> Result<Vec<u8>> {
                self.0.lock().unwrap().push(limit);
                Ok(b"{} ".iter().copied().take(limit).collect())
            }
        }
        let probe = Arc::new(Probe::default());
        let ctx = WorkspaceContext {
            root: ".".into(),
            files: vec![],
            fs: probe.clone(),
        };
        let mut cfg = LintpileConfig::default();
        cfg.workspace.max_text_read_bytes = 4;
        let mut file = WorkspaceFileSummary {
            abs_path: "A.asmdef".into(),
            rel_path: "A.asmdef".into(),
            size: 3,
            metadata: FileMetadata {
                size: 3,
                ..Default::default()
            },
            is_binary: false,
        };
        // Even a syntactically complete JSON prefix must not count as the file.
        for size in [5, 2, 4] {
            file.size = size;
            file.metadata.size = size as u64;
            assert_eq!(ctx.read_text(&file, &cfg), None);
        }
        file.size = 3;
        assert_eq!(ctx.read_text(&file, &cfg), None);
        file.metadata.size = 3;
        cfg.workspace.max_text_read_bytes = 3;
        file.is_binary = true;
        assert_eq!(ctx.read_text(&file, &cfg), None);
        file.is_binary = false;
        file.metadata.is_symlink = true;
        assert_eq!(ctx.read_text(&file, &cfg), None);
        file.metadata.is_symlink = false;
        assert_eq!(ctx.read_text(&file, &cfg).as_deref(), Some("{} "));
        assert_eq!(*probe.0.lock().unwrap(), [3, 5, 4]);
        let mut mem = MemoryReadOnlyFs::new();
        for (path, data) in [("nul", b"{}\0"), ("invalid", b"{}\xff")] {
            mem.insert(path, data.to_vec(), file.metadata.clone());
        }
        let ctx = WorkspaceContext {
            fs: Arc::new(mem),
            ..ctx
        };
        for path in ["nul", "invalid", "missing"] {
            file.rel_path = path.into();
            assert_eq!(ctx.read_text(&file, &cfg), None);
        }
    }

    #[test]
    fn memory_context_tracks_size_in_bytes() {
        let bytes = "café".as_bytes().to_vec();
        let ctx = FileContext::from_bytes("a".into(), "a".into(), bytes);
        assert_eq!(ctx.metadata.size, 5);
    }
}
