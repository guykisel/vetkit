//! Native Unreal Engine static analysis linter (`lintpile-unreal`).
//!
//! Combines offline analyzers:
//! - Unreal-dialect `.ini` config parser (`+`/`-`/`.`/`!` operators, duplicate keys, dev `CVars`, `CoreRedirects`)
//! - `BuildGraph` XML semantic DAG & `#Tag` validator (`roxmltree` + `petgraph`)
//! - Unreal C++ GC, `UPROPERTY`/`TObjectPtr`, Incremental Cook & Shipping `check()` checks
//! - Pure-Rust header-only `.uasset` / `.umap` static package & reference-cycle analyzer
//! - Optional Blueprint Tick paths, cue providers, redirector chains, launch references and Enhanced Input contracts from versioned Unreal editor snapshots

pub mod buildgraph;
pub mod cpp;
mod cues;
pub mod ini;
mod input;
mod launch;
mod redirectors;
pub mod uasset;
mod widget;

use std::collections::BTreeMap;

use lintpile_core::{
    Confidence, Diagnostic, FileContext, Linter, LintpileConfig, Location, RuleCategory,
    RuleMetadata, Severity, Span, WorkspaceContext,
};

pub const LINTER_NAME: &str = "unreal";

fn object_path(path: &str) -> bool {
    path.starts_with('/')
        && path.split_once('.').is_some_and(|(package, object)| {
            !object.is_empty() && !object.contains(['/', '.']) && !package.ends_with('/')
        })
        && !path.chars().any(char::is_whitespace)
}

/// Shared helper to construct a span-anchored diagnostic within `lintpile-unreal`.
pub(crate) fn span_diag(
    ctx: &FileContext,
    rule_id: &str,
    severity: Severity,
    category: RuleCategory,
    message: impl Into<String>,
    span: Span,
) -> Diagnostic {
    let loc = Location::file(ctx.rel_path.clone()).with_span(span, ctx.line_col(span.start));
    Diagnostic::new(rule_id, LINTER_NAME, severity, message, loc)
        .with_category(category)
        .with_confidence(Confidence::High)
}

/// File routing is shared by source validation and the individual analyzers.
/// Content and target checks still decide whether a candidate is Unreal-specific.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum SourceKind {
    Ini,
    Input,
    Launch,
    Cues,
    Redirectors,
    Tick(widget::Owner),
    Xml,
    Cpp,
}

impl SourceKind {
    fn snapshot(path: &str) -> Option<Self> {
        if path.ends_with(".unreal-input.json") {
            Some(Self::Input)
        } else if path.ends_with(".unreal-launch.json") {
            Some(Self::Launch)
        } else if path.ends_with(".unreal-cues.json") {
            Some(Self::Cues)
        } else if path.ends_with(".unreal-redirectors.json") {
            Some(Self::Redirectors)
        } else {
            widget::Owner::from_path(path).map(Self::Tick)
        }
    }

    fn from_path(path: &camino::Utf8Path) -> Option<Self> {
        let ext = path.extension()?;
        if let Some(kind) = Self::snapshot(path.as_str()) {
            Some(kind)
        } else if ext.eq_ignore_ascii_case("ini") {
            Some(Self::Ini)
        } else if ext.eq_ignore_ascii_case("xml") {
            Some(Self::Xml)
        } else if lintpile_core::fs::is_cpp_extension(ext) {
            Some(Self::Cpp)
        } else {
            None
        }
    }

    fn enabled(self, cfg: &lintpile_core::UnrealLinterConfig) -> bool {
        match self {
            Self::Ini => cfg.check_ini,
            Self::Input | Self::Launch | Self::Cues | Self::Redirectors | Self::Tick(_) => true,
            Self::Xml => cfg.check_buildgraph,
            Self::Cpp => cfg.check_cpp_cook,
        }
    }

    fn text<'a>(
        self,
        ctx: &'a FileContext,
        cfg: &lintpile_core::UnrealLinterConfig,
    ) -> Option<&'a str> {
        if self.enabled(cfg) && Self::from_path(&ctx.rel_path) == Some(self) {
            ctx.text()
        } else {
            None
        }
    }
}

pub const RULE_PROFILE_CYCLE: &str = "unreal/device-profile-cycle";
pub const RULE_INI_SYNTAX_ERROR: &str = "unreal/ini-syntax-error";
pub const RULE_INI_DUPLICATE_KEY: &str = "unreal/ini-duplicate-key";
pub const RULE_INI_DEV_CVAR: &str = "unreal/ini-dev-cvar-in-config";
pub const RULE_INI_INVALID_REDIRECTOR: &str = "unreal/ini-invalid-redirector";

pub const RULE_BG_XML_ERROR: &str = "unreal/buildgraph-xml-error";
pub const RULE_BG_DUPLICATE_NODE: &str = "unreal/buildgraph-duplicate-node";
pub const RULE_BG_UNDEFINED_REF: &str = "unreal/buildgraph-undefined-ref";
pub const RULE_BG_CYCLE: &str = "unreal/buildgraph-cycle";

pub const RULE_CPP_RAW_UOBJECT_MEMBER: &str = "unreal/cpp-raw-uobject-member";
pub const RULE_CPP_STL_UOBJECT: &str = "unreal/cpp-stl-uobject-container";
pub const RULE_CPP_HARDCODED_GAME_PATH: &str = "unreal/cpp-hardcoded-game-path";
pub const RULE_CPP_GENERATED_INCLUDE_ORDER: &str = "unreal/cpp-generated-include-order";
pub const RULE_CPP_CHECK_SIDE_EFFECT: &str = "unreal/cpp-check-side-effect";
pub const RULE_CPP_TRANSIENT_GC_NOTE: &str = "unreal/cpp-transient-gc-note";

pub const RULE_UASSET_INVALID_HEADER: &str = "unreal/uasset-invalid-header";
pub const RULE_UASSET_OBJECT_REDIRECTOR: &str = "unreal/uasset-object-redirector";
pub const RULE_UASSET_EXCESSIVE_HARD_REFS: &str = "unreal/uasset-excessive-hard-refs";
pub const RULE_UASSET_EDITOR_ONLY_REF: &str = "unreal/uasset-editor-only-ref";
pub const RULE_UASSET_CIRCULAR_REF: &str = "unreal/uasset-circular-reference";

#[derive(Debug, Default)]
pub struct UnrealLinter;

impl UnrealLinter {
    pub fn new() -> Self {
        Self
    }
}

fn rule_meta(
    id: &str,
    name: &str,
    description: &str,
    default_severity: Severity,
    category: RuleCategory,
    confidence: Confidence,
    tags: &[&str],
) -> RuleMetadata {
    RuleMetadata {
        id: id.to_string(),
        linter: LINTER_NAME.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        default_severity,
        category,
        confidence,
        fixable: false,
        tags: tags.iter().map(|s| (*s).to_string()).collect(),
        requires: BTreeMap::new(),
        docs_url: None,
    }
}

impl Linter for UnrealLinter {
    fn expects_source(&self, path: &camino::Utf8Path, config: &LintpileConfig) -> bool {
        let cfg = &config.linters.unreal;
        cfg.enabled && SourceKind::from_path(path).is_some_and(|kind| kind.enabled(cfg))
    }

    fn name(&self) -> &str {
        LINTER_NAME
    }

    fn rules(&self) -> Vec<RuleMetadata> {
        vec![
            rule_meta(
                RULE_PROFILE_CYCLE,
                "Acyclic Unreal device profile inheritance",
                "Checks BaseProfileName chains in one target's *.resolved-deviceprofiles.ini snapshot.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "ini", "device-profile"],
            ),
            rule_meta(
                RULE_INI_SYNTAX_ERROR,
                "Valid Unreal INI syntax",
                "Detects unclosed section headers, malformed key/value lines, or keys outside `[Section]` in Unreal `.ini` configs.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "ini", "config"],
            ),
            rule_meta(
                RULE_INI_DUPLICATE_KEY,
                "Avoid shadowed duplicate INI keys",
                "Flags duplicate plain `Key=Value` entries in the same section where Unreal's `+`/`.` array operator was likely intended.",
                Severity::Warning,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "ini", "config"],
            ),
            rule_meta(
                RULE_INI_DEV_CVAR,
                "Forbid debug/cheat CVars in Default/Shipping INI",
                "Prevents debug or cheat ConsoleVariables from leaking into `Default*.ini` or `Shipping*.ini`.",
                Severity::Error,
                RuleCategory::Security,
                Confidence::High,
                &["unreal", "ini", "shipping", "security"],
            ),
            rule_meta(
                RULE_INI_INVALID_REDIRECTOR,
                "Valid Unreal CoreRedirects syntax",
                "Checks redirect tuple syntax and fields for object, package, enum, game and gameplay tag redirects.",
                Severity::Warning,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "ini", "redirects"],
            ),
            rule_meta(
                redirectors::INVALID,
                "Valid Unreal redirector snapshot",
                "Rejects inconsistent object identities or coverage in *.unreal-redirectors.json.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "redirector"],
            ),
            rule_meta(
                redirectors::CHAIN,
                "Check Asset Registry redirector chains",
                "Checks cycles, null destinations, absent packages and terminal class disagreements.",
                Severity::Warning,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "redirector"],
            ),
            rule_meta(
                cues::INVALID,
                "Valid Unreal Gameplay Cue snapshot",
                "Rejects malformed or inconsistent *.unreal-cues.json evidence.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "cues"],
            ),
            rule_meta(
                cues::PROVIDER,
                "Check required Gameplay Cue providers",
                "Compares required notify paths with the initialized runtime set for registered features.",
                Severity::Warning,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "cues"],
            ),
            rule_meta(
                launch::INVALID,
                "Valid Unreal launch snapshot",
                "Rejects unsupported, inconsistent or out-of-scope *.unreal-launch.json evidence.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "launch"],
            ),
            rule_meta(
                launch::REFERENCE,
                "Resolve Unreal launch references",
                "Checks the editor GameDefaultMap and required menu IDs against typed engine lookups.",
                Severity::Warning,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "launch"],
            ),
            rule_meta(
                input::INVALID,
                "Valid Unreal input snapshot",
                "Rejects invalid or unsupported *.unreal-input.json evidence.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "input"],
            ),
            rule_meta(
                input::MISSING,
                "Map required input actions",
                "Checks a declared device and complete active context set for missing default mappings.",
                Severity::Warning,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "input"],
            ),
            rule_meta(
                widget::INVALID,
                "Valid Unreal widget snapshot",
                "Rejects invalid or unsupported *.unreal-widget.json evidence.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "widget"],
            ),
            rule_meta(
                widget::INVALID_ACTOR,
                "Valid Unreal Actor snapshot",
                "Rejects invalid or unsupported *.unreal-actor.json evidence.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "actor"],
            ),
            rule_meta(
                widget::INVALID_COMPONENT,
                "Valid Unreal ActorComponent snapshot",
                "Rejects invalid or unsupported *.unreal-component.json evidence.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "component"],
            ),
            rule_meta(
                widget::QUERY,
                "Profile actor queries on Blueprint Tick",
                "Finds GameplayStatics actor enumeration on direct Actor, ActorComponent or widget Tick paths.",
                Severity::Hint,
                RuleCategory::Performance,
                Confidence::Low,
                &["unreal", "actor", "blueprint"],
            ),
            rule_meta(
                widget::WRITE,
                "Profile default-value writes on widget Tick",
                "Identifies unconnected default inputs on setters along direct Blueprint Tick execution paths.",
                Severity::Hint,
                RuleCategory::Performance,
                Confidence::Low,
                &["unreal", "widget", "blueprint"],
            ),
            rule_meta(
                RULE_BG_XML_ERROR,
                "Valid BuildGraph XML syntax",
                "Reports XML syntax errors in Unreal BuildGraph scripts with exact spans.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "buildgraph", "xml", "ci"],
            ),
            rule_meta(
                RULE_BG_DUPLICATE_NODE,
                "Unique BuildGraph Node/Aggregate names",
                "Flags duplicate `<Node>` or `<Aggregate>` names inside a BuildGraph XML file.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "buildgraph", "ci"],
            ),
            rule_meta(
                RULE_BG_UNDEFINED_REF,
                "Valid BuildGraph Requires targets and #Tags",
                "Flags `<Node>`/`<Aggregate>` `Requires` references pointing to an undefined node or unproduced `#Tag`.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "buildgraph", "dag"],
            ),
            rule_meta(
                RULE_BG_CYCLE,
                "Acyclic BuildGraph dependency DAG",
                "Detects circular dependency cycles in BuildGraph `<Node>`/`<Aggregate>` graphs using Tarjan's SCC.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "buildgraph", "dag", "graph"],
            ),
            rule_meta(
                RULE_CPP_RAW_UOBJECT_MEMBER,
                "GC-tracked UObject members in UCLASS/USTRUCT",
                "Flags raw `UObject*`/`AActor*` member fields inside reflected classes/structs missing `UPROPERTY()` (and recommends `TObjectPtr<T>` on UE5+).",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "cpp", "gc", "cook"],
            ),
            rule_meta(
                RULE_CPP_STL_UOBJECT,
                "Forbid STL containers holding raw UObject pointers",
                "Reviews STL declarations with raw U/A-named pointer arguments; ownership and GC coverage are not resolved.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::Medium,
                &["unreal", "cpp", "gc"],
            ),
            rule_meta(
                RULE_CPP_HARDCODED_GAME_PATH,
                "Avoid hardcoded /Game/ paths in C++ loaders",
                "Review literal /Game/ asset arguments to Unreal loaders for cook coverage.",
                Severity::Warning,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "cpp", "cook"],
            ),
            rule_meta(
                RULE_CPP_GENERATED_INCLUDE_ORDER,
                "Keep the generated header last",
                "Flags top-level includes after a reflected header's own generated include.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "cpp", "reflection"],
            ),
            rule_meta(
                RULE_CPP_CHECK_SIDE_EFFECT,
                "Forbid mutating side effects inside check()",
                "Flags assignments, `++`/`--` or direct `TQueue::Dequeue` mutations inside `check()`/`checkf()`/`checkSlow()`, which can skip evaluation depending on the build guards.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "cpp", "shipping"],
            ),
            rule_meta(
                RULE_CPP_TRANSIENT_GC_NOTE,
                "Clarify UPROPERTY(Transient) strong GC semantics",
                "Advisory note reminding authors that `UPROPERTY(Transient)` still keeps referenced UObjects alive in GC (use `TWeakObjectPtr` to break cycles).",
                Severity::Hint,
                RuleCategory::Smell,
                Confidence::Medium,
                &["unreal", "cpp", "gc", "smell"],
            ),
            rule_meta(
                RULE_UASSET_INVALID_HEADER,
                "Valid .uasset / .umap package header",
                "Validates the binary `FPackageFileSummary` magic and header structure using bounded header-only reads.",
                Severity::Error,
                RuleCategory::Correctness,
                Confidence::High,
                &["unreal", "uasset", "binary"],
            ),
            rule_meta(
                RULE_UASSET_OBJECT_REDIRECTOR,
                "Review imports with ObjectRedirector class",
                "Flags imports whose class is ObjectRedirector for review in the editor.",
                Severity::Warning,
                RuleCategory::Hygiene,
                Confidence::Medium,
                &["unreal", "uasset", "assets"],
            ),
            rule_meta(
                RULE_UASSET_EXCESSIVE_HARD_REFS,
                "Hard-reference package budget for .uasset files",
                "Warns when a `.uasset`/`.umap` hard-references more `/Game/` packages than configured (CDO memory bloat).",
                Severity::Warning,
                RuleCategory::Performance,
                Confidence::Medium,
                &["unreal", "uasset", "memory", "cook"],
            ),
            rule_meta(
                RULE_UASSET_EDITOR_ONLY_REF,
                "Review editor-like Unreal package imports",
                "Opt in with `linters.unreal.report_editor_imports` to review header imports with editor-like names. They do not establish a runtime dependency or a cook failure.",
                Severity::Hint,
                RuleCategory::Correctness,
                Confidence::Low,
                &["unreal", "uasset", "cook"],
            ),
            rule_meta(
                RULE_UASSET_CIRCULAR_REF,
                "Forbid circular .uasset hard references",
                "Detects circular hard-reference cycles across `.uasset`/`.umap` packages using Tarjan's SCC.",
                Severity::Error,
                RuleCategory::Architecture,
                Confidence::High,
                &["unreal", "uasset", "graph", "cook"],
            ),
        ]
    }

    fn check_file(&self, ctx: &FileContext, config: &LintpileConfig) -> Vec<Diagnostic> {
        let cfg = &config.linters.unreal;
        if !cfg.enabled {
            return Vec::new();
        }
        if let Some(text) = SourceKind::Redirectors.text(ctx, cfg) {
            return redirectors::check(ctx, text);
        }
        if let Some(text) = SourceKind::Cues.text(ctx, cfg) {
            return cues::check(ctx, text);
        }
        if let Some(text) = SourceKind::Launch.text(ctx, cfg) {
            return launch::check(ctx, text);
        }
        if let Some(text) = SourceKind::Input.text(ctx, cfg) {
            return input::check(ctx, text);
        }
        if let Some(SourceKind::Tick(owner)) = SourceKind::from_path(&ctx.rel_path) {
            return ctx
                .text()
                .map_or_else(Vec::new, |text| widget::check(ctx, text, owner));
        }
        let mut out = Vec::new();
        let explicit = config
            .targets
            .keys()
            .any(|key| key.eq_ignore_ascii_case("unreal"));
        out.extend(ini::check_ini_for_target(ctx, cfg, explicit));
        out.extend(buildgraph::check_buildgraph_file(ctx, cfg));
        out.extend(cpp::check_cpp_file(ctx, config));
        out
    }

    fn check_workspace(&self, ctx: &WorkspaceContext, config: &LintpileConfig) -> Vec<Diagnostic> {
        let cfg = &config.linters.unreal;
        if !cfg.enabled {
            return Vec::new();
        }
        uasset::check_uasset_workspace(ctx, cfg)
    }
}
