pub mod autofix;
pub mod cache;
mod fix_files;
mod provenance;
pub mod rule_tests;
mod scope;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use camino::{Utf8Path, Utf8PathBuf};
use ignore::WalkBuilder;
use lintpile_core::{
    Baseline, Diagnostic, FileContext, FileMetadata, Linter, LintpileConfig, OsReadOnlyFs,
    PathFilter, RuleMetadata, SuppressionIndex, WorkspaceContext, WorkspaceFileSummary,
};
use lintpile_telemetry::{FileTiming, RunMetrics, SourceCoverage};
use lintpile_vcs::{ChangeScope, VcsProvider};
use rayon::prelude::*;
use tracing::{debug, info_span};

use crate::autofix::{FixAction, FixNotice, DEFAULT_MAX_FIX_PASSES};
use crate::cache::TextState;

/// Options controlling a single lintpile execution pass.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct RunOptions {
    /// Explicit paths (files or directories) to analyze; empty means workspace root.
    pub paths: Vec<Utf8PathBuf>,
    /// Optional VCS change scope (`--changed`, `--staged`, `--since`, `--changelist`).
    pub change_scope: Option<ChangeScope>,
    /// Pin the same exact submission used to resolve the staged policy.
    pub submission: Option<Arc<lintpile_vcs::Submission>>,
    /// Apply autofixes to disk.
    pub apply_fixes: bool,
    /// Allow applying `FixSafety::Unsafe` fixes when `apply_fixes` is true.
    pub unsafe_fixes: bool,
    /// Preview fixes without writing files.
    pub dry_run: bool,
    /// Include a unified diff. Requires a dry run.
    pub preview_diff: bool,
    /// Maximum bounded autofix passes per file (Ruff convergence pattern).
    pub max_fix_passes: usize,
    /// Optional baseline file to suppress existing findings.
    pub baseline: Option<Baseline>,
    /// Disable incremental disk cache for this run.
    pub no_cache: bool,
    /// Capture scan identity only for a requested baseline snapshot.
    pub record_provenance: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            change_scope: None,
            submission: None,
            apply_fixes: false,
            unsafe_fixes: false,
            dry_run: false,
            preview_diff: false,
            max_fix_passes: DEFAULT_MAX_FIX_PASSES,
            baseline: None,
            no_cache: false,
            record_provenance: false,
        }
    }
}

/// Planned or applied fix summary for a single file.
#[derive(Debug, Clone)]
pub struct FileFixSummary {
    pub diff: Option<String>,
    pub rel_path: Utf8PathBuf,
    pub edits_applied: usize,
    pub passes: usize,
    pub converged: bool,
    pub oscillated: bool,
    pub dry_run: bool,
}

/// Complete output of an engine run.
#[derive(Debug, Clone)]
pub struct RunResult {
    pub diagnostics: Vec<Diagnostic>,
    pub metrics: RunMetrics,
    pub fix_notices: Vec<FixNotice>,
    pub fix_summaries: Vec<FileFixSummary>,
    pub snapshot: Option<lintpile_vcs::Snapshot>,
    pub provenance: Option<lintpile_core::baseline::Provenance>,
}

/// Core execution engine: file discovery, parallel execution, suppression/baseline filtering,
/// telemetry & Perfetto tracing, and Ruff-style bounded-convergence VCS-aware autofixing.
pub struct Engine {
    linters: Vec<Box<dyn Linter>>,
}

impl Engine {
    pub fn new(linters: Vec<Box<dyn Linter>>) -> Self {
        Self { linters }
    }

    pub fn linters(&self) -> &[Box<dyn Linter>] {
        &self.linters
    }

    pub fn all_rules(&self) -> Vec<RuleMetadata> {
        let mut rules = Vec::new();
        for linter in &self.linters {
            rules.extend(linter.rules());
        }
        rules.sort_by(|a, b| a.id.cmp(&b.id));
        rules
    }

    pub fn run(
        &self,
        root: &Utf8Path,
        config: &LintpileConfig,
        vcs: &dyn VcsProvider,
        options: &RunOptions,
    ) -> Result<RunResult> {
        let result = self.run_with_fix_report(root, config, vcs, options)?;
        if let Some(issue) = result
            .fix_notices
            .iter()
            .find(|n| n.action == FixAction::Refused)
        {
            anyhow::bail!("{}: {}", issue.file, issue.message);
        }
        Ok(result)
    }

    /// Keeps per-file refusals in the report. Callers must check for refused fixes.
    pub fn run_with_fix_report(
        &self,
        root: &Utf8Path,
        config: &LintpileConfig,
        vcs: &dyn VcsProvider,
        options: &RunOptions,
    ) -> Result<RunResult> {
        ensure!(
            !options.preview_diff || options.dry_run,
            "a diff requires dry-run mode"
        );
        let _run_span = info_span!("lintpile::run", root = %root).entered();
        let run_start = Instant::now();
        let mut metrics = RunMetrics::new_now();

        options.validate_scope()?;
        let staged = matches!(options.change_scope, Some(ChangeScope::Staged));
        let mut staged_diagnostics = Vec::new();
        let snapshot = if staged
            && (options.submission.is_some()
                || vcs.staged_source() != lintpile_vcs::StagedSource::LocalPaths)
        {
            let filter = PathFilter::compile(&config.workspace.include, &config.workspace.exclude)?;
            let owned;
            let submission = if let Some(input) = &options.submission {
                input.as_ref()
            } else {
                owned = vcs.submission()?;
                &owned
            };
            let view = submission.materialize(root, &filter, |path| {
                self.linters.iter().any(|l| l.is_workspace_manifest(path))
            })?;
            staged_diagnostics = self.staged_checks(submission, root, &filter, &view, config)?;
            Some(view)
        } else {
            None
        };
        let root = snapshot.as_ref().map_or(root, |view| view.root.as_path());
        let mut files = if let Some(view) = &snapshot {
            view.paths
                .iter()
                .map(|path| (root.join(path), path.clone()))
                .collect()
        } else {
            let _disc = info_span!("lintpile::discover").entered();
            discover_files(root, config, vcs, options)?
        };

        let linter_timings: Mutex<BTreeMap<String, Duration>> = Mutex::new(BTreeMap::new());
        let use_cache =
            !staged && config.workspace.cache && !options.no_cache && !options.apply_fixes;
        let cache_path =
            cache::DiskCache::cache_file_path(root, config.workspace.cache_dir.as_deref());
        files.retain(|(path, _)| path != &cache_path);
        debug!(count = files.len(), "discovered files to analyze");
        let config_hash = cache::analysis_key(config, &self.linters);
        let loaded_cache = if use_cache {
            cache::DiskCache::load(&cache_path, &config_hash)
        } else {
            cache::DiskCache::empty(config_hash.clone())
        };
        let scoped = !options.paths.is_empty() || options.change_scope.is_some();
        let next_cache = Mutex::new(if scoped {
            loaded_cache.clone()
        } else {
            cache::DiskCache::empty(config_hash)
        });

        let file_outputs: Vec<FileAnalysisOutput> = files
            .par_iter()
            .map(|(abs_path, rel_path)| {
                self.analyze_single_file(
                    abs_path,
                    rel_path,
                    config,
                    use_cache,
                    &loaded_cache,
                    &next_cache,
                    &linter_timings,
                )
            })
            .collect::<Result<_>>()?;

        if use_cache {
            if let Ok(updated_cache) = next_cache.into_inner() {
                updated_cache.save(&cache_path);
            }
        }

        metrics.source_coverage = self.source_coverage(&file_outputs, config);
        let provenance = provenance::capture(
            self,
            config,
            vcs.kind(),
            options,
            metrics.source_coverage,
            &file_outputs,
        )?;
        let (mut all_diagnostics, ws_summaries, fix_candidates) =
            aggregate_file_outputs(file_outputs, options.apply_fixes, &mut metrics);

        all_diagnostics.extend(staged_diagnostics);
        self.run_workspace_checks(
            root,
            ws_summaries,
            scoped.then(|| {
                snapshot
                    .as_ref()
                    .map_or(&[][..], |view| view.deleted.as_slice())
            }),
            config,
            &linter_timings,
            &mut all_diagnostics,
        )?;

        apply_baseline_and_sort(
            &mut all_diagnostics,
            options.baseline.as_ref(),
            &mut metrics,
        );

        let (fix_summaries, fix_notices) = if options.apply_fixes && !fix_candidates.is_empty() {
            self.apply_converged_fixes(fix_candidates, config, vcs, options, &mut metrics)
        } else {
            (Vec::new(), Vec::new())
        };

        finalize_metrics(&all_diagnostics, linter_timings, run_start, &mut metrics);

        Ok(RunResult {
            provenance,
            snapshot,
            diagnostics: all_diagnostics,
            metrics,
            fix_summaries,
            fix_notices,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn analyze_single_file(
        &self,
        abs_path: &Utf8Path,
        rel_path: &Utf8Path,
        config: &LintpileConfig,
        use_cache: bool,
        loaded_cache: &cache::DiskCache,
        next_cache: &Mutex<cache::DiskCache>,
        linter_timings: &Mutex<BTreeMap<String, Duration>>,
    ) -> Result<FileAnalysisOutput> {
        let _file_span = info_span!("lintpile::file", path = %rel_path).entered();
        let file_start = Instant::now();

        let metadata = FileMetadata::from_path(abs_path)?;

        let skipped_large =
            !metadata.is_symlink && metadata.size > config.workspace.max_text_read_bytes;
        let bytes = read_file_guarded(abs_path, &metadata, skipped_large)?;
        let byte_len = bytes.len();
        let content_hash = cache::DiskCache::file_fingerprint(&bytes, &metadata);

        if use_cache {
            if let Some(hit) = lookup_cache_hit(
                abs_path,
                rel_path,
                &content_hash,
                &metadata,
                loaded_cache,
                next_cache,
                file_start,
            ) {
                return Ok(hit);
            }
        }

        let mut ctx = FileContext::from_bytes_with_meta(
            abs_path.to_path_buf(),
            rel_path.to_path_buf(),
            bytes,
            metadata.clone(),
        );
        let text_state = if skipped_large {
            ctx.is_binary = true;
            TextState::OverLimit
        } else if ctx.is_binary {
            TextState::Binary
        } else if ctx.text.is_none() {
            TextState::InvalidUtf8
        } else {
            TextState::Available
        };
        let suppressions = suppressions(&ctx, &self.linters, config);
        let raw_diags = self.run_file_linters(&ctx, config, linter_timings);
        let (kept, suppressed_count) = filter_diagnostics(raw_diags, config, suppressions.as_ref());

        let has_applicable_fix = kept.iter().any(|d| d.fix.is_some());
        let summary = WorkspaceFileSummary {
            abs_path: ctx.abs_path,
            rel_path: ctx.rel_path,
            is_binary: ctx.is_binary,
            size: byte_len,
            metadata,
        };
        if use_cache {
            if let Ok(mut guard) = next_cache.lock() {
                guard.insert(
                    rel_path,
                    content_hash.clone(),
                    &summary,
                    text_state,
                    kept.clone(),
                    suppressed_count,
                );
            }
        }

        Ok(FileAnalysisOutput {
            summary,
            diagnostics: kept,
            suppressed_count,
            duration_ms: u64::try_from(file_start.elapsed().as_millis()).unwrap_or(u64::MAX),
            content_hash,
            has_applicable_fix,
            cache_hit: false,
            text_state,
        })
    }

    fn source_coverage(
        &self,
        outputs: &[FileAnalysisOutput],
        config: &LintpileConfig,
    ) -> SourceCoverage {
        let mut coverage = SourceCoverage {
            max_text_read_bytes: config.workspace.max_text_read_bytes,
            ..SourceCoverage::default()
        };
        for out in outputs {
            let count = match out.text_state {
                TextState::Available => continue,
                TextState::OverLimit => &mut coverage.over_limit,
                TextState::Binary => &mut coverage.binary,
                TextState::InvalidUtf8 => &mut coverage.invalid_utf8,
            };
            if self
                .linters
                .iter()
                .any(|linter| linter.expects_source(&out.summary.rel_path, config))
            {
                *count += 1;
            }
        }
        coverage
    }

    fn run_file_linters(
        &self,
        ctx: &FileContext,
        config: &LintpileConfig,
        linter_timings: &Mutex<BTreeMap<String, Duration>>,
    ) -> Vec<Diagnostic> {
        let mut raw_diags = Vec::new();
        for linter in &self.linters {
            let _lspan = info_span!("lintpile::linter", linter = linter.name()).entered();
            let t0 = Instant::now();
            let diags = linter.check_file(ctx, config);
            if let Ok(mut guard) = linter_timings.lock() {
                *guard.entry(linter.name().to_string()).or_default() += t0.elapsed();
            }
            raw_diags.extend(diags);
        }
        raw_diags
    }

    fn staged_checks(
        &self,
        submission: &lintpile_vcs::Submission,
        root: &Utf8Path,
        filter: &PathFilter,
        view: &lintpile_vcs::Snapshot,
        config: &LintpileConfig,
    ) -> Result<Vec<Diagnostic>> {
        let mut diagnostics = Vec::new();
        for linter in &self.linters {
            for path in &view.replaced_symlinks {
                diagnostics.extend(linter.check_replaced_symlink(path, config));
            }
            if let Some(rule) = linter.git_text_rule(config) {
                for file in submission.git_text_files(root, filter, rule.extensions)? {
                    diagnostics.extend((rule.check)(&file));
                }
            }
        }
        Ok(filter_diagnostics(diagnostics, config, None).0)
    }

    fn run_workspace_checks(
        &self,
        root: &Utf8Path,
        ws_summaries: Vec<WorkspaceFileSummary>,
        scoped_deletions: Option<&[Utf8PathBuf]>,
        config: &LintpileConfig,
        linter_timings: &Mutex<BTreeMap<String, Duration>>,
        all_diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<()> {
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
                scoped_graph_checks(&ws_ctx, config, linter.as_ref(), deleted)?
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
        Ok(())
    }
}

fn read_file_guarded(
    abs_path: &Utf8Path,
    metadata: &FileMetadata,
    skipped_large: bool,
) -> Result<Vec<u8>> {
    if skipped_large || metadata.is_symlink {
        return Ok(Vec::new());
    }
    fs::read(abs_path).with_context(|| format!("cannot read {abs_path}"))
}

fn lookup_cache_hit(
    abs_path: &Utf8Path,
    rel_path: &Utf8Path,
    content_hash: &str,
    metadata: &FileMetadata,
    loaded_cache: &cache::DiskCache,
    next_cache: &Mutex<cache::DiskCache>,
    file_start: Instant,
) -> Option<FileAnalysisOutput> {
    let cached = loaded_cache.get(rel_path, content_hash)?;
    let summary = WorkspaceFileSummary {
        abs_path: abs_path.to_path_buf(),
        rel_path: rel_path.to_path_buf(),
        is_binary: matches!(cached.text_state, TextState::Binary | TextState::OverLimit),
        size: cached.size,
        metadata: metadata.clone(),
    };
    if let Ok(mut guard) = next_cache.lock() {
        guard.insert(
            rel_path,
            content_hash.to_string(),
            &summary,
            cached.text_state,
            cached.diagnostics.clone(),
            cached.suppressed_count,
        );
    }
    Some(FileAnalysisOutput {
        summary,
        diagnostics: cached.diagnostics.clone(),
        suppressed_count: cached.suppressed_count,
        duration_ms: u64::try_from(file_start.elapsed().as_millis()).unwrap_or(u64::MAX),
        content_hash: content_hash.to_owned(),
        has_applicable_fix: cached.diagnostics.iter().any(|d| d.fix.is_some()),
        cache_hit: true,
        text_state: cached.text_state,
    })
}

fn suppressions(
    ctx: &FileContext,
    linters: &[Box<dyn Linter>],
    config: &LintpileConfig,
) -> Option<SuppressionIndex> {
    let text = ctx.text()?;
    if !text.contains("lintpile-ignore") {
        return None;
    }
    linters
        .iter()
        .find_map(|l| l.suppressions(ctx, config))
        .or_else(|| Some(SuppressionIndex::parse(text)))
}

fn filter_diagnostics(
    raw_diags: Vec<Diagnostic>,
    config: &LintpileConfig,
    suppressions: Option<&SuppressionIndex>,
) -> (Vec<Diagnostic>, usize) {
    let mut kept = Vec::new();
    let mut suppressed_count = 0usize;
    for mut diag in raw_diags {
        let Some(effective_sev) = config.effective_severity(&diag.rule_id, diag.severity) else {
            continue;
        };
        diag.severity = effective_sev;
        let line = diag.location.line_col.map(|lc| lc.line);
        if suppressions.is_some_and(|s| s.is_suppressed(&diag.rule_id, line)) {
            suppressed_count += 1;
            continue;
        }
        kept.push(diag);
    }
    (kept, suppressed_count)
}

type FixCandidate = (Utf8PathBuf, Utf8PathBuf, FileMetadata, String);

fn aggregate_file_outputs(
    file_outputs: Vec<FileAnalysisOutput>,
    apply_fixes: bool,
    metrics: &mut RunMetrics,
) -> (
    Vec<Diagnostic>,
    Vec<WorkspaceFileSummary>,
    Vec<FixCandidate>,
) {
    let mut all_diagnostics = Vec::new();
    let mut ws_summaries = Vec::with_capacity(file_outputs.len());
    let mut file_timings = Vec::with_capacity(file_outputs.len());
    let mut fix_candidates = Vec::new();

    for out in file_outputs {
        metrics.files_scanned += 1;
        metrics.bytes_read += out.summary.size as u64;
        metrics.files_skipped_binary += usize::from(out.summary.is_binary);
        metrics.files_skipped_large += usize::from(out.text_state == TextState::OverLimit);
        if out.cache_hit {
            metrics.cache_hits += 1;
        } else {
            metrics.cache_misses += 1;
        }
        metrics.diagnostics_suppressed += out.suppressed_count;
        file_timings.push(FileTiming {
            path: out.summary.rel_path.to_string(),
            duration_ms: out.duration_ms,
        });
        if apply_fixes && out.has_applicable_fix && !out.summary.metadata.is_symlink {
            fix_candidates.push((
                out.summary.abs_path.clone(),
                out.summary.rel_path.clone(),
                out.summary.metadata.clone(),
                out.content_hash,
            ));
        }
        ws_summaries.push(out.summary);
        all_diagnostics.extend(out.diagnostics);
    }

    file_timings.sort_by(|a, b| b.duration_ms.cmp(&a.duration_ms).then(a.path.cmp(&b.path)));
    file_timings.truncate(5);
    metrics.slowest_files = file_timings;
    (all_diagnostics, ws_summaries, fix_candidates)
}

fn apply_baseline_and_sort(
    all_diagnostics: &mut Vec<Diagnostic>,
    baseline: Option<&Baseline>,
    metrics: &mut RunMetrics,
) {
    if let Some(base) = baseline {
        let before = all_diagnostics.len();
        base.filter(all_diagnostics);
        metrics.diagnostics_baselined = before - all_diagnostics.len();
    }
    all_diagnostics.sort_by(|a, b| {
        a.location
            .path
            .cmp(&b.location.path)
            .then_with(|| {
                a.location
                    .line_col
                    .map(|l| (l.line, l.column))
                    .cmp(&b.location.line_col.map(|l| (l.line, l.column)))
            })
            .then_with(|| a.rule_id.cmp(&b.rule_id))
    });
}

fn finalize_metrics(
    all_diagnostics: &[Diagnostic],
    linter_timings: Mutex<BTreeMap<String, Duration>>,
    run_start: Instant,
    metrics: &mut RunMetrics,
) {
    metrics.diagnostics_total = all_diagnostics.len();
    for d in all_diagnostics {
        metrics.record_diagnostic(&d.rule_id, d.severity);
    }
    if let Ok(timings) = linter_timings.into_inner() {
        for (linter, dur) in timings {
            metrics.record_linter_duration(&linter, dur);
        }
    }
    metrics.set_total_duration(run_start.elapsed());
}

struct FileAnalysisOutput {
    summary: WorkspaceFileSummary,
    diagnostics: Vec<Diagnostic>,
    suppressed_count: usize,
    duration_ms: u64,
    content_hash: String,
    has_applicable_fix: bool,
    cache_hit: bool,
    text_state: TextState,
}

/// Keep graph inputs separate from files counted, cached or offered to the fixer.
fn scoped_graph_checks(
    ctx: &WorkspaceContext,
    config: &LintpileConfig,
    linter: &dyn Linter,
    deleted: &[Utf8PathBuf],
) -> Result<Vec<Diagnostic>> {
    if !ctx
        .files
        .iter()
        .any(|file| linter.is_workspace_manifest(&file.rel_path))
        && !deleted
            .iter()
            .any(|path| linter.is_workspace_manifest(path))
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
        if !linter.is_workspace_manifest(&rel_path) || selected.contains(rel_path.as_path()) {
            continue;
        }
        let metadata = FileMetadata::from_path(&abs_path)?;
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

fn discover_files(
    root: &Utf8Path,
    config: &LintpileConfig,
    vcs: &dyn VcsProvider,
    options: &RunOptions,
) -> Result<Vec<(Utf8PathBuf, Utf8PathBuf)>> {
    let filter = PathFilter::compile(&config.workspace.include, &config.workspace.exclude)?;

    if let Some(scope) = &options.change_scope {
        return discover_vcs_changed(root, vcs, scope, &filter);
    }

    let targets = resolve_discovery_targets(root, &options.paths);
    let mut results = Vec::new();
    for target in targets {
        discover_walk_target(root, &target, &filter, &mut results)?;
    }
    results.sort_by(|a, b| a.1.cmp(&b.1));
    results.dedup_by(|a, b| a.1 == b.1);
    Ok(results)
}

fn discover_vcs_changed(
    root: &Utf8Path,
    vcs: &dyn VcsProvider,
    scope: &ChangeScope,
    filter: &PathFilter,
) -> Result<Vec<(Utf8PathBuf, Utf8PathBuf)>> {
    let mut results = Vec::new();
    for rel in vcs.changed_files(scope)? {
        let abs = if rel.is_absolute() {
            rel.clone()
        } else {
            vcs.root().join(&rel)
        };
        if !abs.is_file() {
            continue;
        }
        let Ok(path) = abs.strip_prefix(root) else {
            continue;
        };
        let norm_rel = path.to_path_buf();
        if filter.matches(&norm_rel) {
            results.push((abs, norm_rel));
        }
    }
    Ok(results)
}

fn resolve_discovery_targets(root: &Utf8Path, paths: &[Utf8PathBuf]) -> Vec<Utf8PathBuf> {
    if paths.is_empty() {
        return vec![root.to_path_buf()];
    }
    paths
        .iter()
        .map(|p| {
            if p.is_absolute() {
                p.clone()
            } else {
                root.join(p)
            }
        })
        .collect()
}

fn discover_walk_target(
    root: &Utf8Path,
    target: &Utf8Path,
    filter: &PathFilter,
    results: &mut Vec<(Utf8PathBuf, Utf8PathBuf)>,
) -> Result<()> {
    let metadata =
        fs::symlink_metadata(target).with_context(|| format!("cannot inspect {target}"))?;
    if metadata.is_file() || metadata.is_symlink() {
        let rel = target
            .strip_prefix(root)
            .map_or_else(|_| target.to_path_buf(), Utf8Path::to_path_buf);
        if filter.matches(&rel) {
            results.push((target.to_path_buf(), rel));
        }
        return Ok(());
    }

    let mut walker = WalkBuilder::new(target.as_std_path());
    walker
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true);
    for entry in walker.build() {
        let entry = entry?;
        let is_file_or_symlink = entry
            .file_type()
            .is_some_and(|ft| ft.is_file() || ft.is_symlink());
        if !is_file_or_symlink {
            continue;
        }
        let abs = Utf8PathBuf::try_from(entry.into_path()).context("non-UTF-8 workspace path")?;
        let rel = abs
            .strip_prefix(root)
            .map_or_else(|_| abs.clone(), Utf8Path::to_path_buf);
        if filter.matches(&rel) {
            results.push((abs, rel));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use lintpile_files::FilesLinter;
    use lintpile_smells::SmellsLinter;
    use lintpile_vcs::FsProvider;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn offline_submission_matches_filesystem_without_editing_local_bytes() -> Result<()> {
        use lintpile_vcs::{Manifest, Submission};
        let dir = tempdir()?;
        let root = Utf8PathBuf::try_from(dir.path().to_owned())?;
        let name = "case with spaces.rs";
        let source = b"fn main() {}";
        let local = root.join(name);
        fs::write(&local, source)?;
        let fs_provider = FsProvider::new(root.clone());
        let engine = Engine::new(vec![Box::new(FilesLinter::new())]);
        let cfg = LintpileConfig::default();
        let options = RunOptions {
            no_cache: true,
            ..RunOptions::default()
        };
        let normalize = |result: RunResult| {
            result
                .diagnostics
                .into_iter()
                .map(|d| (d.rule_id, d.location.path, d.message))
                .collect::<Vec<_>>()
        };
        let full = normalize(engine.run(&root, &cfg, &fs_provider, &options)?);
        assert!(full.iter().any(|(id, _, _)| id == "files/final-newline"));
        fs::write(&local, "fn main() {}\n")?;
        let submission = Submission::from_manifests(
            &root,
            Manifest::new(),
            Manifest::from([(name.into(), source.to_vec())]),
        )?;
        let mut staged = RunOptions {
            change_scope: Some(ChangeScope::Staged),
            submission: Some(Arc::new(submission)),
            ..options
        };
        assert_eq!(
            normalize(engine.run(&root, &cfg, &fs_provider, &staged)?),
            full
        );
        staged.apply_fixes = true;
        assert!(engine.run(&root, &cfg, &fs_provider, &staged).is_err());
        assert_eq!(fs::read(local)?, b"fn main() {}\n");
        Ok(())
    }

    #[test]
    fn end_to_end_multi_pass_autofix_converges_cleanly() {
        let dir = tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();

        let sample = root.join("demo.rs");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        // Nested dbg!(dbg!(7)) requires 2 passes to converge cleanly!
        bytes.extend_from_slice(b"fn f() -> i32 {\r\n    dbg!(dbg!(7))\r\n}");
        fs::write(&sample, bytes).unwrap();

        let yaml = r"
id: smells/rust-dbg-macro
language: Rust
severity: warning
message: Avoid `dbg!`
rule:
  pattern: dbg!($$$EXPR)
fix: $$$EXPR
lintpile:
  safety: safe
";
        let engine = Engine::new(vec![
            Box::new(FilesLinter::new()),
            Box::new(SmellsLinter::from_yaml_str(yaml).unwrap()),
        ]);
        let vcs = FsProvider::new(root.clone());
        let cfg = LintpileConfig::default();

        let res = engine
            .run(
                &root,
                &cfg,
                &vcs,
                &RunOptions {
                    apply_fixes: true,
                    unsafe_fixes: true,
                    ..RunOptions::default()
                },
            )
            .unwrap();
        assert!(res.diagnostics.len() >= 4);
        assert!(res.metrics.fixes_applied > 0);
        assert_eq!(res.fix_summaries.len(), 1);
        assert!(res.fix_summaries[0].converged);
        assert!(res.fix_summaries[0].passes >= 2);

        let after = fs::read_to_string(&sample).unwrap();
        assert_eq!(after, "fn f() -> i32 {\n    7\n}\n");

        // Metamorphic post-fix parse validity: fixed Rust file must remain syntactically valid!
        assert_eq!(
            lintpile_smells::file_has_syntax_errors(Utf8Path::new("demo.rs"), &after),
            Some(false)
        );

        // Re-running should now be 100% clean and hit incremental cache on second run!
        let mut cached_cfg = cfg;
        cached_cfg.workspace.cache_dir = Some(root.join(".test-cache"));
        let verify1 = engine
            .run(&root, &cached_cfg, &vcs, &RunOptions::default())
            .unwrap();
        assert!(
            verify1.diagnostics.is_empty(),
            "leftover diags: {:?}",
            verify1.diagnostics
        );
        assert_eq!(verify1.metrics.cache_misses, 1);

        let verify2 = engine
            .run(&root, &cached_cfg, &vcs, &RunOptions::default())
            .unwrap();
        assert_eq!(verify2.metrics.cache_hits, 1);
    }

    #[test]
    fn metamorphic_trivia_invariance_lf_vs_crlf_preserves_yaml_diagnostics() {
        let yaml = r"
id: smells/rust-tautological-assert
language: Rust
severity: warning
message: Tautological assert
rule:
  pattern: assert_eq!($X, $X)
";
        let linter = SmellsLinter::from_yaml_str(yaml).unwrap();
        let cfg = LintpileConfig::default();
        let lf = FileContext::from_bytes(
            Utf8PathBuf::from("t.rs"),
            Utf8PathBuf::from("t.rs"),
            b"fn t() {\n    let a = 1;\n    assert_eq!(a, a);\n}\n".to_vec(),
        );
        let crlf = FileContext::from_bytes(
            Utf8PathBuf::from("t.rs"),
            Utf8PathBuf::from("t.rs"),
            b"fn t() {\r\n    let a = 1;\r\n    assert_eq!(a, a);\r\n}\r\n".to_vec(),
        );
        let d_lf = linter.check_file(&lf, &cfg);
        let d_crlf = linter.check_file(&crlf, &cfg);
        assert_eq!(d_lf.len(), 1);
        assert_eq!(d_crlf.len(), 1);
        assert_eq!(d_lf[0].rule_id, d_crlf[0].rule_id);
        assert_eq!(d_lf[0].location.line_col, d_crlf[0].location.line_col);
    }
}
