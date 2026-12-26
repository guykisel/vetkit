mod baseline_diff;
mod context;
mod rule_overrides;
mod run_context;
mod suggestion;
mod suppression_diff;
use run_context::{prepare_run_context, RunContext};
pub mod corpus;
pub mod trace_summary;

use std::env;
use std::fs;
use std::io::{self, BufWriter};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use camino::{Utf8Path, Utf8PathBuf};
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use lintpile_core::{Baseline, Linter, LintpileConfig, OutputFormat, Severity, VcsSetting};
use lintpile_engine::rule_tests::run_inline_rule_dirs;
use lintpile_engine::{Engine, RunOptions};
use lintpile_output::render_report;
use lintpile_telemetry::init_tracing;
use lintpile_telemetry::Enforcement;
use lintpile_vcs::detect_provider;

/// Metadata describing an umbrella or standalone lintpile CLI binary.
#[derive(Debug, Clone, Copy)]
pub struct AppSpec {
    pub name: &'static str,
    pub about: &'static str,
    pub version: &'static str,
}

#[derive(Debug, Args)]
struct RuleOptions {
    /// Path to an explicit `lintpile.toml` config file.
    #[arg(long, global = true, env = "LINTPILE_CONFIG")]
    config: Option<Utf8PathBuf>,

    /// Add a YAML directory (repeatable), after config and `LINTPILE_RULE_DIRS`.
    #[arg(long, global = true, value_name = "DIR")]
    rule_dir: Vec<Utf8PathBuf>,

    /// Add a YAML rule file (repeatable), after all directories.
    #[arg(long, global = true, value_name = "FILE")]
    rule: Vec<Utf8PathBuf>,

    /// Skip the embedded YAML rule packs.
    #[arg(long, global = true)]
    no_builtin_rules: bool,

    /// Reject unregistered [rules] overrides instead of warning when loading a rule catalog.
    #[arg(long, global = true)]
    strict_rule_ids: bool,
}

impl RuleOptions {
    fn apply(&self, cwd: &Utf8Path, cfg: &mut LintpileConfig) -> Result<()> {
        let yaml = &mut cfg.linters.yaml;
        if self.no_builtin_rules {
            yaml.use_builtins = false;
        }
        let mut add_dir = |dir: &Utf8Path, source: &str| -> Result<()> {
            let path = cwd.join(dir);
            if dir.as_str().is_empty() || !path.is_dir() {
                bail!("{source}: expected an existing rule directory: '{dir}'");
            }
            yaml.rule_dirs.push(path);
            Ok(())
        };
        if let Some(paths) = env::var_os("LINTPILE_RULE_DIRS").filter(|s| !s.is_empty()) {
            for dir in env::split_paths(&paths) {
                let dir =
                    Utf8PathBuf::try_from(dir).context("invalid UTF-8 in LINTPILE_RULE_DIRS")?;
                add_dir(&dir, "LINTPILE_RULE_DIRS")?;
            }
        }
        for dir in &self.rule_dir {
            add_dir(dir, "--rule-dir")?;
        }
        for file in &self.rule {
            let path = cwd.join(file);
            if !path.is_file()
                || !path.extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml")
                })
            {
                bail!("--rule: expected an existing .yaml or .yml file: '{file}'");
            }
            yaml.rule_dirs.push(path);
        }
        Ok(())
    }
}

#[derive(Debug, Parser)]
struct Cli {
    #[command(flatten)]
    rules: RuleOptions,

    /// Enable verbose debug logging on stderr.
    #[arg(short, long, global = true)]
    verbose: bool,

    /// Export a Perfetto / Chrome trace JSON file of multi-threaded execution spans.
    #[arg(long, global = true, value_name = "FILE")]
    trace_perf: Option<Utf8PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Compare diagnostic snapshots by occurrence and optionally propose a smaller baseline.
    BaselineDiff(baseline_diff::DiffArgs),
    /// Review new suppression grants and hidden findings in two snapshots of one file (JSON, built-ins only).
    SuppressionDiff(suppression_diff::Args),
    /// Print the host, selected VCS, project evidence and effective targets as JSON.
    Context,
    /// Run static analysis checks and report diagnostics.
    Check(CheckArgs),
    /// Run checks and apply automated fixes (safe fixes by default, bounded convergence).
    Fix(FixArgs),
    /// List all registered rules (optionally as JSON for agents).
    Rules {
        #[arg(short, long, default_value = "human")]
        format: SimpleFormat,
    },
    /// Show detailed metadata and guidance for a specific rule ID.
    Explain {
        /// Rule ID (e.g. `files/no-bom`, `arch/forbidden-dependency`, `smells/rust-dbg-macro`).
        rule_id: String,
        #[arg(short, long, default_value = "human")]
        format: SimpleFormat,
    },
    /// Summarize a Perfetto/Chrome `--trace-perf` JSON file into per-span latency metrics (agent-friendly).
    TraceSummary {
        /// Path to a trace JSON file written by `--trace-perf`.
        trace_file: Utf8PathBuf,
        #[arg(short, long, default_value = "human")]
        format: SimpleFormat,
    },
    /// Audit effective YAML rules and their inline fixture coverage.
    LintRules {
        #[arg(default_value = "rules")]
        dirs: Vec<Utf8PathBuf>,
        #[arg(short, long, default_value = "human")]
        format: SimpleFormat,
    },
    /// Run inline rule assertions and .fixed or .unchanged fixture tests.
    TestRules {
        /// Directories containing rule test fixtures (defaults to `rules`).
        #[arg(default_value = "rules")]
        dirs: Vec<Utf8PathBuf>,
    },
    /// Run ecosystem/corpus regression & performance checks against GitHub repos or local projects (e.g. Unreal Lyra).
    Corpus(CorpusArgs),
    /// Emit JSON Schema for `lintpile.toml`.
    Schema {
        /// Write schema to a file instead of stdout.
        #[arg(short, long)]
        output: Option<Utf8PathBuf>,
    },
    /// Initialize a starter `lintpile.toml` in the current directory.
    Init {
        /// Overwrite existing `lintpile.toml`.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum SimpleFormat {
    Human,
    Json,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliFormat {
    Human,
    Agent,
    Sarif,
    Json,
    Github,
}

impl From<CliFormat> for OutputFormat {
    fn from(value: CliFormat) -> Self {
        match value {
            CliFormat::Human => Self::Human,
            CliFormat::Agent => Self::Agent,
            CliFormat::Sarif => Self::Sarif,
            CliFormat::Json => Self::Json,
            CliFormat::Github => Self::Github,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliVcs {
    Auto,
    Git,
    Perforce,
    Lore,
    None,
}

impl From<CliVcs> for VcsSetting {
    fn from(value: CliVcs) -> Self {
        match value {
            CliVcs::Auto => Self::Auto,
            CliVcs::Git => Self::Git,
            CliVcs::Perforce => Self::Perforce,
            CliVcs::Lore => Self::Lore,
            CliVcs::None => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum FailLevel {
    Error,
    Warning,
}

#[derive(Debug, Args)]
struct SharedScopeArgs {
    /// Files or directories to analyze (defaults to workspace root).
    paths: Vec<Utf8PathBuf>,

    /// Only check working-tree modified/untracked files via VCS.
    #[arg(long, conflicts_with_all = ["staged", "since"])]
    changed: bool,

    /// Only check staged / pending-submit files via VCS.
    #[arg(long, conflicts_with_all = ["changed", "since"])]
    staged: bool,

    /// Only check files changed since the given VCS ref / changelist.
    #[arg(long, value_name = "REF", conflicts_with_all = ["changed", "staged"])]
    since: Option<String>,

    /// Override VCS detection (`auto`, `git`, `perforce`, `lore`, `none`).
    #[arg(long)]
    vcs: Option<CliVcs>,
}

#[derive(Debug, Args)]
struct CheckArgs {
    #[command(flatten)]
    scope: SharedScopeArgs,

    /// Check local files opened in one pending Perforce changelist (number or default).
    #[arg(long, value_name = "N|default", conflicts_with_all = ["changed", "staged", "since", "paths"])]
    changelist: Option<String>,

    /// Output format (`human`, `agent`, `sarif`, `json`, `github`).
    #[arg(short, long)]
    format: Option<CliFormat>,

    /// Write formatted report to a file instead of stdout.
    #[arg(short, long)]
    output: Option<Utf8PathBuf>,

    /// Suppress findings present in a baseline file.
    #[arg(long)]
    baseline: Option<Utf8PathBuf>,

    /// Record findings as JSON. Requires both --baseline and workspace.baseline to be unset.
    #[arg(long)]
    write_baseline: Option<Utf8PathBuf>,

    #[command(flatten)]
    gate: GateArgs,

    /// Disable the incremental disk cache for this run.
    #[arg(long)]
    no_cache: bool,

    /// Print run telemetry and per-linter timing statistics.
    #[arg(long)]
    stats: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum FixFormat {
    Human,
    Agent,
}

#[derive(Debug, Args)]
struct GateArgs {
    /// Minimum severity that causes a non-zero exit code (overrides `policy.fail_on_severity`).
    #[arg(long)]
    fail_on: Option<FailLevel>,

    /// Block if selected source exceeds the read limit, is binary or is not valid UTF-8.
    #[arg(long)]
    require_source: bool,

    /// Shadow rollout mode: report findings & telemetry but always exit 0.
    #[arg(long)]
    shadow: bool,
}

#[derive(Debug, Args)]
#[allow(clippy::struct_excessive_bools)] // Independent CLI switches.
struct FixArgs {
    #[command(flatten)]
    scope: SharedScopeArgs,

    /// Also apply fixes classified as `unsafe`.
    #[arg(long)]
    unsafe_fixes: bool,

    /// Show what would be fixed without modifying files.
    #[arg(long)]
    dry_run: bool,

    /// Preview a unified diff without writing files. Implies --dry-run.
    #[arg(long)]
    diff: bool,

    /// Agent output includes unified diffs during dry runs.
    #[arg(long, value_enum, default_value = "human")]
    format: FixFormat,

    /// Print run telemetry statistics.
    #[arg(long)]
    stats: bool,
}

#[derive(Debug, Args)]
struct CorpusArgs {
    /// Path to corpus manifest TOML file.
    #[arg(long, default_value = "corpus/manifest.toml")]
    manifest: Utf8PathBuf,

    /// Run only the named target(s) from the manifest.
    #[arg(long)]
    only: Vec<String>,

    /// Save run metrics snapshot to a JSON file.
    #[arg(long)]
    snapshot: Option<Utf8PathBuf>,

    /// Compare diagnostic counts against a previously saved JSON snapshot.
    #[arg(long)]
    compare: Option<Utf8PathBuf>,
}

/// Runs a complete, standardized lintpile CLI for either the umbrella `lintpile` binary or any
/// standalone linter binary (`lintpile-files`, `lintpile-arch`, etc.).
pub fn run_app<F>(spec: AppSpec, build_linters: F) -> ExitCode
where
    F: Fn(&Utf8Path, &LintpileConfig) -> Result<Vec<Box<dyn Linter>>>,
{
    let cmd = Cli::command()
        .name(spec.name)
        .about(spec.about)
        .version(spec.version);
    let matches = cmd.get_matches();
    let cli = match Cli::from_arg_matches(&matches) {
        Ok(c) => c,
        Err(err) => {
            let _ = err.print();
            return ExitCode::from(2);
        }
    };

    let _telemetry_guard = match init_tracing(cli.verbose, cli.trace_perf.as_deref()) {
        Ok(g) => g,
        Err(err) => {
            eprintln!("{} telemetry init error: {err:#}", spec.name);
            return ExitCode::from(2);
        }
    };

    match dispatch(cli, &build_linters) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("{} error: {err:#}", spec.name);
            ExitCode::from(2)
        }
    }
}

fn dispatch<F>(cli: Cli, build_linters: &F) -> Result<ExitCode>
where
    F: Fn(&Utf8Path, &LintpileConfig) -> Result<Vec<Box<dyn Linter>>>,
{
    let cwd = Utf8PathBuf::try_from(env::current_dir()?)
        .context("current working directory is not valid UTF-8")?;
    let cfg_arg = &cli.rules;
    let build_linters = &|root: &Utf8Path, cfg: &LintpileConfig| {
        let linters = build_linters(root, cfg)?;
        let requested_yaml = !cfg.linters.yaml.required_rule_dirs.is_empty()
            || !cfg_arg.rule_dir.is_empty()
            || !cfg_arg.rule.is_empty()
            || cfg_arg.no_builtin_rules
            || env::var_os("LINTPILE_RULE_DIRS").is_some_and(|paths| !paths.is_empty());
        if requested_yaml && !linters.iter().any(|linter| linter.name() == "yaml") {
            bail!("YAML rule options require a build with the YAML linter enabled");
        }
        rule_overrides::validate(cfg, &linters, cfg_arg.strict_rule_ids)?;
        Ok(linters)
    };

    match cli.command {
        Commands::BaselineDiff(args) => baseline_diff::run(args),
        Commands::SuppressionDiff(args) => {
            let config = suppression_diff::fixed_policy(cfg_arg)?;
            let linters = build_linters(&cwd, &config)?;
            suppression_diff::run(&args, &config, &linters)
        }
        Commands::Context => {
            let (mut cfg, root) = load_base_config(&cwd, cfg_arg)?;
            let project = context::apply(&root, &mut cfg);
            let vcs = detect_provider(&root, cfg.workspace.vcs)?;
            let report = serde_json::json!({
                "host_os": env::consts::OS,
                "host_arch": env::consts::ARCH,
                "vcs": vcs.kind(),
                "detect_targets": cfg.workspace.detect_targets,
                "project": project,
                "targets": cfg.targets,
            });
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(ExitCode::SUCCESS)
        }
        Commands::Init { force } => cmd_init(&cwd, force),
        Commands::Schema { output } => cmd_schema(output.as_deref()),
        Commands::Rules { format } => cmd_rules(&cwd, cfg_arg, format, build_linters),
        Commands::Explain { rule_id, format } => {
            cmd_explain(&cwd, cfg_arg, &rule_id, format, build_linters)
        }
        Commands::TraceSummary { trace_file, format } => cmd_trace_summary(&trace_file, format),
        Commands::TestRules { dirs } => cmd_test_rules(&cwd, cfg_arg, &dirs, build_linters),
        Commands::LintRules { dirs, format } => {
            let (cfg, root) = load_config_and_root(&cwd, cfg_arg)?;
            let linters = build_linters(&root, &cfg)?;
            let dirs = fixture_dirs(&root, &dirs);
            let report = lintpile_engine::rule_tests::audit_rule_dirs(&dirs, &linters, &cfg)?;
            match format {
                SimpleFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
                SimpleFormat::Human => {
                    for f in &report.findings {
                        let id = f.rule_id.as_deref().unwrap_or("");
                        let origin = report
                            .rules
                            .get(id)
                            .map_or_else(String::new, |r| r.origins.join(" -> "));
                        let path = f.fixture.as_deref().unwrap_or(&origin);
                        let location = f
                            .line
                            .map_or_else(|| path.to_owned(), |line| format!("{path}:{line}"));
                        println!(
                            "{location} {} {} {id} {}",
                            f.severity.as_str(),
                            f.code,
                            f.message
                        );
                    }
                    println!(
                        "{} YAML rules, {} fixtures, {} findings",
                        report.rules.len(),
                        report.fixtures,
                        report.findings.len()
                    );
                }
            }
            Ok(ExitCode::from(u8::from(report.failed())))
        }
        Commands::Corpus(args) => cmd_corpus(&cwd, cfg_arg, args, build_linters),
        Commands::Check(args) => run_check(&cwd, cfg_arg, args, build_linters),
        Commands::Fix(args) => {
            let agent = matches!(args.format, FixFormat::Agent);
            let dry_run = args.dry_run || args.diff;
            match run_fix(&cwd, cfg_arg, args, build_linters) {
                Err(error) if agent => {
                    println!(
                        "{}",
                        serde_json::json!({
                            "schema_version":"lintpile.fix.v1", "dry_run":dry_run,
                            "files":[], "notices":[], "error":format!("{error:#}")
                        })
                    );
                    Ok(ExitCode::from(2))
                }
                result => result,
            }
        }
    }
}

fn cmd_init(cwd: &Utf8Path, force: bool) -> Result<ExitCode> {
    let target = cwd.join(LintpileConfig::FILE_NAME);
    if target.exists() && !force {
        bail!("`{target}` already exists (use `--force` to overwrite)");
    }
    let starter = toml::to_string_pretty(&LintpileConfig::default())?;
    fs::write(&target, starter)?;
    println!("Created `{target}`");
    Ok(ExitCode::SUCCESS)
}

fn cmd_schema(output: Option<&Utf8Path>) -> Result<ExitCode> {
    let schema = LintpileConfig::json_schema_pretty()?;
    if let Some(out) = output {
        if let Some(parent) = out.parent().filter(|p| !p.as_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        fs::write(out, format!("{schema}\n"))?;
        println!("Wrote JSON Schema to `{out}`");
    } else {
        println!("{schema}");
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_rules<F>(
    cwd: &Utf8Path,
    options: &RuleOptions,
    format: SimpleFormat,
    build_linters: &F,
) -> Result<ExitCode>
where
    F: Fn(&Utf8Path, &LintpileConfig) -> Result<Vec<Box<dyn Linter>>>,
{
    let (cfg, root) = load_config_and_root(cwd, options)?;
    let engine = Engine::new(build_linters(&root, &cfg)?);
    let rules = engine.all_rules();
    match format {
        SimpleFormat::Json => println!("{}", serde_json::to_string_pretty(&rules)?),
        SimpleFormat::Human => {
            for rule in rules {
                let fixable = if rule.fixable {
                    "fixable"
                } else {
                    "hint/manual"
                };
                println!(
                    "{:<34} [{:<7}] ({:<11}) {}",
                    rule.id,
                    rule.default_severity.as_str(),
                    fixable,
                    rule.description
                );
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_explain<F>(
    cwd: &Utf8Path,
    options: &RuleOptions,
    rule_id: &str,
    format: SimpleFormat,
    build_linters: &F,
) -> Result<ExitCode>
where
    F: Fn(&Utf8Path, &LintpileConfig) -> Result<Vec<Box<dyn Linter>>>,
{
    let (cfg, root) = load_config_and_root(cwd, options)?;
    let engine = Engine::new(build_linters(&root, &cfg)?);
    let rules = engine.all_rules();
    let Some(rule) = rules.iter().find(|r| r.id == rule_id) else {
        let hint = suggestion::hint(rule_id, rules.iter().map(|r| r.id.as_str()));
        bail!("unknown rule `{rule_id}`{hint} (run `rules` to list registered rule IDs)");
    };
    let effective = cfg
        .effective_severity(&rule.id, rule.default_severity)
        .map_or("off", Severity::as_str);
    let origins = engine
        .linters()
        .iter()
        .filter(|linter| linter.name() == rule.linter)
        .flat_map(|linter| linter.audit_rules(&[]))
        .find(|audit| audit.id == rule.id)
        .map_or_default(|audit| audit.origins);
    match format {
        SimpleFormat::Json => {
            let mut report = serde_json::to_value(rule)?;
            report["effective_severity"] = effective.into();
            report["origins"] = serde_json::json!(origins);
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        SimpleFormat::Human => {
            println!("Rule:        {}", rule.id);
            println!("Effective:   {effective}");
            if let Some((winner, earlier)) = origins.split_last() {
                println!("Source:      {winner}");
                for origin in earlier {
                    println!("Replaces:    {origin}");
                }
            }
            println!("Name:        {}", rule.name);
            println!("Linter:      {}", rule.linter);
            println!("Category:    {}", rule.category.as_str());
            println!("Confidence:  {}", rule.confidence.as_str());
            println!("Severity:    {}", rule.default_severity.as_str());
            println!("Fixable:     {}", rule.fixable);
            println!("Tags:        {}", rule.tags.join(", "));
            println!("Description: {}", rule.description);
            if let Some(url) = &rule.docs_url {
                println!("Docs:        {url}");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_trace_summary(trace_file: &Utf8Path, format: SimpleFormat) -> Result<ExitCode> {
    let report = trace_summary::summarize_trace(trace_file)?;
    match format {
        SimpleFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
        SimpleFormat::Human => {
            println!(
                "Trace `{}` ({} events):",
                report.trace_file, report.total_events
            );
            println!(
                "{:<32} {:>7} {:>10} {:>9} {:>9} {:>9}",
                "SPAN", "COUNT", "TOTAL(ms)", "AVG(ms)", "P95(ms)", "MAX(ms)"
            );
            println!("{}", "-".repeat(82));
            for s in &report.spans {
                println!(
                    "{:<32} {:>7} {:>10.3} {:>9.3} {:>9.3} {:>9.3}",
                    s.name, s.count, s.total_ms, s.avg_ms, s.p95_ms, s.max_ms
                );
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn fixture_dirs(root: &Utf8Path, dirs: &[Utf8PathBuf]) -> Vec<Utf8PathBuf> {
    dirs.iter().map(|dir| root.join(dir)).collect()
}

fn cmd_test_rules<F>(
    cwd: &Utf8Path,
    options: &RuleOptions,
    dirs: &[Utf8PathBuf],
    build_linters: &F,
) -> Result<ExitCode>
where
    F: Fn(&Utf8Path, &LintpileConfig) -> Result<Vec<Box<dyn Linter>>>,
{
    let (cfg, root) = load_config_and_root(cwd, options)?;
    let engine = Engine::new(build_linters(&root, &cfg)?);
    let report = run_inline_rule_dirs(&fixture_dirs(&root, dirs), engine.linters(), &cfg)?;
    for fail in &report.failures {
        let loc = fail.line.map_or_else(
            || fail.fixture.to_string(),
            |l| format!("{}:{l}", fail.fixture),
        );
        eprintln!("FAIL {loc}: {}", fail.message);
    }
    println!(
        "Rule tests: {} fixture(s), {} assertion(s), {} transformation(s), {} unchanged check(s), {} failure(s).",
        report.files_tested,
        report.assertions_checked,
        report.fixed_files_checked,
        report.unchanged_files_checked,
        report.failures.len()
    );
    Ok(if report.passed() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn cmd_corpus<F>(
    cwd: &Utf8Path,
    options: &RuleOptions,
    args: CorpusArgs,
    build_linters: &F,
) -> Result<ExitCode>
where
    F: Fn(&Utf8Path, &LintpileConfig) -> Result<Vec<Box<dyn Linter>>>,
{
    let (cfg, root) = load_base_config(cwd, options)?;
    let engine = Engine::new(build_linters(&root, &cfg)?);
    let manifest = if args.manifest.is_absolute() {
        args.manifest
    } else {
        root.join(args.manifest)
    };
    corpus::run_corpus(
        &root,
        &manifest,
        &args.only,
        args.snapshot.as_deref(),
        args.compare.as_deref(),
        &engine,
        &cfg,
    )?;
    Ok(ExitCode::SUCCESS)
}

fn run_check<F>(
    cwd: &Utf8Path,
    options: &RuleOptions,
    args: CheckArgs,
    build_linters: &F,
) -> Result<ExitCode>
where
    F: Fn(&Utf8Path, &LintpileConfig) -> Result<Vec<Box<dyn Linter>>>,
{
    let RunContext {
        policy,
        cfg,
        root,
        vcs,
        engine,
        submission,
    } = prepare_run_context(cwd, options, &args.scope, build_linters)?;

    let policy_root = policy.as_ref().map_or(&root, |view| &view.root);
    let baseline_root = if args.baseline.is_some() {
        &root
    } else {
        policy_root
    };
    let baseline_path = args.baseline.or_else(|| cfg.workspace.baseline.clone());
    if args.write_baseline.is_some() && baseline_path.is_some() {
        bail!("cannot use --write-baseline with an active baseline. Remove --baseline and unset workspace.baseline so the snapshot includes existing findings");
    }
    let baseline = match baseline_path {
        Some(p) => {
            let resolved = if p.is_absolute() {
                p
            } else {
                baseline_root.join(p)
            };
            Some(Baseline::load(&resolved)?)
        }
        None => None,
    };

    let options = RunOptions {
        submission,
        change_scope: args.scope.change_scope(args.changelist),
        paths: args.scope.paths,
        baseline,
        no_cache: args.no_cache,
        record_provenance: args.write_baseline.is_some(),
        ..RunOptions::default()
    };

    let mut result = engine.run(&root, &cfg, vcs.as_ref(), &options)?;
    let threshold = match args.gate.fail_on {
        Some(FailLevel::Error) => Severity::Error,
        Some(FailLevel::Warning) => Severity::Warning,
        None => cfg.policy.fail_on_severity,
    };
    let failed = result.diagnostics.iter().any(|d| {
        d.severity >= threshold
            && d.confidence >= cfg.policy.min_fail_confidence
            && (cfg.policy.fail_on_categories.is_empty()
                || cfg.policy.fail_on_categories.contains(&d.category))
    });
    result.metrics.enforcement = if args.gate.shadow || cfg.policy.shadow {
        Enforcement::Shadow
    } else if failed || (args.gate.require_source && result.metrics.source_coverage.incomplete()) {
        Enforcement::Block
    } else {
        Enforcement::Pass
    };
    result.metrics.flush_if_enabled(&cfg.telemetry)?;

    if let Some(write_path) = args.write_baseline {
        if result.metrics.source_coverage.incomplete() {
            bail!("refusing to write baseline with incomplete source coverage. Check the text read limit, binary classification and UTF-8 encoding before retrying");
        }
        let mut base = Baseline::from_diagnostics(&result.diagnostics);
        base.provenance = result.provenance.take();
        base.save(&write_path)?;
        eprintln!(
            "Wrote baseline with {} fingerprint(s) to `{write_path}`",
            base.fingerprints.len()
        );
    }

    let format = args.format.map_or(cfg.output.format, Into::into);
    let rules = engine.all_rules();
    write_report_destination(
        args.output.as_deref(),
        format,
        result
            .snapshot
            .as_ref()
            .map_or(root.as_path(), |view| view.root.as_path()),
        &rules,
        &result.diagnostics,
        &result.metrics,
        args.stats,
    )?;

    Ok(ExitCode::from(u8::from(
        result.metrics.enforcement == Enforcement::Block,
    )))
}

fn write_report_destination(
    out_path: Option<&Utf8Path>,
    format: OutputFormat,
    root: &Utf8Path,
    rules: &[lintpile_core::RuleMetadata],
    diagnostics: &[lintpile_core::Diagnostic],
    metrics: &lintpile_telemetry::RunMetrics,
    show_stats: bool,
) -> Result<()> {
    if let Some(path) = out_path {
        let file = fs::File::create(path)
            .with_context(|| format!("failed to create output file `{path}`"))?;
        let mut writer = BufWriter::new(file);
        render_report(
            &mut writer,
            format,
            root,
            rules,
            diagnostics,
            metrics,
            show_stats,
        )
    } else {
        let stdout = io::stdout();
        let mut writer = BufWriter::new(stdout.lock());
        render_report(
            &mut writer,
            format,
            root,
            rules,
            diagnostics,
            metrics,
            show_stats,
        )
    }
}

fn run_fix<F>(
    cwd: &Utf8Path,
    options: &RuleOptions,
    args: FixArgs,
    build_linters: &F,
) -> Result<ExitCode>
where
    F: Fn(&Utf8Path, &LintpileConfig) -> Result<Vec<Box<dyn Linter>>>,
{
    let RunContext {
        policy,
        cfg,
        root,
        vcs,
        engine,
        submission,
    } = prepare_run_context(cwd, options, &args.scope, build_linters)?;

    let policy_root = policy.as_ref().map_or(&root, |view| &view.root);
    let options = RunOptions {
        submission,
        change_scope: args.scope.change_scope(None),
        paths: args.scope.paths,
        baseline: cfg
            .workspace
            .baseline
            .as_ref()
            .map(|p| Baseline::load(&policy_root.join(p)))
            .transpose()?,
        apply_fixes: true,
        unsafe_fixes: args.unsafe_fixes,
        dry_run: args.dry_run || args.diff,
        preview_diff: args.diff || (args.dry_run && matches!(args.format, FixFormat::Agent)),
        ..RunOptions::default()
    };

    let result = engine.run_with_fix_report(&root, &cfg, vcs.as_ref(), &options)?;
    let refused = result
        .fix_notices
        .iter()
        .filter(|n| n.action == lintpile_engine::autofix::FixAction::Refused)
        .count();
    let telemetry_error = if options.dry_run {
        None
    } else {
        result.metrics.flush_if_enabled(&cfg.telemetry).err()
    };
    if matches!(args.format, FixFormat::Agent) {
        let files: Vec<_> = result
            .fix_summaries
            .iter()
            .map(|s| {
                serde_json::json!({
                    "file":s.rel_path, "edits":s.edits_applied, "passes":s.passes, "diff":s.diff,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::json!({
                "schema_version":"lintpile.fix.v1", "dry_run":options.dry_run,
                "summary":{"files":files.len(),"edits":result.metrics.fixes_applied,"refused":refused},
                "files":files, "notices":result.fix_notices,
                "stats":args.stats.then_some(&result.metrics),
                "error":telemetry_error.as_ref().map(ToString::to_string),
            })
        );
    } else {
        print_fix_summary(&result, options.dry_run, args.diff, refused);
        if args.stats {
            eprintln!("{}", serde_json::to_string_pretty(&result.metrics)?);
        }
        if let Some(error) = telemetry_error.as_ref() {
            eprintln!("{error:#}");
        }
    }
    Ok(if refused > 0 || telemetry_error.is_some() {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

fn print_fix_summary(
    result: &lintpile_engine::RunResult,
    dry_run: bool,
    diff_only: bool,
    refused: usize,
) {
    for notice in &result.fix_notices {
        eprintln!(
            "{} {:?} ({:?}) {} {}",
            notice.file,
            notice.action,
            notice.reason,
            notice.rule_ids.join(", "),
            notice.message
        );
    }
    let verb = if dry_run { "Would apply" } else { "Applied" };
    for summary in &result.fix_summaries {
        if let Some(diff) = &summary.diff {
            print!("{diff}");
        } else {
            println!(
                "{verb} {} fix(es) in `{}` ({} pass(es))",
                summary.edits_applied, summary.rel_path, summary.passes
            );
        }
    }
    if !diff_only {
        if result.fix_summaries.is_empty() && refused == 0 {
            println!("No applicable fixes found.");
        } else {
            println!(
                "{verb} {} total fix(es) across {} file(s) in {}ms.",
                result.metrics.fixes_applied,
                result.fix_summaries.len(),
                result.metrics.total_duration_ms
            );
        }
    }
}

fn load_config_and_root(
    cwd: &Utf8Path,
    options: &RuleOptions,
) -> Result<(LintpileConfig, Utf8PathBuf)> {
    let (mut cfg, root) = load_base_config(cwd, options)?;
    context::apply(&root, &mut cfg);
    Ok((cfg, root))
}

fn load_base_config(
    cwd: &Utf8Path,
    options: &RuleOptions,
) -> Result<(LintpileConfig, Utf8PathBuf)> {
    let (mut cfg, cfg_path) = LintpileConfig::load(cwd, options.config.as_deref())?;
    let root = cfg_path
        .as_deref()
        .and_then(Utf8Path::parent)
        .filter(|p| !p.as_str().is_empty())
        .map_or_else(|| cwd.to_path_buf(), Utf8Path::to_path_buf);
    options.apply(cwd, &mut cfg)?;
    Ok((cfg, root))
}
