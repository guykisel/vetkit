//! Cross-language code smells: structural patterns, native checks and clones.

mod audit;
mod fix;
mod godot;
mod identifiers;
mod literal_ids;
pub use identifiers::IdentifierLinter;
mod scan;
mod schema_paths;
mod state_keys;
pub use godot::GodotLinter;
pub use state_keys::StateKeysLinter;
pub mod clones;
mod patterns;
mod placeholder;
mod python_debugger;
pub mod structural;
mod utilities;
use utilities::Utilities;

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::fs;

use aho_corasick::AhoCorasick;
use anyhow::{Context, Result};
use ast_grep_config::{from_multiple, RuleConfig, SerializableRuleConfig, Severity as SgSeverity};
use ast_grep_core::Language;
use ast_grep_language::{LanguageExt, SupportLang};
use camino::{Utf8Path, Utf8PathBuf};
use lintpile_core::{
    collect_files_recursive, targets_satisfy, Confidence, Diagnostic, FileContext, FixSafety, Hint,
    Linter, LintpileConfig, PathFilter, RuleCategory, RuleMetadata, Severity, Span,
    WorkspaceContext, YamlLinterConfig,
};
use serde::Deserialize;
use tracing::debug;

pub const LINTER_NAME: &str = "yaml";
pub const RULE_AI_PLACEHOLDER_COMMENT: &str = "smells/ai-placeholder-comment";

/// Optional lintpile-specific metadata block inside any YAML structural rule file.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LintpileRuleExt {
    pub safety: Option<FixSafety>,
    pub category: Option<RuleCategory>,
    pub confidence: Option<Confidence>,
    pub tags: Vec<String>,
    /// Target language/engine version requirements (e.g. `{ python: ">=3.8", unreal: ">=5.4" }`).
    pub requires: BTreeMap<String, String>,
    /// Optional literal trigger strings for fast Aho-Corasick pre-filtering before AST matching.
    pub triggers: Vec<String>,
    pub hint: Option<Hint>,
}

/// Companion header deserialized alongside `ast-grep-config` so lintpile-specific metadata
/// (fix safety tier, category, confidence, version gates, hints) works cleanly in YAML rules.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RuleExtEnvelope {
    id: String,
    lintpile: Option<LintpileRuleExt>,
    files: Vec<String>,
    ignores: Vec<String>,
}

struct CompiledYamlRule {
    definition: serde_yaml::Value,
    origins: Vec<String>,
    changed_override: bool,
    config: RuleConfig<SupportLang>,
    ext: LintpileRuleExt,
    path_filter: PathFilter,
    /// Optional Aho-Corasick pre-filter; if `Some`, the file must contain at least one trigger.
    prefilter: Option<AhoCorasick>,
}

// Tiled uses .tsx for XML tilesets. A bare <tileset /> can also be valid JSX.
fn is_xml_tsx(path: &Utf8Path, text: &str) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tsx"))
        && text
            .trim_start_matches('\u{feff}')
            .trim_start()
            .strip_prefix("<?xml")
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

/// Resolves the `tree-sitter` language for a file, upgrading ambiguous `.h` headers
/// to `Cpp` when C++/Unreal syntax or `[targets]` indicate C++.
fn detect_ast_lang(
    rel_path: &Utf8Path,
    text: &str,
    config: &LintpileConfig,
) -> Option<SupportLang> {
    if is_xml_tsx(rel_path, text) {
        return None;
    }
    let lang = SupportLang::from_path(rel_path.as_std_path()).or_else(|| {
        if rel_path.extension().is_some() {
            return None;
        }
        let mut words = text.lines().next()?.strip_prefix("#!")?.split_whitespace();
        let executable = Utf8Path::new(words.next()?).file_name()?;
        let interpreter = if executable == "env" {
            words.find(|word| *word != "-S")?
        } else {
            executable
        };
        match interpreter {
            "bash" | "sh" => Some(SupportLang::Bash),
            "python" | "python3" => Some(SupportLang::Python),
            name if name.strip_prefix("python3.").is_some_and(|version| {
                version
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
            }) =>
            {
                Some(SupportLang::Python)
            }
            "lua" => Some(SupportLang::Lua),
            _ => None,
        }
    })?;
    if lang == SupportLang::C
        && rel_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("h"))
        && is_cpp_header(text, config)
    {
        return Some(SupportLang::Cpp);
    }
    Some(lang)
}

fn is_cpp_header(text: &str, config: &LintpileConfig) -> bool {
    const CPP_HEADER_MARKERS: &[&str] = &[
        "class ",
        "namespace ",
        "using namespace",
        "template<",
        "template <",
        "UCLASS",
        "USTRUCT",
        "GENERATED_BODY",
        "nullptr",
        "public:",
        "private:",
        "protected:",
        "::",
    ];
    config
        .targets
        .keys()
        .any(|k| k.eq_ignore_ascii_case("cpp") || k.eq_ignore_ascii_case("unreal"))
        || CPP_HEADER_MARKERS.iter().any(|m| text.contains(m))
}

/// Non-overlapping source ranges for advisory machine paths, in byte order.
pub fn path_example_spans(ctx: &FileContext, config: &LintpileConfig) -> Option<Vec<Span>> {
    syntax_spans(ctx, config, SpanScope::PathExamples)
}

#[derive(Clone, Copy)]
enum SpanScope {
    Comments,
    PathExamples,
}

fn rust_test_item(
    node: &ast_grep_core::Node<'_, ast_grep_core::tree_sitter::StrDoc<SupportLang>>,
) -> bool {
    let is_function = node.kind() == "function_item";
    if !is_function && node.kind() != "mod_item" {
        return false;
    }
    node.prev_all()
        .take_while(|prev| {
            matches!(
                prev.kind().as_ref(),
                "attribute_item" | "line_comment" | "block_comment"
            )
        })
        .filter(|prev| prev.kind() == "attribute_item")
        .any(|attr| {
            let compact: String = attr.text().split_whitespace().collect();
            compact == "#[cfg(test)]" || (is_function && compact == "#[test]")
        })
}

fn syntax_spans(ctx: &FileContext, config: &LintpileConfig, scope: SpanScope) -> Option<Vec<Span>> {
    let text = ctx.text()?;
    let lang = detect_ast_lang(&ctx.rel_path, text, config)?;
    let tree = lang.ast_grep(text);
    if matches!(scope, SpanScope::PathExamples)
        && lang == SupportLang::Json
        && ctx.rel_path.extension() == Some("json")
    {
        return Some(schema_paths::descriptions(&tree.root(), text));
    }
    let rust_examples = matches!(scope, SpanScope::PathExamples) && lang == SupportLang::Rust;
    Some(collect_syntax_spans(tree.root(), rust_examples))
}

fn collect_syntax_spans(
    root: ast_grep_core::Node<'_, ast_grep_core::tree_sitter::StrDoc<SupportLang>>,
    rust_examples: bool,
) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        let kind = node.kind();
        if kind == "comment"
            || kind.ends_with("_comment")
            || (rust_examples && rust_test_item(&node))
        {
            let range = node.range();
            spans.push(Span::new(range.start, range.end));
        } else {
            pending.extend(node.children());
        }
    }
    // The stack visits the last sibling first.
    spans.reverse();
    spans
}

/// Checks whether a `tree-sitter`-supported file contains any parse/syntax `ERROR` nodes.
/// Used for metamorphic post-fix parse validity testing (`fix` must never introduce syntax errors).
pub fn file_has_syntax_errors(rel_path: &Utf8Path, text: &str) -> Option<bool> {
    let lang = SupportLang::from_path(rel_path.as_std_path())?;
    let grep = lang.ast_grep(text);
    Some(node_has_error(&grep.root()))
}

fn node_has_error(
    node: &ast_grep_core::Node<'_, ast_grep_core::tree_sitter::StrDoc<SupportLang>>,
) -> bool {
    node.dfs()
        .any(|child| child.is_error() || child.is_missing())
}

/// Assemble the same enabled pack for the umbrella and standalone binaries.
/// The app rejects explicit YAML options when no YAML linter is registered.
pub fn configured_linters(root: &Utf8Path, cfg: &LintpileConfig) -> Result<Vec<Box<dyn Linter>>> {
    if !cfg.linters.yaml.enabled {
        anyhow::ensure!(
            cfg.linters.identifiers.is_empty(),
            "linters.identifiers requires a build with the YAML linter enabled"
        );
        return Ok(Vec::new());
    }
    Ok(vec![
        Box::new(SmellsLinter::load_configured(root, &cfg.linters.yaml)?),
        Box::new(GodotLinter::new(cfg)),
        Box::new(StateKeysLinter::new(cfg)?),
        Box::new(IdentifierLinter::new(cfg)?),
    ])
}

/// Declarative structural rule engine powered by `ast-grep-core` + `ast-grep-config` + `tree-sitter`,
/// plus polyglot structural smells (Cognitive Complexity, God Class, Complex Config, Stringly-Typed
/// Branching, and Winnowing clone detection).
pub struct SmellsLinter {
    rules: Vec<CompiledYamlRule>,
    source_hash: String,
    builtins: bool,
}

fn yaml_paths(abs_dir: &Utf8Path) -> Result<Vec<std::path::PathBuf>> {
    let mut yaml_files = Vec::new();
    let is_yaml = |path: &std::path::Path| {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"))
    };
    if abs_dir.is_file() {
        anyhow::ensure!(
            is_yaml(abs_dir.as_std_path()),
            "expected YAML file: {abs_dir}"
        );
        yaml_files.push(abs_dir.as_std_path().to_owned());
    } else {
        collect_files_recursive(abs_dir.as_std_path(), &is_yaml, &mut yaml_files)?;
    }
    yaml_files.sort();
    Ok(yaml_files)
}

fn check_overrides(rules: &BTreeMap<String, CompiledYamlRule>, allowed: &[String]) -> Result<()> {
    for (id, rule) in rules {
        anyhow::ensure!(
            rule.origins.len() == 1 || allowed.contains(id),
            "override of '{id}' is not in linters.yaml.allowed_overrides (sources: {})",
            rule.origins.join(", ")
        );
    }
    Ok(())
}

impl SmellsLinter {
    /// Loads embedded built-in YAML rules (when `use_builtins` is true) plus any on-disk `.yaml`/`.yml`
    /// rules from directories or individual files. Later sources override earlier IDs.
    pub fn load_with_builtins(
        root: &Utf8Path,
        use_builtins: bool,
        rule_dirs: &[Utf8PathBuf],
    ) -> Result<Self> {
        Self::load_configured(
            root,
            &YamlLinterConfig {
                use_builtins,
                rule_dirs: rule_dirs.to_vec(),
                ..YamlLinterConfig::default()
            },
        )
    }

    /// Load layers in order, checking required packs before any cached results can be used.
    pub fn load_configured(root: &Utf8Path, config: &YamlLinterConfig) -> Result<Self> {
        for dir in &config.required_rule_dirs {
            anyhow::ensure!(
                config.enabled && !dir.as_str().is_empty() && config.rule_dirs.contains(dir),
                "required YAML rule directory '{dir}' must be in rule_dirs with YAML enabled"
            );
        }
        let mut inputs = blake3::Hasher::new();
        let globals = Utilities::embedded(&mut inputs)?;
        let mut by_id: BTreeMap<String, CompiledYamlRule> = BTreeMap::new();

        if config.use_builtins {
            inputs.update(b"python-debugger-call:v1");
            for (name, content) in patterns::RULE_FILES
                .iter()
                .chain(lintpile_unreal_patterns::RULE_FILES)
            {
                inputs.update(blake3::hash(content.as_bytes()).as_bytes());
                let loaded = parse_yaml_rule_file(content, &globals)
                    .with_context(|| format!("failed to parse embedded built-in rule `{name}`"))?;
                for mut rule in loaded {
                    rule.origins.push(format!("builtin:{name}"));
                    anyhow::ensure!(
                        !by_id.contains_key(&rule.config.id),
                        "duplicate embedded rule ID '{}' in {name}",
                        rule.config.id
                    );
                    by_id.insert(rule.config.id.clone(), rule);
                }
            }
        }

        for dir in &config.rule_dirs {
            let abs_dir = if dir.is_absolute() {
                dir.clone()
            } else {
                root.join(dir)
            };
            let required = config.required_rule_dirs.contains(dir);
            anyhow::ensure!(
                !required || abs_dir.is_dir(),
                "missing required YAML rule directory '{dir}'"
            );
            if !required && !abs_dir.exists() {
                debug!(dir = %abs_dir, "YAML rule directory does not exist; skipping");
                continue;
            }
            let yaml_files = yaml_paths(&abs_dir)?;

            let mut local_ids = std::collections::BTreeSet::new();
            for file_path in yaml_files {
                let raw = fs::read_to_string(&file_path).with_context(|| {
                    format!("failed to read YAML rule file `{}`", file_path.display())
                })?;
                inputs.update(blake3::hash(raw.as_bytes()).as_bytes());
                let loaded = parse_yaml_rule_file(&raw, &globals).with_context(|| {
                    format!("failed to parse YAML rule file `{}`", file_path.display())
                })?;
                for mut rule in loaded {
                    anyhow::ensure!(
                        local_ids.insert(rule.config.id.clone()),
                        "duplicate rule ID '{}' in {abs_dir}",
                        rule.config.id
                    );
                    if let Some(previous) = by_id.remove(&rule.config.id) {
                        rule.origins = previous.origins;
                        rule.changed_override =
                            previous.changed_override || previous.definition != rule.definition;
                    }
                    rule.origins.push(
                        file_path
                            .strip_prefix(root.as_std_path())
                            .unwrap_or(&file_path)
                            .to_string_lossy()
                            .replace('\\', "/"),
                    );
                    by_id.insert(rule.config.id.clone(), rule);
                }
            }
            anyhow::ensure!(
                !required || !local_ids.is_empty(),
                "required YAML rule directory '{dir}' contains no rules"
            );
        }

        if let Some(allowed) = &config.allowed_overrides {
            check_overrides(&by_id, allowed)?;
        }
        Ok(Self {
            builtins: config.use_builtins,
            source_hash: inputs.finalize().to_hex().to_string(),
            rules: by_id.into_values().collect(),
        })
    }

    /// Loads only on-disk `.yaml` / `.yml` rule files recursively from `rule_dirs`.
    pub fn load_from_dirs(root: &Utf8Path, rule_dirs: &[Utf8PathBuf]) -> Result<Self> {
        Self::load_with_builtins(root, false, rule_dirs)
    }

    /// Compiles YAML rules directly from an in-memory string (handy for unit tests).
    pub fn from_yaml_str(yaml: &str) -> Result<Self> {
        let mut inputs = blake3::Hasher::new();
        let globals = Utilities::embedded(&mut inputs)?;
        let rules = parse_yaml_rule_file(yaml, &globals)?;
        Ok(Self {
            rules,
            builtins: false,
            source_hash: inputs
                .update(yaml.as_bytes())
                .finalize()
                .to_hex()
                .to_string(),
        })
    }
}

fn parse_yaml_rule_file(raw: &str, globals: &Utilities) -> Result<Vec<CompiledYamlRule>> {
    let mut ext_by_id = std::collections::HashMap::new();
    let mut cleaned_docs = Vec::new();

    for doc in serde_yaml::Deserializer::from_str(raw) {
        let mut value =
            serde_yaml::Value::deserialize(doc).context("invalid YAML syntax in rule file")?;
        if value.is_null() {
            continue;
        }
        if value.is_mapping() {
            let env = RuleExtEnvelope::deserialize(&value).with_context(|| {
                format!(
                    "invalid metadata for rule {}",
                    value
                        .get("id")
                        .and_then(serde_yaml::Value::as_str)
                        .unwrap_or("<missing>")
                )
            })?;
            if !env.id.is_empty() {
                anyhow::ensure!(
                    !ext_by_id.contains_key(&env.id),
                    "duplicate rule ID {}",
                    env.id
                );
                ext_by_id.insert(env.id.clone(), (env, value.clone()));
            }
            if let Some(map) = value.as_mapping_mut() {
                map.remove(serde_yaml::Value::String("lintpile".to_string()));
            }
        }
        cleaned_docs.push(serde_yaml::to_string(&value)?);
    }

    if cleaned_docs.is_empty() {
        return Ok(Vec::new());
    }

    let cleaned_yaml = cleaned_docs.join("\n---\n");
    let sg_rules = from_multiple::<SerializableRuleConfig<SupportLang>>(&cleaned_yaml)
        .map_err(|e| anyhow::anyhow!("ast-grep YAML rule error: {e:?}"))?;

    let mut out = Vec::with_capacity(sg_rules.len());
    for rule in sg_rules {
        let cfg = globals.compile(rule)?;
        let (env, definition) = ext_by_id.remove(&cfg.id).unwrap_or_default();
        let path_filter = PathFilter::compile(&env.files, &env.ignores)?;
        let ext = env.lintpile.unwrap_or_default();
        for (key, requirement) in &ext.requires {
            if let Err(clause) = lintpile_core::version::validate_requirement(requirement) {
                anyhow::bail!("rule {}: invalid requires.{key} clause {clause:?} in {requirement:?}; expected a version comparison such as >=5.4", cfg.id);
            }
        }
        anyhow::ensure!(
            ext.triggers.iter().all(|trigger| !trigger.is_empty()),
            "empty literal trigger for rule {} matches every file",
            cfg.id
        );
        let prefilter = if ext.triggers.is_empty() {
            None
        } else {
            AhoCorasick::new(&ext.triggers).ok()
        };
        out.push(CompiledYamlRule {
            definition,
            origins: Vec::new(),
            changed_override: false,
            config: cfg,
            ext,
            path_filter,
            prefilter,
        });
    }
    Ok(out)
}

fn map_sg_severity(sev: &SgSeverity) -> Severity {
    match sev {
        SgSeverity::Error => Severity::Error,
        SgSeverity::Warning => Severity::Warning,
        SgSeverity::Info => Severity::Info,
        SgSeverity::Hint | SgSeverity::Off => Severity::Hint,
    }
}

impl CompiledYamlRule {
    fn eligible(&self, lang: SupportLang, path: &Utf8Path, config: &LintpileConfig) -> bool {
        self.config.language == lang
            && self.config.severity != SgSeverity::Off
            && targets_satisfy(&config.targets, &self.ext.requires)
            && self.matches_path(path)
    }

    fn matches_path(&self, rel_path: &Utf8Path) -> bool {
        self.path_filter.matches(rel_path)
    }

    fn passes_prefilter(&self, text: &str) -> bool {
        self.prefilter.as_ref().is_none_or(|ac| ac.is_match(text))
    }
}

impl Linter for SmellsLinter {
    fn audit_rules(
        &self,
        fixtures: &[(FileContext, LintpileConfig)],
    ) -> Vec<lintpile_core::RuleAudit> {
        self.rules
            .iter()
            .map(|r| audit::inspect(r, fixtures))
            .collect()
    }

    fn expects_source(&self, path: &Utf8Path, config: &LintpileConfig) -> bool {
        // Without bytes we cannot rule out a supported interpreter shebang.
        config.linters.yaml.enabled
            && (path.extension().is_none() || SupportLang::from_path(path.as_std_path()).is_some())
    }

    fn name(&self) -> &str {
        LINTER_NAME
    }

    fn cache_key(&self) -> &str {
        &self.source_hash
    }

    fn suppressions(
        &self,
        ctx: &FileContext,
        config: &LintpileConfig,
    ) -> Option<lintpile_core::SuppressionIndex> {
        let text = ctx.text()?;
        let mut index = lintpile_core::SuppressionIndex::default();
        for span in syntax_spans(ctx, config, SpanScope::Comments)? {
            if let (Some(start), Some(comment)) =
                (ctx.line_col(span.start), text.get(span.start..span.end))
            {
                index.add_comment(start.line, comment);
            }
        }
        Some(index)
    }

    fn accepts_rewrite(&self, before: &FileContext, after: &str, config: &LintpileConfig) -> bool {
        let Some(original) = before.text() else {
            return true;
        };
        let Some(lang) = detect_ast_lang(&before.rel_path, original, config) else {
            return true;
        };
        !node_has_error(&lang.ast_grep(after).root())
            || node_has_error(&lang.ast_grep(original).root())
    }

    fn rules(&self) -> Vec<RuleMetadata> {
        let mut out: Vec<RuleMetadata> = self
            .rules
            .iter()
            .map(|r| {
                let mut tags = r.ext.tags.clone();
                tags.push("yaml".to_string());
                tags.push(format!("lang:{}", r.config.language));
                RuleMetadata {
                    id: r.config.id.clone(),
                    linter: LINTER_NAME.to_string(),
                    name: r.config.id.clone(),
                    description: r.config.message.clone(),
                    default_severity: map_sg_severity(&r.config.severity),
                    category: r.ext.category.unwrap_or(RuleCategory::Smell),
                    confidence: r.ext.confidence.unwrap_or(Confidence::High),
                    fixable: !r.config.fixer.is_empty(),
                    tags,
                    requires: r.ext.requires.clone(),
                    docs_url: r.config.url.clone(),
                }
            })
            .collect();

        out.push(RuleMetadata {
            id: RULE_AI_PLACEHOLDER_COMMENT.to_string(),
            linter: LINTER_NAME.to_string(),
            name: "Forbid AI truncation/omission placeholder comments".to_string(),
            description: "Flags standalone omission markers in parsed comments; falls back to line prefixes without a grammar.".to_string(),
            default_severity: Severity::Error,
            category: RuleCategory::Correctness,
            confidence: Confidence::High,
            fixable: false,
            tags: vec!["ai-smells".into(), "multi-language".into(), "completeness".into()],
            requires: BTreeMap::new(),
            docs_url: None,
        });

        if self.builtins {
            out.push(python_debugger::metadata());
        }
        out.extend(structural::structural_rule_metadata());
        out.push(clones::clone_rule_metadata());
        out
    }

    fn check_file(&self, ctx: &FileContext, config: &LintpileConfig) -> Vec<Diagnostic> {
        self.evaluate(ctx, config, true)
    }

    fn check_file_unfiltered(
        &self,
        ctx: &FileContext,
        config: &LintpileConfig,
    ) -> Option<Vec<Diagnostic>> {
        Some(self.evaluate(ctx, config, false))
    }

    fn check_workspace(&self, ctx: &WorkspaceContext, config: &LintpileConfig) -> Vec<Diagnostic> {
        if !config.linters.yaml.enabled {
            return Vec::new();
        }
        clones::detect_workspace_clones(ctx, &config.linters.yaml.smells)
    }
}

impl SmellsLinter {
    fn evaluate(
        &self,
        ctx: &FileContext,
        config: &LintpileConfig,
        use_prefilter: bool,
    ) -> Vec<Diagnostic> {
        if !config.linters.yaml.enabled || ctx.is_binary {
            return Vec::new();
        }
        let Some(text) = ctx.text() else {
            return Vec::new();
        };

        let mut diagnostics = Vec::new();
        let markers = text.contains("...")
            && !ctx
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("md"));
        structural::check_file_and_config_smells(
            ctx,
            &config.linters.yaml.smells,
            &mut diagnostics,
        );

        let Some(lang) = detect_ast_lang(&ctx.rel_path, text, config) else {
            if markers {
                placeholder::fallback_comments(ctx, text, &mut diagnostics);
            }
            return diagnostics;
        };

        // Version-gate rules via `[targets]` AND run Aho-Corasick pre-filter before AST parse!
        let matching_rules: Vec<&CompiledYamlRule> = self
            .rules
            .iter()
            .filter(|r| {
                r.eligible(lang, &ctx.rel_path, config)
                    && (!use_prefilter || r.passes_prefilter(text))
            })
            .collect();

        let run_cst_smells = config.linters.yaml.smells.enabled
            && !matches!(
                lang,
                SupportLang::Json | SupportLang::Yaml | SupportLang::Html | SupportLang::Css
            );

        let debugger = self.builtins
            && lang == SupportLang::Python
            && (!use_prefilter || text.contains("breakpoint") || text.contains("set_trace"));
        if matching_rules.is_empty() && !run_cst_smells && !markers && !debugger {
            return diagnostics;
        }

        // Parse the file AST exactly once for all YAML rules & CST smells targeting this language.
        let grep = {
            let _parse = tracing::info_span!("lintpile::ast_parse", lang = %lang).entered();
            lang.ast_grep(text)
        };

        if run_cst_smells {
            structural::check_cst_smells(ctx, &grep, &config.linters.yaml.smells, &mut diagnostics);
        }

        let root = grep.root();
        if debugger {
            python_debugger::check(ctx, &root, &mut diagnostics);
        }
        let comments = OnceCell::new();
        if markers {
            let spans = comments.get_or_init(|| collect_syntax_spans(root.clone(), false));
            placeholder::check_comments(ctx, text, spans, &mut diagnostics);
        }
        // The unfiltered fixture audit also serves as an independent traversal oracle.
        if use_prefilter && matching_rules.len() > 1 {
            scan::run_yaml_rules(ctx, &root, &matching_rules, &comments, &mut diagnostics);
        } else {
            for compiled in matching_rules {
                scan::run_single_yaml_rule(ctx, &root, compiled, &comments, &mut diagnostics);
            }
        }

        diagnostics
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguish_tiled_xml_from_tsx() {
        let cfg = LintpileConfig::default();
        let path = Utf8Path::new("desert.tsx");
        let xml = "\u{feff}<?xml version=\"1.0\"?>\r\n<tileset name=\"Desert\"/>";
        assert!(detect_ast_lang(path, xml, &cfg).is_none());
        for jsx in ["<tileset />", "const name = '<?xml version=\"1.0\"?>';"] {
            assert!(detect_ast_lang(path, jsx, &cfg).is_some());
        }
    }

    #[test]
    fn versioned_python_shebang() {
        let cfg = LintpileConfig::default();
        let detect = |text| detect_ast_lang(Utf8Path::new("run"), text, &cfg);
        for line in ["#!/usr/bin/python3.12", "#!/usr/bin/env -S python3.11.2 -u"] {
            assert_eq!(detect(line), Some(SupportLang::Python));
        }
        for line in [
            "#!/bin/python3.",
            "#!/bin/python3.12.bak",
            "#!/bin/python3..1",
        ] {
            assert!(detect(line).is_none());
        }
    }

    #[test]
    fn matches_and_autofixes_rust_dbg_macro_from_yaml() {
        let yaml = r"
id: smells/rust-dbg-macro
language: Rust
severity: warning
message: Avoid leaving `dbg!()` macros in committed code
rule:
  pattern: dbg!($$$EXPR)
fix: $$$EXPR
lintpile:
  safety: safe
  category: smell
  triggers: ['dbg!']
  tags: [ai-smells, rust]
  hint:
    message: Use structured `tracing::debug!` instead of `dbg!`.
";
        let linter = SmellsLinter::from_yaml_str(yaml).expect("parse yaml rule");
        let ctx = FileContext::from_bytes(
            Utf8PathBuf::from("src/demo.rs"),
            Utf8PathBuf::from("src/demo.rs"),
            b"fn main() { let x = dbg!(42); }\n".to_vec(),
        );
        let diags = linter.check_file(&ctx, &LintpileConfig::default());
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].rule_id, "smells/rust-dbg-macro");
        let fix = diags[0].fix.as_ref().expect("fix present");
        assert_eq!(fix.safety, FixSafety::Safe);
        assert_eq!(fix.edits[0].replacement, "42");
        assert!(diags[0].hint.is_some());
    }

    #[test]
    fn standalone_builtins_include_unreal_but_exclude_repository_policy() {
        let linter = SmellsLinter::load_with_builtins(Utf8Path::new("."), true, &[]).unwrap();
        let rules = linter.rules();
        assert!(rules
            .iter()
            .any(|r| r.id == "unreal/cpp-tick-synchronous-load"));
        let placeholder = rules
            .iter()
            .find(|r| r.id == "smells/unreal-unimplemented-macro")
            .unwrap();
        assert_eq!(placeholder.category, RuleCategory::Smell);
        assert!(placeholder.tags.iter().any(|tag| tag == "unreal"));
        assert!(!rules.iter().any(|r| r.id.starts_with("project/")));
    }

    #[test]
    fn debugger_prefilters_preserve_matches_on_isolated_inputs() {
        let load = || SmellsLinter::load_with_builtins(Utf8Path::new("."), true, &[]).unwrap();
        let filtered = load();
        let mut reference = load();
        for rule in &mut reference.rules {
            rule.prefilter = None;
        }
        let cfg = LintpileConfig::default();
        for ext in ["js", "ts"] {
            let id = format!("smells/{ext}-debugger");
            for prefix in ["", "  ", "/* test */ ", "\r\n"] {
                for (body, expected) in [
                    ("debugger;", true),
                    ("debugger", true),
                    ("// debugger;", false),
                    ("const msg = 'debugger';", false),
                    ("run();", false),
                ] {
                    let path = Utf8PathBuf::from(format!("test.{ext}"));
                    let ctx = FileContext::from_bytes(
                        path.clone(),
                        path,
                        format!("{prefix}{body}\n").into_bytes(),
                    );
                    let all = reference.check_file(&ctx, &cfg);
                    assert_eq!(all.iter().any(|d| d.rule_id == id), expected, "{id} {body}");
                    assert_eq!(
                        filtered.check_file(&ctx, &cfg),
                        all,
                        "{id} {prefix:?} {body}"
                    );
                }
            }
        }
    }

    #[test]
    fn empty_prefilter_literal_is_rejected() {
        let yaml = "id: demo/test\nlanguage: Python\nmessage: demo\nseverity: hint\nrule:\n  pattern: f()\nlintpile:\n  triggers: ['']\n";
        let error = SmellsLinter::from_yaml_str(yaml)
            .err()
            .expect("empty trigger must fail");
        assert!(
            error.to_string().contains("empty literal trigger"),
            "{error:#}"
        );
    }

    #[test]
    fn embedded_builtin_rules_load_without_disk_files() {
        let linter = SmellsLinter::load_with_builtins(Utf8Path::new("."), true, &[])
            .expect("embedded builtins load cleanly");
        assert!(linter.rules().len() >= 15);
    }

    fn assert_threshold(path: &str, at_limit: &str, over_limit: &str, rule: &str) {
        let linter = SmellsLinter::from_yaml_str("").unwrap();
        let mut cfg = LintpileConfig::default();
        cfg.linters.yaml.smells.max_file_lines = 2;
        cfg.linters.yaml.smells.max_config_keys = 2;
        let check = |source: &str| {
            let ctx = FileContext::from_bytes(path.into(), path.into(), source.as_bytes().to_vec());
            linter.check_file(&ctx, &cfg)
        };
        assert!(check(at_limit).is_empty(), "{path} at the limit");
        let hits = check(over_limit);
        assert_eq!(hits.len(), 1, "{path} over the limit: {hits:?}");
        assert_eq!(hits[0].rule_id, rule);
        assert_eq!(hits[0].location.path, path);
        assert!(hits[0].fix.is_none());
    }

    #[test]
    fn threshold_file_lines_excludes_equality() {
        assert_threshold(
            "game.py",
            "x = 1\ny = 2\n",
            "x = 1\ny = 2\nz = 3\n",
            "smells/file-too-large",
        );
    }

    #[test]
    fn threshold_config_keys_excludes_equality() {
        assert_threshold(
            "config.json",
            r#"{"x":1,"y":2}"#,
            r#"{"x":1,"y":2,"z":3}"#,
            "smells/complex-config",
        );
    }

    #[test]
    fn detects_cognitive_complexity_and_stringly_typed_branching() {
        let src = r#"
function dispatch(state: string, a: boolean, b: boolean, c: boolean) {
  if (state === "idle") {
    if (a) {
      for (let i = 0; i < 3; i++) {
        if (b && c) {
          console.warn(i);
        }
      }
    }
  } else if (state === "run") {
    return 1;
  } else if (state === "jump") {
    return 2;
  } else if (state === "dead") {
    return 3;
  }
  return 0;
}
"#;
        let linter = SmellsLinter::from_yaml_str("").unwrap();
        let mut cfg = LintpileConfig::default();
        cfg.linters.yaml.smells.max_cognitive_complexity = 5;
        cfg.linters.yaml.smells.min_stringly_branches = 4;
        let ctx = FileContext::from_bytes(
            Utf8PathBuf::from("src/state.ts"),
            Utf8PathBuf::from("src/state.ts"),
            src.as_bytes().to_vec(),
        );
        let diags = linter.check_file(&ctx, &cfg);
        assert!(diags
            .iter()
            .any(|d| d.rule_id == structural::RULE_COGNITIVE_COMPLEXITY));
        assert!(diags
            .iter()
            .any(|d| d.rule_id == structural::RULE_STRINGLY_TYPED_BRANCHING));
    }
}
