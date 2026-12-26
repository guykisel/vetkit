//! Expand graph dependencies without changing the selected paths for file checks.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use camino::{Utf8Path, Utf8PathBuf};
use lintpile_core::{
    Diagnostic, FileMetadata, Linter, LintpileConfig, OsReadOnlyFs, PathFilter, WorkspaceContext,
    WorkspaceFileSummary,
};
use tracing::info_span;

use crate::{discover_walk_target, Engine};

impl Engine {
    /// Returns the number of additional, distinct over-limit graph inputs.
    pub(super) fn run_workspace_checks(
        &self,
        root: &Utf8Path,
        ws_summaries: Vec<WorkspaceFileSummary>,
        scoped_deletions: Option<&[Utf8PathBuf]>,
        config: &LintpileConfig,
        linter_timings: &Mutex<BTreeMap<String, Duration>>,
        all_diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<usize> {
        let mut oversized = BTreeSet::new();
        let _ws_span = info_span!("lintpile::workspace").entered();
        let ws_ctx = WorkspaceContext {
            root: root.to_path_buf(),
            files: ws_summaries,
            fs: Arc::new(OsReadOnlyFs::new(root.to_path_buf())),
        };
        for linter in &self.linters {
            let _lspan = info_span!("lintpile::workspace_linter", linter = linter.name()).entered();
            let t0 = Instant::now();
            let ws_diags = if let Some(deleted) = scoped_deletions {
                scoped_graph_checks(&ws_ctx, config, linter.as_ref(), deleted, &mut oversized)?
            } else {
                linter.check_workspace(&ws_ctx, config)
            };
            if let Ok(mut guard) = linter_timings.lock() {
                *guard.entry(linter.name().to_string()).or_default() += t0.elapsed();
            }
            for mut diag in ws_diags {
                if let Some(sev) = config.effective_severity(&diag.rule_id, diag.severity) {
                    diag.severity = sev;
                    all_diagnostics.push(diag);
                }
            }
        }
        Ok(oversized.len())
    }
}

/// Keep graph inputs separate from files counted, cached or offered to the fixer.
fn scoped_graph_checks(
    ctx: &WorkspaceContext,
    config: &LintpileConfig,
    linter: &dyn Linter,
    deleted: &[Utf8PathBuf],
    oversized: &mut BTreeSet<Utf8PathBuf>,
) -> Result<Vec<Diagnostic>> {
    if !ctx
        .files
        .iter()
        .any(|file| linter.needs_workspace_manifest(&file.rel_path, config))
        && !deleted
            .iter()
            .any(|path| linter.needs_workspace_manifest(path, config))
    {
        return Ok(linter.check_workspace(ctx, config));
    }
    let selected: BTreeSet<_> = ctx
        .files
        .iter()
        .map(|file| file.rel_path.as_path())
        .chain(deleted.iter().map(Utf8PathBuf::as_path))
        .collect();
    let filter = PathFilter::compile(&config.workspace.include, &config.workspace.exclude)?;
    let mut paths = Vec::new();
    discover_walk_target(&ctx.root, &ctx.root, &filter, &mut paths)?;
    let mut files = ctx.files.clone();
    for (abs_path, rel_path) in paths {
        if !linter.needs_workspace_manifest(&rel_path, config)
            || selected.contains(rel_path.as_path())
        {
            continue;
        }
        let metadata = FileMetadata::from_path(&abs_path)?;
        // Selected files were counted earlier. A companion can be requested
        // by several packs but still represents one gap, even after projection.
        if !metadata.is_symlink
            && metadata.size > config.workspace.max_text_read_bytes
            && linter.expects_source(&rel_path, config)
        {
            oversized.insert(rel_path.clone());
        }
        files.push(WorkspaceFileSummary {
            abs_path,
            rel_path,
            size: usize::try_from(metadata.size)?,
            metadata,
            is_binary: false,
        });
    }
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let graph = WorkspaceContext {
        root: ctx.root.clone(),
        files,
        fs: Arc::clone(&ctx.fs),
    };
    let mut diagnostics = linter.check_workspace(&graph, config);
    diagnostics.retain(|diag| {
        diag.location.path == "."
            || selected.contains(diag.location.path.as_path())
            || diag
                .related
                .iter()
                .any(|r| selected.contains(r.location.path.as_path()))
    });
    Ok(diagnostics)
}
