mod build_cs;
mod build_trial;
mod cargo;
mod rust_path;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use camino::Utf8PathBuf;
use globset::{Glob, GlobSet, GlobSetBuilder};
use lintpile_core::{
    Confidence, Diagnostic, FileContext, Hint, ImportMode, Linter, LintpileConfig, Location,
    RuleCategory, RuleMetadata, Severity, Span, WorkspaceContext,
};
use petgraph::algo::tarjan_scc;
use petgraph::graph::{DiGraph, NodeIndex};
use serde::Deserialize;

pub const LINTER_NAME: &str = "arch";

pub const RULE_FORBIDDEN_DEPENDENCY: &str = "arch/forbidden-dependency";
pub const RULE_NO_CIRCULAR_DEPENDENCIES: &str = "arch/no-circular-dependencies";
pub const RULE_FORBIDDEN_IMPORT: &str = "arch/forbidden-import";
pub const RULE_HIGH_COUPLING_NCCD: &str = "arch/high-coupling-nccd";
pub const RULE_UNSTABLE_DEPENDENCY: &str = "arch/unstable-dependency";

/// Cross-language repository architecture linter powered by `petgraph`.
///
/// Extracts dependency graphs from:
/// - Rust Cargo workspaces (`Cargo.toml`)
/// - Unreal Engine modules (`*.Build.cs` & `*.uplugin`)
/// - `Unity3D` Assembly Definitions (`*.asmdef`)
///
/// Enforces:
/// - Layer/module dependency boundaries (`arch/forbidden-dependency`)
/// - Acyclic dependency graphs via Tarjan's SCC (`arch/no-circular-dependencies`)
/// - John Lakos Normalized Cumulative Component Dependency (`arch/high-coupling-nccd`)
/// - Robert C. Martin Stable Dependencies Principle (`arch/unstable-dependency`)
/// - Scoped forbidden API/import invariants (`arch/forbidden-import`)
#[derive(Debug, Default)]
pub struct ArchLinter;

impl ArchLinter {
    pub fn new() -> Self {
        Self
    }
}

fn arch_meta(
    id: &str,
    name: &str,
    description: &str,
    default_severity: Severity,
    confidence: Confidence,
    tags: &[&str],
) -> RuleMetadata {
    RuleMetadata {
        id: id.to_string(),
        linter: LINTER_NAME.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        default_severity,
        category: RuleCategory::Architecture,
        confidence,
        fixable: false,
        tags: tags.iter().map(|t| (*t).to_string()).collect(),
        requires: BTreeMap::new(),
        docs_url: None,
    }
}

impl Linter for ArchLinter {
    fn expects_source(&self, path: &camino::Utf8Path, config: &LintpileConfig) -> bool {
        let cfg = &config.linters.arch;
        if cfg.enabled && self.is_workspace_manifest(path) && !ignored_assembly(path, config) {
            return true;
        }
        if build_trial::applies(path) {
            return cfg.enabled;
        }
        if !cfg.enabled || cfg.forbidden_imports.is_empty() {
            return false;
        }
        let normalized = path.as_str().replace('\\', "/");
        cfg.forbidden_imports
            .iter()
            .any(|rule| applies(&normalized, rule))
    }

    fn name(&self) -> &str {
        LINTER_NAME
    }

    fn rules(&self) -> Vec<RuleMetadata> {
        vec![
            arch_meta(
                build_trial::INVALID,
                "Valid build reuse trial",
                "Rejects incomplete or inconsistent evidence in `*.lintpile-build-trial.json`.",
                Severity::Error,
                Confidence::High,
                &["build", "evidence"],
            ),
            arch_meta(
                build_trial::STALE,
                "Stale build output after a tool or profile change",
                "Compares a recorded cache hit or skipped action with two clean builds of the changed input.",
                Severity::Error,
                Confidence::High,
                &["build", "dependencies", "cache"],
            ),
            arch_meta(
                RULE_FORBIDDEN_DEPENDENCY,
                "Enforce module/crate dependency boundaries",
                "Flags disallowed dependencies between architectural layers, Rust crates, Unreal modules (`.Build.cs`/`.uplugin`), or Unity assemblies (`.asmdef`).",
                Severity::Error,
                Confidence::High,
                &["architecture", "dependencies", "boundaries"],
            ),
            arch_meta(
                RULE_NO_CIRCULAR_DEPENDENCIES,
                "Forbid circular module/crate dependencies",
                "Detects dependency cycles across workspace crates/modules/assemblies using Tarjan's SCC algorithm.",
                Severity::Error,
                Confidence::High,
                &["architecture", "dependencies", "graph"],
            ),
            arch_meta(
                RULE_FORBIDDEN_IMPORT,
                "Forbid disallowed API or module imports in scoped paths",
                "Enforces path-scoped API boundaries configured in `[[linters.arch.forbidden_imports]]` (e.g. keeping rule crates pure without direct `std::fs`).",
                Severity::Error,
                Confidence::High,
                &["architecture", "boundaries", "multi-language"],
            ),
            arch_meta(
                RULE_HIGH_COUPLING_NCCD,
                "Lakos Normalized Cumulative Component Dependency (NCCD) budget",
                "Measures physical module coupling via John Lakos's CCD/NCCD metric to catch build-time and dependency explosions early.",
                Severity::Warning,
                Confidence::Medium,
                &["architecture", "metrics", "build-time", "lakos"],
            ),
            arch_meta(
                RULE_UNSTABLE_DEPENDENCY,
                "Stable Dependencies Principle (Robert C. Martin Instability)",
                "Warns when a stable foundation module (low Instability I) depends on a volatile leaf module (high Instability I).",
                Severity::Warning,
                Confidence::Medium,
                &["architecture", "metrics", "coupling", "martin"],
            ),
        ]
    }

    fn check_file(&self, ctx: &FileContext, config: &LintpileConfig) -> Vec<Diagnostic> {
        let cfg = &config.linters.arch;
        if !cfg.enabled || ctx.is_binary {
            return Vec::new();
        }
        let Some(text) = ctx.text() else {
            return Vec::new();
        };

        let mut diags = Vec::new();
        if build_trial::applies(&ctx.rel_path) {
            diags.extend(build_trial::check(ctx, text));
        }
        if cfg.forbidden_imports.is_empty() {
            return diags;
        }
        let norm_path = ctx.rel_path.as_str().replace('\\', "/");
        let matching_rules: Vec<_> = cfg
            .forbidden_imports
            .iter()
            .filter(|rule| applies(&norm_path, rule))
            .collect();
        if matching_rules.is_empty() {
            return diags;
        }
        // rule-source: arch/forbidden-import imports
        let (literal, paths): (Vec<_>, Vec<_>) = matching_rules
            .into_iter()
            .partition(|r| r.mode == ImportMode::Literal);
        if !paths.is_empty() {
            rust_path::check(ctx, text, &paths, &mut diags);
        }
        if literal.is_empty() {
            return diags;
        }
        let mut offset = 0usize;
        // lintpile-ignore-next-line[project/physical-line-syntax]: Literal mode explicitly matches once per non-comment line.
        for raw_line in text.split_inclusive('\n') {
            let line = raw_line.trim_end_matches(['\r', '\n']);
            if !is_comment_line(line) {
                scan_line_forbidden_imports(ctx, line, offset, &literal, &mut diags);
            }
            offset += raw_line.len();
        }
        diags
    }

    fn needs_workspace_manifest(&self, path: &camino::Utf8Path, config: &LintpileConfig) -> bool {
        config.linters.arch.enabled && self.is_workspace_manifest(path)
    }

    fn is_workspace_manifest(&self, path: &camino::Utf8Path) -> bool {
        path.file_name().is_some_and(|name| {
            name == "Cargo.toml"
                || name.ends_with(".asmdef")
                || name.ends_with(".Build.cs")
                || name.ends_with(".uplugin")
        })
    }

    fn check_workspace(&self, ctx: &WorkspaceContext, config: &LintpileConfig) -> Vec<Diagnostic> {
        let cfg = &config.linters.arch;
        if !cfg.enabled {
            return Vec::new();
        }
        let modules = load_workspace_module_deps(ctx, config);
        if modules.is_empty() {
            return Vec::new();
        }

        let mut diags = Vec::new();
        check_dependency_boundaries(&modules, &cfg.boundaries, &mut diags);
        let (graph, nodes) = build_module_graph(&modules);

        if cfg.check_circular_dependencies {
            check_dependency_cycles(&graph, &modules, &mut diags);
        }
        // Positive edges still stand, but ratios depend on the missing modules.
        if ctx.files.iter().any(|f| {
            !f.metadata.is_symlink
                && f.metadata.size > config.workspace.max_text_read_bytes
                && self.is_workspace_manifest(&f.rel_path)
                && !ignored_assembly(&f.rel_path, config)
        }) {
            return diags;
        }
        if let Some(max_nccd) = cfg.max_nccd {
            check_lakos_nccd_budget(&graph, max_nccd, &mut diags);
        }
        if cfg.check_stable_dependencies {
            check_martin_stability(&graph, &nodes, &modules, &mut diags);
        }
        diags
    }
}

fn is_comment_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("--")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
}

fn scan_line_forbidden_imports(
    ctx: &FileContext,
    line: &str,
    offset: usize,
    rules: &[&lintpile_core::ForbiddenImportRule],
    diags: &mut Vec<Diagnostic>,
) {
    for rule in rules {
        for pat in &rule.patterns {
            let Some(pos) = line.find(pat.as_str()) else {
                continue;
            };
            let span = Span::new(offset + pos, offset + pos + pat.len());
            diags.push(import_diagnostic(ctx, rule, pat, span, line));
        }
    }
}

fn applies(path: &str, rule: &lintpile_core::ForbiddenImportRule) -> bool {
    (rule.mode == ImportMode::Literal
        || camino::Utf8Path::new(path)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("rs")))
        && path_matches(path, &rule.files, &rule.exclude)
}

fn import_diagnostic(
    ctx: &FileContext,
    rule: &lintpile_core::ForbiddenImportRule,
    pat: &str,
    span: Span,
    context: &str,
) -> Diagnostic {
    let loc = Location::file(ctx.rel_path.clone()).with_span(span, ctx.line_col(span.start));
    let mut diag = Diagnostic::new(
        RULE_FORBIDDEN_IMPORT,
        LINTER_NAME,
        Severity::Error,
        format!("{} (matched `{pat}`)", rule.message),
        loc,
    )
    .with_category(RuleCategory::Architecture)
    .with_confidence(Confidence::High)
    .with_context_fingerprint(context);
    if let Some(hint_msg) = &rule.hint {
        diag = diag.with_hint(Hint::new(hint_msg.clone()));
    }
    diag
}

// rule-source: arch/forbidden-dependency edges
fn check_dependency_boundaries(
    modules: &BTreeMap<String, ModuleDepInfo>,
    boundaries: &[lintpile_core::DependencyBoundary],
    diags: &mut Vec<Diagnostic>,
) {
    for boundary in boundaries {
        let from_matcher = Glob::new(&boundary.from).ok().map(|g| g.compile_matcher());
        let forbid_set = build_set(&boundary.forbid);
        let (Some(from_m), Some(forbid_m)) = (from_matcher, forbid_set) else {
            continue;
        };

        for (mod_name, info) in modules.iter().filter(|(name, _)| from_m.is_match(name)) {
            for dep in info.deps.iter().filter(|dep| forbid_m.is_match(dep)) {
                let reason = boundary
                    .reason
                    .as_deref()
                    .unwrap_or("violates configured architectural layer boundary");
                let hint_text = boundary.hint.clone().unwrap_or_else(|| {
                    format!(
                        "Remove `{dep}` from `{}` or extract shared types into a lower-layer module.",
                        info.manifest_path
                    )
                });
                let mut diag = Diagnostic::new(
                    RULE_FORBIDDEN_DEPENDENCY,
                    LINTER_NAME,
                    Severity::Error,
                    format!("module `{mod_name}` must not depend on `{dep}`: {reason}"),
                    info.locations
                        .get(dep)
                        .cloned()
                        .unwrap_or_else(|| Location::file(info.manifest_path.clone())),
                )
                .with_category(RuleCategory::Architecture)
                .with_confidence(Confidence::High)
                .with_hint(Hint::new(hint_text));
                if let Some(target) = modules.get(dep) {
                    diag = diag.with_related(
                        Location::file(target.manifest_path.clone()),
                        "dependency target",
                    );
                }
                // A root-only edit can change the edge without touching either package.
                if let Some(root) = info.inherited.get(dep) {
                    diag = diag.with_related(Location::file(root.clone()), "workspace dependency");
                }
                diags.push(diag);
            }
        }
    }
}

fn build_module_graph(
    modules: &BTreeMap<String, ModuleDepInfo>,
) -> (DiGraph<String, ()>, BTreeMap<String, NodeIndex>) {
    let mut graph = DiGraph::<String, ()>::new();
    let mut nodes = BTreeMap::new();
    for name in modules.keys() {
        nodes.insert(name.clone(), graph.add_node(name.clone()));
    }
    for (name, info) in modules {
        if let Some(&from_idx) = nodes.get(name) {
            for dep in &info.deps {
                if let Some(&to_idx) = nodes.get(dep) {
                    graph.add_edge(from_idx, to_idx, ());
                }
            }
        }
    }
    (graph, nodes)
}

// rule-source: arch/no-circular-dependencies tarjan
fn check_dependency_cycles(
    graph: &DiGraph<String, ()>,
    modules: &BTreeMap<String, ModuleDepInfo>,
    diags: &mut Vec<Diagnostic>,
) {
    for scc in tarjan_scc(graph).into_iter().filter(|c| c.len() > 1) {
        let mut names: Vec<String> = scc
            .iter()
            .filter_map(|idx| graph.node_weight(*idx).cloned())
            .collect();
        names.sort();
        let primary = &names[0];
        let manifest_path = modules.get(primary).map_or_else(
            || Utf8PathBuf::from("Cargo.toml"),
            |i| i.manifest_path.clone(),
        );
        let mut diag = Diagnostic::new(
            RULE_NO_CIRCULAR_DEPENDENCIES,
            LINTER_NAME,
            Severity::Error,
            format!(
                "circular dependency cycle detected; group members: {}",
                names.join(", ")
            ),
            Location::file(manifest_path),
        )
        .with_category(RuleCategory::Architecture)
        .with_confidence(Confidence::High)
        .with_hint(
            Hint::new(
                "Break the cycle by extracting shared interfaces/traits into a lower-layer module.",
            )
            .with_steps([
                "Trace dependencies within this group to find which types the modules share.",
                "Move those types into a shared core module that both depend on.",
            ]),
        );
        for other in &names[1..] {
            if let Some(other_info) = modules.get(other) {
                diag = diag.with_related(
                    Location::file(other_info.manifest_path.clone()),
                    "Member of the same cyclic dependency group",
                );
            }
        }
        diags.push(diag);
    }
}

fn check_lakos_nccd_budget(
    graph: &DiGraph<String, ()>,
    max_nccd: f64,
    diags: &mut Vec<Diagnostic>,
) {
    if graph.node_count() < 4 {
        return;
    }
    let (ccd, nccd) = compute_lakos_nccd(graph);
    if nccd > max_nccd {
        diags.push(
            Diagnostic::new(
                RULE_HIGH_COUPLING_NCCD,
                LINTER_NAME,
                Severity::Warning,
                format!(
                    "workspace physical coupling NCCD = {nccd:.2} (CCD = {ccd} across {} modules) exceeds budget {max_nccd:.2}",
                    graph.node_count()
                ),
                Location::file(Utf8PathBuf::from(".")),
            )
            .with_category(RuleCategory::Architecture)
            .with_confidence(Confidence::Medium)
            .with_hint(
                Hint::new("Flatten deep transitive dependency chains to keep incremental build and recook times fast.")
                    .with_steps([
                        "Identify modules with the highest transitive dependency count (CD).",
                        "Demote shared interfaces to leaf core modules and break unnecessary transitive re-exports.",
                    ]),
            ),
        );
    }
}

fn check_martin_stability(
    graph: &DiGraph<String, ()>,
    nodes: &BTreeMap<String, NodeIndex>,
    modules: &BTreeMap<String, ModuleDepInfo>,
    diags: &mut Vec<Diagnostic>,
) {
    let instability = compute_martin_instability(graph);
    for (name, info) in modules {
        let Some(&from_idx) = nodes.get(name) else {
            continue;
        };
        let from_i = instability.get(&from_idx).copied().unwrap_or(0.5);
        if from_i > 0.3 {
            continue;
        }
        for dep in &info.deps {
            let Some(&to_idx) = nodes.get(dep) else {
                continue;
            };
            let to_i = instability.get(&to_idx).copied().unwrap_or(0.5);
            if to_i >= 0.8 {
                diags.push(
                    Diagnostic::new(
                        RULE_UNSTABLE_DEPENDENCY,
                        LINTER_NAME,
                        Severity::Warning,
                        format!(
                            "stable module `{name}` (I={from_i:.2}) depends on volatile module `{dep}` (I={to_i:.2})"
                        ),
                        Location::file(info.manifest_path.clone()),
                    )
                    .with_related(Location::file(modules[dep].manifest_path.clone()), "dependency target")
                    .with_category(RuleCategory::Architecture)
                    .with_confidence(Confidence::Medium)
                    .with_hint(Hint::new(
                        "Follow the Stable Dependencies Principle: depend in the direction of stability, or invert the dependency via an interface trait.",
                    )),
                );
            }
        }
    }
}

/// Computes John Lakos's `(CCD, NCCD)` over the directed module graph.
/// `CCD` = sum over all nodes `v` of `|Reachable(v)|` (including `v` itself).
/// `NCCD` = `CCD / CCD_balanced_binary_tree(N)`.
#[allow(clippy::cast_precision_loss)]
// rule-source: arch/high-coupling-nccd lakos
pub fn compute_lakos_nccd(graph: &DiGraph<String, ()>) -> (usize, f64) {
    let n = graph.node_count();
    if n == 0 {
        return (0, 0.0);
    }

    let mut ccd = 0usize;
    for start in graph.node_indices() {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        visited.insert(start);
        queue.push_back(start);
        while let Some(curr) = queue.pop_front() {
            for next in graph.neighbors(curr) {
                if visited.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        ccd += visited.len();
    }

    let ccd_bal = balanced_binary_tree_ccd(n);
    let nccd = if ccd_bal == 0.0 {
        0.0
    } else {
        (ccd as f64) / ccd_bal
    };
    (ccd, nccd)
}

#[allow(clippy::cast_precision_loss)]
fn balanced_binary_tree_ccd(n: usize) -> f64 {
    if n <= 1 {
        return n as f64;
    }
    // Exact Lakos formula for a complete binary tree of size N: (N + 1) * log2(N + 1) - N
    let nf = n as f64;
    ((nf + 1.0) * (nf + 1.0).log2() - nf).max(1.0)
}

/// Computes Robert C. Martin's Instability `I = Ce / (Ca + Ce)` per node.
#[allow(clippy::cast_precision_loss)]
// rule-source: arch/unstable-dependency martin
pub fn compute_martin_instability(graph: &DiGraph<String, ()>) -> BTreeMap<NodeIndex, f64> {
    let mut out = BTreeMap::new();
    for node in graph.node_indices() {
        let ce = graph
            .neighbors_directed(node, petgraph::Direction::Outgoing)
            .count();
        let ca = graph
            .neighbors_directed(node, petgraph::Direction::Incoming)
            .count();
        let total = ca + ce;
        let i = if total == 0 {
            0.0
        } else {
            (ce as f64) / (total as f64)
        };
        out.insert(node, i);
    }
    out
}

#[derive(Debug)]
struct ModuleDepInfo {
    manifest_path: Utf8PathBuf,
    deps: BTreeSet<String>,
    locations: BTreeMap<String, Location>,
    inherited: BTreeMap<String, Utf8PathBuf>,
}

#[derive(Debug, Deserialize)]
struct UnityAsmdef {
    name: String,
    #[serde(default)]
    references: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct UnrealPluginDescriptor {
    #[serde(default, rename = "Plugins")]
    plugins: Vec<UnrealPluginRef>,
}

#[derive(Debug, Deserialize)]
struct UnrealPluginRef {
    #[serde(rename = "Name")]
    name: String,
    #[serde(default = "default_true", rename = "Enabled")]
    enabled: bool,
}

fn default_true() -> bool {
    true
}

/// Polyglot workspace module extractor supporting Rust `Cargo.toml`, Unity `*.asmdef`,
/// and Unreal `*.Build.cs` & `*.uplugin`.
fn load_workspace_module_deps(
    ctx: &WorkspaceContext,
    config: &LintpileConfig,
) -> BTreeMap<String, ModuleDepInfo> {
    let mut out = cargo::modules(ctx, config);
    for file in &ctx.files {
        let path = &file.rel_path;
        if path.file_name() == Some("Cargo.toml")
            || !ArchLinter.is_workspace_manifest(path)
            || ignored_assembly(path, config)
        {
            continue;
        }
        let Some(text) = ctx.read_text(file, config) else {
            continue;
        };
        if let Some((name, info)) = parse_module_manifest(path, &text) {
            out.insert(name, info);
        }
    }
    out
}

fn ignored_assembly(path: &camino::Utf8Path, config: &LintpileConfig) -> bool {
    let mut parts = path.iter();
    path.extension() == Some("asmdef")
        && matches!(parts.next(), Some("Assets" | "Packages"))
        && parts.any(|part| part.ends_with('~'))
        && config.targets.iter().any(|(key, value)| {
            key.eq_ignore_ascii_case("unity")
                && lintpile_core::version::unity_release(value).is_some()
        })
}

fn parse_module_manifest(
    rel_path: &camino::Utf8Path,
    text: &str,
) -> Option<(String, ModuleDepInfo)> {
    let fname = rel_path.file_name()?;
    let mut locations = BTreeMap::new();
    let (name, deps) = if let Some(module) = fname.strip_suffix(".Build.cs") {
        locations = build_cs::dependencies(text, rel_path)?;
        (module.to_owned(), locations.keys().cloned().collect())
    } else if fname.ends_with(".asmdef") {
        let parsed = serde_json::from_str::<UnityAsmdef>(text).ok()?;
        (parsed.name, parsed.references.into_iter().collect())
    } else {
        let plugin = fname.strip_suffix(".uplugin")?;
        let parsed = serde_json::from_str::<UnrealPluginDescriptor>(text).ok()?;
        let deps = parsed
            .plugins
            .into_iter()
            .filter(|p| p.enabled)
            .map(|p| p.name)
            .collect();
        (plugin.to_owned(), deps)
    };
    Some((
        name,
        ModuleDepInfo {
            manifest_path: rel_path.to_owned(),
            deps,
            locations,
            inherited: BTreeMap::new(),
        },
    ))
}

fn build_set(patterns: &[String]) -> Option<GlobSet> {
    if patterns.is_empty() {
        return None;
    }
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        if let Ok(g) = Glob::new(p) {
            b.add(g);
        }
    }
    b.build().ok()
}

fn path_matches(norm_path: &str, includes: &[String], excludes: &[String]) -> bool {
    if let Some(ex) = build_set(excludes) {
        if ex.is_match(norm_path) {
            return false;
        }
    }
    if let Some(inc) = build_set(includes) {
        return inc.is_match(norm_path);
    }
    false
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use lintpile_core::{
        DependencyBoundary, FileMetadata, ForbiddenImportRule, MemoryReadOnlyFs,
        WorkspaceFileSummary,
    };

    use super::*;

    fn workspace(inputs: impl IntoIterator<Item = (&'static str, Vec<u8>)>) -> WorkspaceContext {
        let mut mem = MemoryReadOnlyFs::new();
        let files = inputs
            .into_iter()
            .map(|(path, bytes)| {
                let size = bytes.len();
                let metadata = FileMetadata {
                    size: size as u64,
                    ..FileMetadata::default()
                };
                mem.insert(path, bytes, metadata.clone());
                WorkspaceFileSummary {
                    abs_path: path.into(),
                    rel_path: path.into(),
                    is_binary: false,
                    size,
                    metadata,
                }
            })
            .collect();
        WorkspaceContext {
            root: ".".into(),
            files,
            fs: Arc::new(mem),
        }
    }

    #[test]
    fn disabled_architecture_does_not_request_graph_inputs() {
        let mut cfg = LintpileConfig::default();
        let path = camino::Utf8Path::new("A.asmdef");
        assert!(ArchLinter.needs_workspace_manifest(path, &cfg));
        cfg.linters.arch.enabled = false;
        assert!(!ArchLinter.needs_workspace_manifest(path, &cfg));
    }

    #[test]
    fn every_graph_reader_requires_the_complete_manifest() {
        let mut cfg = LintpileConfig::default();
        for (path, text) in [
            ("Cargo.toml", "[package]\nname='A'"),
            ("A.uplugin", r#"{"Plugins":[]}"#),
            ("A.asmdef", r#"{"name":"A"}"#),
            ("A.Build.cs", "class A {}"),
        ] {
            let ws = workspace([(path, text.as_bytes().to_vec())]);
            cfg.workspace.max_text_read_bytes = text.len() as u64;
            assert!(
                load_workspace_module_deps(&ws, &cfg).contains_key("A"),
                "{path}"
            );
            cfg.workspace.max_text_read_bytes -= 1;
            assert!(load_workspace_module_deps(&ws, &cfg).is_empty(), "{path}");
        }
    }

    #[test]
    fn partial_graph_preserves_cycles_but_not_graph_wide_ratios() {
        let ws = workspace([
            ("A.asmdef", br#"{"name":"A","references":["B"]}"#.to_vec()),
            ("B.asmdef", br#"{"name":"B","references":["A"]}"#.to_vec()),
            ("C.asmdef", br#"{"name":"C"}"#.to_vec()),
            ("D.asmdef", br#"{"name":"D"}"#.to_vec()),
            ("Assets/Tools~/E.asmdef", vec![b' '; 65]),
        ]);
        let mut cfg = LintpileConfig::default();
        cfg.linters.arch.max_nccd = Some(0.0);
        cfg.workspace.max_text_read_bytes = 64;
        let ids = |cfg: &LintpileConfig| {
            ArchLinter
                .check_workspace(&ws, cfg)
                .into_iter()
                .map(|d| d.rule_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&cfg), [RULE_NO_CIRCULAR_DEPENDENCIES]);
        cfg.targets.insert("unity".into(), "2022.3.1f1".into());
        assert_eq!(
            ids(&cfg),
            [RULE_NO_CIRCULAR_DEPENDENCIES, RULE_HIGH_COUPLING_NCCD]
        );
        assert!(!ArchLinter.expects_source(&ws.files[4].rel_path, &cfg));
    }

    #[test]
    fn skipped_inner_workspace_cannot_resolve_an_outer_alias() {
        let ws = workspace([
            (
                "Cargo.toml",
                b"[workspace.dependencies]\nlib={package='Outer'}".to_vec(),
            ),
            (
                "game/Cargo.toml",
                format!("[workspace.dependencies]\nlib={{package='Inner'}}{:80}", "").into_bytes(),
            ),
            (
                "game/client/Cargo.toml",
                b"[package]\nname='client'\n[dependencies]\nlib.workspace=true".to_vec(),
            ),
        ]);
        let mut cfg = LintpileConfig::default();
        assert!(cargo::modules(&ws, &cfg)["client"].deps.contains("Inner"));
        cfg.workspace.max_text_read_bytes = 64;
        assert!(cargo::modules(&ws, &cfg)["client"].deps.is_empty());
    }

    #[test]
    fn detects_layer_boundary_violation_and_cycles() {
        let a_toml = b"[package]\nname = \"crate-a\"\n[dependencies]\ncrate-b = \"0.1\"\n".to_vec();
        let b_toml = b"[package]\nname = \"crate-b\"\n[dependencies]\ncrate-a = \"0.1\"\n".to_vec();
        let ws = workspace([
            ("crates/a/Cargo.toml", a_toml),
            ("crates/b/Cargo.toml", b_toml),
        ]);
        let mut cfg = LintpileConfig::default();
        cfg.linters.arch.boundaries.push(DependencyBoundary {
            from: "crate-a".to_string(),
            forbid: vec!["crate-b".to_string()],
            reason: Some("lower layer cannot depend on upper layer".to_string()),
            hint: None,
        });

        let diags = ArchLinter::new().check_workspace(&ws, &cfg);
        assert!(diags.iter().any(|d| d.rule_id == RULE_FORBIDDEN_DEPENDENCY));
        assert!(diags
            .iter()
            .any(|d| d.rule_id == RULE_NO_CIRCULAR_DEPENDENCIES));
    }

    #[test]
    fn parses_unreal_build_cs_and_unity_asmdef_boundaries() {
        let ue_cs = br#"
public class MyGameRuntime : ModuleRules {
    public MyGameRuntime(ReadOnlyTargetRules Target) : base(Target) {
        PublicDependencyModuleNames.AddRange(new string[] { "Core", "UnrealEd" });
    }
}
"#
        .to_vec();
        let unity_asm = br#"{ "name": "Game.Runtime", "references": ["Game.Editor"] }"#.to_vec();

        let ws = workspace([
            ("Source/MyGameRuntime/MyGameRuntime.Build.cs", ue_cs),
            ("Assets/Runtime/Game.Runtime.asmdef", unity_asm),
        ]);
        let mut cfg = LintpileConfig::default();
        cfg.linters.arch.boundaries.push(DependencyBoundary {
            from: "*Runtime*".into(),
            forbid: vec!["UnrealEd".into(), "*Editor*".into()],
            reason: Some("Runtime modules must not depend on Editor modules".into()),
            hint: None,
        });

        let diags = ArchLinter::new().check_workspace(&ws, &cfg);
        let hits: Vec<_> = diags
            .iter()
            .filter(|d| d.rule_id == RULE_FORBIDDEN_DEPENDENCY)
            .collect();
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn detects_forbidden_direct_fs_import_in_rule_crate() {
        let mut cfg = LintpileConfig::default();
        cfg.linters
            .arch
            .forbidden_imports
            .push(ForbiddenImportRule {
                mode: ImportMode::Literal,
                name: Some("no-direct-fs".into()),
                files: vec!["crates/lintpile-files/src/**".into()],
                exclude: vec![],
                patterns: vec!["std::fs".into()],
                message: "Rule crates must not call std::fs directly".into(),
                hint: Some("Use FileContext or WorkspaceContext.fs instead.".into()),
            });

        let src = b"// docs mention std::fs\nfn bad() { let _ = std::fs::read(\"x\"); }\n";
        let ctx = FileContext::from_bytes(
            Utf8PathBuf::from("crates/lintpile-files/src/lib.rs"),
            Utf8PathBuf::from("crates/lintpile-files/src/lib.rs"),
            src.to_vec(),
        );
        let diags = ArchLinter::new().check_file(&ctx, &cfg);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].rule_id, RULE_FORBIDDEN_IMPORT);
        assert_eq!(diags[0].location.line_col.map(|l| l.line), Some(2));
    }

    #[test]
    fn lakos_nccd_and_martin_instability_compute_expected_metrics() {
        // Complete chain A -> B -> C -> D has high CCD = 4+3+2+1 = 10
        let mut graph = DiGraph::<String, ()>::new();
        let mod_a = graph.add_node("A".into());
        let mod_b = graph.add_node("B".into());
        let mod_c = graph.add_node("C".into());
        let mod_d = graph.add_node("D".into());
        graph.add_edge(mod_a, mod_b, ());
        graph.add_edge(mod_b, mod_c, ());
        graph.add_edge(mod_c, mod_d, ());

        let (ccd, nccd) = compute_lakos_nccd(&graph);
        assert_eq!(ccd, 10);
        assert!(nccd > 1.2);

        let inst = compute_martin_instability(&graph);
        assert!((inst[&mod_a] - 1.0).abs() < f64::EPSILON); // leaf caller: Ce=1, Ca=0 -> I=1.0
        assert!((inst[&mod_d] - 0.0).abs() < f64::EPSILON); // pure foundation: Ce=0, Ca=1 -> I=0.0
    }
}
