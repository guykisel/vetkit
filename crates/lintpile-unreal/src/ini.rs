//! Span-preserving Unreal Engine dialect `.ini` parser and static rules.
//!
//! Supports Unreal's array mutation prefixes (`+`, `-`, `.`, `!`), `;` / `#` / `//` comments,
//! `[Section]` headers, duplicate plain-key shadowing detection, dev/cheat `CVar` leakage
//! checks in `Default*.ini` / `Shipping*.ini`, and syntax checks for known redirect settings.

use std::collections::HashMap;

use lintpile_core::{
    Confidence, Diagnostic, FileContext, Hint, Location, RuleCategory, Severity, Span,
    UnrealLinterConfig,
};

use crate::{
    span_diag, SourceKind, LINTER_NAME, RULE_INI_DEV_CVAR, RULE_INI_DUPLICATE_KEY,
    RULE_INI_INVALID_REDIRECTOR, RULE_INI_SYNTAX_ERROR,
};

/// Array operator prefix in Unreal-dialect INI files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IniOp {
    /// Plain assignment `Key=Value` (overwrites prior value in same section).
    Set,
    /// `+Key=Value` (add if unique).
    AddUnique,
    /// `.Key=Value` (add unconditionally).
    AddAlways,
    /// `-Key=Value` (remove matching value).
    Remove,
    /// `!Key=ClearArray` (clear array).
    Clear,
}

#[derive(Debug, Clone)]
pub struct IniEntry {
    pub section: String,
    pub op: IniOp,
    pub key: String,
    pub value: String,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct IniSyntaxError {
    pub message: String,
    pub span: Span,
}

#[derive(Debug, Default)]
pub struct ParsedIni {
    pub entries: Vec<IniEntry>,
    pub errors: Vec<IniSyntaxError>,
}

/// Parses an Unreal Engine `.ini` document preserving exact byte spans.
/// Only named sections contribute entries. An empty header ends the prior
/// section; an unclosed header reports an error without changing section.
pub fn parse_unreal_ini(text: &str) -> ParsedIni {
    let mut parsed = ParsedIni::default();
    let mut current_section = None;
    // Preserve source byte offsets even when the first line starts with a BOM.
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut offset = text.len() - body.len();

    // lintpile-ignore-next-line[project/physical-line-syntax]: Each INI record is line-oriented.
    for raw_line in body.split_inclusive('\n') {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let line_len = line.len();
        parse_ini_line(line, offset, line_len, &mut current_section, &mut parsed);
        offset += raw_line.len();
    }

    parsed
}

// The standard Unreal reader removes unquoted // comments before testing
// the outer brackets. A `]` inside the name does not end the header early.
fn section_header(line: &str) -> Option<&str> {
    let mut rest = line.trim_start().strip_prefix('[')?;
    let mut quoted = false;
    let mut chars = rest.char_indices();
    while let Some((at, ch)) = chars.next() {
        match ch {
            '"' => quoted = !quoted,
            '\\' if quoted => {
                chars.next();
            }
            '/' if !quoted && chars.as_str().starts_with('/') => {
                rest = &rest[..at];
                break;
            }
            _ => (),
        }
    }
    rest.trim_end().strip_suffix(']')
}

// rule-source: unreal/ini-syntax-error parse
fn parse_ini_line<'a>(
    line: &'a str,
    line_start: usize,
    line_len: usize,
    current_section: &mut Option<&'a str>,
    parsed: &mut ParsedIni,
) {
    let trimmed = line.trim();
    if trimmed.is_empty()
        || trimmed.starts_with(';')
        || trimmed.starts_with('#')
        || trimmed.starts_with("//")
    {
        return;
    }

    let leading = line.len().saturating_sub(line.trim_start().len());
    let span = Span::new(line_start + leading, line_start + line_len);

    if trimmed.starts_with('[') {
        if let Some(section_name) = section_header(trimmed).map(str::trim) {
            // A closed header changes section even when its name is empty.
            // None means no header yet; an unclosed line leaves the state alone.
            *current_section = Some(section_name);
            if section_name.is_empty() {
                parsed.errors.push(IniSyntaxError {
                    message: "Empty INI section header `[]`".to_string(),
                    span,
                });
            }
        } else {
            parsed.errors.push(IniSyntaxError {
                message: if trimmed.contains(']') {
                    "INI section header must end with `]` before any // comment"
                } else {
                    "Unclosed INI section header (missing `]`)"
                }
                .to_string(),
                span,
            });
        }
        return;
    }

    let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
        parsed.errors.push(IniSyntaxError {
            message: format!("Malformed INI line missing `=`: `{trimmed}`"),
            span,
        });
        return;
    };

    let Some(section) = *current_section else {
        parsed.errors.push(IniSyntaxError {
            message: format!(
                "INI key `{}` appears before any `[Section]` header",
                raw_key.trim()
            ),
            span,
        });
        return;
    };

    let (op, key_name) = split_unreal_op(raw_key.trim());
    if key_name.is_empty() {
        parsed.errors.push(IniSyntaxError {
            message: "INI entry has an empty key name".to_string(),
            span,
        });
        return;
    }

    // Keep local syntax errors, but do not supply unnamed entries to rules.
    if section.is_empty() {
        return;
    }
    parsed.entries.push(IniEntry {
        section: section.to_owned(),
        op,
        key: key_name.to_string(),
        value: raw_val.trim().to_string(),
        span,
    });
}

fn split_unreal_op(raw_key: &str) -> (IniOp, &str) {
    let mut chars = raw_key.chars();
    match chars.next() {
        Some('+') => (IniOp::AddUnique, chars.as_str().trim()),
        Some('.') => (IniOp::AddAlways, chars.as_str().trim()),
        Some('-') => (IniOp::Remove, chars.as_str().trim()),
        Some('!') => (IniOp::Clear, chars.as_str().trim()),
        _ => (IniOp::Set, raw_key),
    }
}

/// Returns true if the file looks like an Unreal Engine `.ini` configuration file.
pub fn is_unreal_ini_file(ctx: &FileContext) -> bool {
    if SourceKind::from_path(&ctx.rel_path) != Some(SourceKind::Ini) {
        return false;
    }
    let normalized = ctx.rel_path.as_str().replace('\\', "/");
    let lower = normalized.to_ascii_lowercase();
    let name = ctx
        .rel_path
        .file_name()
        .map_or_default(str::to_ascii_lowercase);

    let in_config = lower.contains("/config/") || lower.starts_with("config/");
    (in_config
        && ["default", "base", "shipping"]
            .iter()
            .any(|prefix| name.starts_with(prefix)))
        || ctx.text().is_some_and(|t| {
            t.strip_prefix('\u{feff}').unwrap_or(t).lines().any(|line| {
                section_header(line).is_some_and(|name| {
                    name.eq_ignore_ascii_case("CoreRedirects")
                        || (name
                            .get(.."/Script/".len())
                            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("/Script/"))
                            && !name.contains(['[', ']']))
                })
            })
        })
}

pub fn check_ini_file(ctx: &FileContext, cfg: &UnrealLinterConfig) -> Vec<Diagnostic> {
    check_ini_for_target(ctx, cfg, false)
}

pub(crate) fn check_ini_for_target(
    ctx: &FileContext,
    cfg: &UnrealLinterConfig,
    explicit_target: bool,
) -> Vec<Diagnostic> {
    let Some(text) = SourceKind::Ini.text(ctx, cfg) else {
        return Vec::new();
    };
    let resolved = ctx
        .rel_path
        .file_name()
        .is_some_and(|name| name.ends_with(".resolved-deviceprofiles.ini"));
    if !resolved && !explicit_target && !is_unreal_ini_file(ctx) {
        return Vec::new();
    }

    let parsed = parse_unreal_ini(text);
    let mut diagnostics = Vec::new();

    for err in &parsed.errors {
        diagnostics.push(
            span_diag(
                ctx,
                RULE_INI_SYNTAX_ERROR,
                Severity::Error,
                RuleCategory::Correctness,
                err.message.clone(),
                err.span,
            )
            .with_hint(Hint::new(
                "Ensure every section header is closed with `]` and every non-comment entry has `Key=Value` inside a section.",
            )),
        );
    }

    if resolved && parsed.errors.is_empty() {
        check_profiles(ctx, &parsed.entries, &mut diagnostics);
    }
    check_duplicate_keys(ctx, &parsed.entries, &mut diagnostics);
    check_shipping_cvars(ctx, cfg, &parsed.entries, &mut diagnostics);
    check_redirectors(ctx, &parsed.entries, &mut diagnostics);

    diagnostics
}

// A resolved profile has at most one parent. Remove visited edges so even a
// long shared ancestry is walked once, without recursion or invented SCC edges.
// rule-source: unreal/device-profile-cycle walk
fn check_profiles(ctx: &FileContext, entries: &[IniEntry], out: &mut Vec<Diagnostic>) {
    let mut edges = std::collections::BTreeMap::new();
    for entry in entries {
        let Some(name) = entry.section.strip_suffix(" DeviceProfile") else {
            continue;
        };
        if !entry.key.eq_ignore_ascii_case("BaseProfileName") {
            continue;
        }
        let value = entry.value.as_str();
        let parent = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        if entry.op == IniOp::Set && !parent.is_empty() {
            edges.insert(name, (parent, entry.span));
        } else {
            // No parent or an unresolved array operation: discard stale evidence.
            edges.remove(name);
        }
    }
    while let Some((&start, _)) = edges.first_key_value() {
        let mut path = Vec::new();
        let mut current = start;
        while let Some((parent, span)) = edges.remove(current) {
            path.push((current, span));
            current = parent;
        }
        if let Some(index) = path.iter().position(|&(name, _)| name == current) {
            let cycle = &path[index..];
            let chain = cycle
                .iter()
                .map(|&(name, _)| name)
                .chain([current])
                .collect::<Vec<_>>()
                .join(" -> ");
            let lines = cycle
                .iter()
                .filter_map(|(_, span)| ctx.line_col(span.start).map(|lc| lc.line.to_string()))
                .collect::<Vec<_>>()
                .join(", ");
            out.push(span_diag(ctx, crate::RULE_PROFILE_CYCLE, Severity::Error, RuleCategory::Correctness,
                format!("Device profile inheritance cycle: {chain} (BaseProfileName lines {lines})"), cycle[0].1)
                .with_hint(Hint::new("Change a parent in the target hierarchy and regenerate the resolved profile snapshot.")));
        }
    }
}

// These schemas serialize lists as repeated plain assignments.
fn is_list_entry(localization: bool, section: &str, key: &str) -> bool {
    if section == "/script/gameplaytags.gameplaytagslist" {
        return key == "gameplaytaglist";
    }
    if !localization {
        return false;
    }
    if section == "commonsettings" {
        return matches!(key, "culturestogenerate" | "manifestdependencies");
    }
    section
        .strip_prefix("gathertextstep")
        .is_some_and(|step| !step.is_empty() && step.bytes().all(|b| b.is_ascii_digit()))
        && matches!(
            key,
            "searchdirectorypaths"
                | "filenamefilters"
                | "excludepathfilters"
                | "includepathfilters"
                | "packagefilenamefilters"
        )
}

// rule-source: unreal/ini-duplicate-key unique
fn check_duplicate_keys(
    ctx: &FileContext,
    entries: &[IniEntry],
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut seen: HashMap<(String, String), Span> = HashMap::new();
    let localization = ctx.rel_path.parent().is_some_and(|dir| {
        dir.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("Localization"))
            && dir
                .parent()
                .and_then(camino::Utf8Path::file_name)
                .is_some_and(|name| name.eq_ignore_ascii_case("Config"))
    });
    for entry in entries {
        if entry.op != IniOp::Set {
            continue;
        }
        let map_key = (
            entry.section.to_ascii_lowercase(),
            entry.key.to_ascii_lowercase(),
        );
        if let Some(first_span) = seen.get(&map_key).copied() {
            if is_list_entry(localization, &map_key.0, &map_key.1) {
                continue;
            }
            let loc = Location::file(ctx.rel_path.clone())
                .with_span(entry.span, ctx.line_col(entry.span.start));
            let first_loc = Location::file(ctx.rel_path.clone())
                .with_span(first_span, ctx.line_col(first_span.start));
            diagnostics.push(
                Diagnostic::new(
                    RULE_INI_DUPLICATE_KEY,
                    LINTER_NAME,
                    Severity::Warning,
                    format!(
                        "Duplicate plain key `{}` in `[{}]` silently overwrites the previous assignment",
                        entry.key, entry.section
                    ),
                    loc,
                )
                .with_category(RuleCategory::Correctness)
                .with_confidence(Confidence::High)
                .with_related(first_loc, "First assignment of this key in the same section")
                .with_hint(
                    Hint::new("Use Unreal's `+` or `.` array operator if both entries should be kept, or remove the shadowed duplicate.")
                        .with_steps([
                            format!("If `{}` is an array property, prefix entries with `+` (add unique) or `.` (add always).", entry.key),
                            "If it is a scalar property, keep only the intended single assignment.".to_string(),
                        ]),
                ),
            );
        } else {
            seen.insert(map_key, entry.span);
        }
    }
}

// rule-source: unreal/ini-dev-cvar-in-config scan
fn check_shipping_cvars(
    ctx: &FileContext,
    cfg: &UnrealLinterConfig,
    entries: &[IniEntry],
    diagnostics: &mut Vec<Diagnostic>,
) {
    let name = ctx
        .rel_path
        .file_name()
        .map_or_default(str::to_ascii_lowercase);
    let is_shipping_or_default = name.starts_with("default") || name.starts_with("shipping");
    if !is_shipping_or_default || cfg.forbid_shipping_cvars.is_empty() {
        return;
    }

    for entry in entries {
        // Check local writes, not the effective value after merging config layers.
        if !matches!(entry.op, IniOp::Set | IniOp::AddUnique | IniOp::AddAlways)
            || !(entry.section.eq_ignore_ascii_case("ConsoleVariables")
                || entry.section.eq_ignore_ascii_case("SystemSettings"))
        {
            continue;
        }
        let is_forbidden = cfg
            .forbid_shipping_cvars
            .iter()
            .any(|cvar| cvar.eq_ignore_ascii_case(&entry.key));
        if !is_forbidden || !is_truthy_cvar_value(&entry.value) {
            continue;
        }
        let loc = Location::file(ctx.rel_path.clone())
            .with_span(entry.span, ctx.line_col(entry.span.start));
        diagnostics.push(
            Diagnostic::new(
                RULE_INI_DEV_CVAR,
                LINTER_NAME,
                Severity::Error,
                format!(
                    "Debug/cheat CVar `{}` is assigned `{}` in `{}`",
                    entry.key, entry.value, ctx.rel_path
                ),
                loc,
            )
            .with_category(RuleCategory::Security)
            .with_confidence(Confidence::High)
            .with_hint(
                Hint::new("Disable debug/cheat CVars in Default/Shipping configs or move them to a non-shipping development profile.")
                    .with_steps([
                        format!("Set `{}=0` or remove it from `{}`.", entry.key, ctx.rel_path),
                        "If needed locally, place it in a developer-only override INI excluded from Shipping builds.".to_string(),
                    ]),
            ),
        );
    }
}

fn is_truthy_cvar_value(val: &str) -> bool {
    let cleaned = val.split(';').next().unwrap_or(val).trim();
    if cleaned.eq_ignore_ascii_case("true") {
        return true;
    }
    cleaned.parse::<f64>().is_ok_and(|n| n != 0.0)
}

mod redirects;

// rule-source: unreal/ini-invalid-redirector parse
fn check_redirectors(ctx: &FileContext, entries: &[IniEntry], diagnostics: &mut Vec<Diagnostic>) {
    for entry in entries {
        if entry.op == IniOp::Clear || !redirects::is_redirect_setting(&entry.section, &entry.key) {
            continue;
        }
        if let Some(reason) = redirects::redirect_error(&entry.key, &entry.value) {
            let loc = Location::file(ctx.rel_path.clone())
                .with_span(entry.span, ctx.line_col(entry.span.start));
            diagnostics.push(
                Diagnostic::new(
                    RULE_INI_INVALID_REDIRECTOR,
                    LINTER_NAME,
                    Severity::Warning,
                    format!("Malformed Unreal redirector `{}` ({reason})", entry.key),
                    loc,
                )
                .with_category(RuleCategory::Correctness)
                .with_confidence(Confidence::High)
                .with_hint(Hint::new(format!("For {}, {reason}.", entry.key))),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8PathBuf;
    use lintpile_core::{FileContext, UnrealLinterConfig};
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn handles_bom_and_redirect_variants_without_losing_source_offsets() {
        let ini = concat!(
            "\u{feff}[CoreRedirects]\r\n",
            "+EnumRedirects=(OldName=\"EKind\",ValueChanges=((\"A\",\"B\")))\r\n",
            "+PackageRedirects=(OldName=\"/Game/Obsolete\",Removed=true)\r\n",
            "[/Script/GameplayTags.GameplayTagsSettings]\r\n",
            "+GameplayTagRedirects=(OldTagName=\"A.B\",NewTagName=\"A.C\")\r\n",
            "+GameplayTagRedirects=(OldTagName=\"Bad\")\r\n",
        );
        let ctx = FileContext::from_bytes(
            "test.ini".into(),
            "test.ini".into(),
            ini.as_bytes().to_vec(),
        );
        let diagnostics = check_ini_file(&ctx, &UnrealLinterConfig::default());
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].rule_id, RULE_INI_INVALID_REDIRECTOR);
        let span = diagnostics[0].location.span.unwrap();
        assert_eq!(
            ctx.snippet(span),
            Some("+GameplayTagRedirects=(OldTagName=\"Bad\")")
        );
    }

    #[test]
    fn full_line_comments_preserve_ordered_assignments_and_duplicate_evidence() {
        for newline in ["\n", "\r\n"] {
            let source = [
                "\u{feff}// before the first section",
                "  [Game] // settings",
                "// note",
                "// K=ignored",
                "  // K=ignored again",
                "; K=ignored",
                "# K=ignored",
                "K=\"https://example.org/é\"",
                "\t// [Other]",
                "K=last",
            ]
            .join(newline);
            let parsed = parse_unreal_ini(&source);
            assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
            let entries: Vec<_> = parsed
                .entries
                .iter()
                .map(|e| {
                    (
                        e.section.as_str(),
                        e.key.as_str(),
                        e.value.as_str(),
                        &source[e.span.start..e.span.end],
                    )
                })
                .collect();
            assert_eq!(
                entries,
                [
                    (
                        "Game",
                        "K",
                        "\"https://example.org/é\"",
                        "K=\"https://example.org/é\""
                    ),
                    ("Game", "K", "last", "K=last"),
                ]
            );
            let path = "Config/DefaultEngine.ini";
            let ctx = FileContext::from_bytes(path.into(), path.into(), source.as_bytes().to_vec());
            let hits = check_ini_file(&ctx, &UnrealLinterConfig::default());
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].rule_id, RULE_INI_DUPLICATE_KEY);
            assert_eq!(hits[0].location.span, Some(parsed.entries[1].span));
            assert_eq!(hits[0].related.len(), 1);
            assert_eq!(
                hits[0].related[0].location.span,
                Some(parsed.entries[0].span)
            );
        }
    }

    #[test]
    fn unnamed_entries_keep_syntax_checks_without_orphan_errors() {
        let source = "Before=1\r\n[]\r\nK=1\r\nK=2\r\n=bad\r\n[Game]\r\nK=3\r\n";
        let parsed = parse_unreal_ini(source);
        let errors: Vec<_> = parsed
            .errors
            .iter()
            .map(|e| &source[e.span.start..e.span.end])
            .collect();
        assert_eq!(errors, ["Before=1", "[]", "=bad"]);
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].section, "Game");
        assert_eq!(parsed.entries[0].value, "3");
    }

    #[test]
    fn empty_headers_end_named_sections_but_unclosed_headers_do_not() {
        for (header, retains_section) in [
            ("[]", false),
            ("[  ]", false),
            ("[Game", true),
            ("Oops", true),
        ] {
            let source = format!(
                "[ConsoleVariables]\nOld=1\n{header}\nK=1\n+r.ForceDebugViewModes=1\n\
                 [ConsoleVariables]\nK=2\nK=3\nOld=2\n+r.ForceDebugViewModes=true\n\
                 [CoreRedirects]\n{header}\n+ClassRedirects=(OldName=Maybe)\n\
                 [CoreRedirects]\n+ClassRedirects=(OldName=Bad)\n"
            );
            let path = "Config/DefaultEngine.ini";
            let ctx = FileContext::from_bytes(path.into(), path.into(), source.into_bytes());
            let hits = check_ini_file(&ctx, &UnrealLinterConfig::default());
            let mut actual: Vec<_> = hits
                .iter()
                .map(|hit| {
                    let line = hit.location.line_col.unwrap().line;
                    let first = hit
                        .related
                        .first()
                        .map(|r| r.location.line_col.unwrap().line);
                    (line, hit.rule_id.as_str(), first)
                })
                .collect();
            actual.sort_unstable();
            let mut expected = vec![(3, RULE_INI_SYNTAX_ERROR, None)];
            if retains_section {
                expected.push((5, RULE_INI_DEV_CVAR, None));
                expected.push((7, RULE_INI_DUPLICATE_KEY, Some(4)));
            }
            expected.extend([
                (
                    8,
                    RULE_INI_DUPLICATE_KEY,
                    Some(if retains_section { 4 } else { 7 }),
                ),
                (9, RULE_INI_DUPLICATE_KEY, Some(2)),
                (10, RULE_INI_DEV_CVAR, None),
                (12, RULE_INI_SYNTAX_ERROR, None),
            ]);
            if retains_section {
                expected.push((13, RULE_INI_INVALID_REDIRECTOR, None));
            }
            expected.push((15, RULE_INI_INVALID_REDIRECTOR, None));
            assert_eq!(actual, expected, "{header}");
        }
    }

    #[test]
    fn shipping_cvars_require_a_supported_section_and_a_write() {
        for (section, entry, expected) in [
            ("ConsoleVariables", "r.ForceDebugViewModes=1", true),
            ("systemSETTINGS", "R.ForceDebugViewModes=true", true),
            ("consolevariables", "+r.ForceDebugViewModes=1", true),
            ("ConsoleVariables", ".r.ForceDebugViewModes=1", true),
            ("ConsoleVariables", "-r.ForceDebugViewModes=1", false),
            ("SystemSettings", "!r.ForceDebugViewModes=1", false),
            ("ConsoleVariables", "r.ForceDebugViewModes=0", false),
            ("MyConsoleVariablesNotes", "r.ForceDebugViewModes=1", false),
        ] {
            let path = "Config/DefaultEngine.ini";
            let ini = format!("[{section}]\n{entry}\n");
            let ctx = FileContext::from_bytes(path.into(), path.into(), ini.into_bytes());
            let diags = check_ini_file(&ctx, &UnrealLinterConfig::default());
            assert_eq!(diags.len(), usize::from(expected), "{section}: {entry}");
            if let Some(diag) = diags.first() {
                assert_eq!(diag.rule_id, RULE_INI_DEV_CVAR);
                assert_eq!(ctx.snippet(diag.location.span.unwrap()), Some(entry));
            }
        }
    }

    #[test]
    fn detects_duplicate_keys_dev_cvars_and_bad_redirectors() {
        let ini = "\
[/Script/Engine.Engine]
bSmoothFrameRate=true
bSmoothFrameRate=false
+ActiveGameNameRedirects=(OldGameName=\"/Script/Old\",NewGameName=\"/Script/New\")
+ActiveGameNameRedirects=(OldGameName=\"/Script/Broken\")

[ConsoleVariables]
r.ForceDebugViewModes=1
net.AllowCheats=0
";
        let ctx = FileContext::from_bytes(
            Utf8PathBuf::from("Config/DefaultEngine.ini"),
            Utf8PathBuf::from("Config/DefaultEngine.ini"),
            ini.as_bytes().to_vec(),
        );
        let diags = check_ini_file(&ctx, &UnrealLinterConfig::default());
        let ids: Vec<&str> = diags.iter().map(|d| d.rule_id.as_str()).collect();
        assert!(ids.contains(&RULE_INI_DUPLICATE_KEY), "ids={ids:?}");
        assert!(ids.contains(&RULE_INI_DEV_CVAR), "ids={ids:?}");
        assert!(ids.contains(&RULE_INI_INVALID_REDIRECTOR), "ids={ids:?}");
        assert_eq!(diags.len(), 3);
    }

    #[test]
    fn repeated_list_entries_are_scoped_to_their_config_schema() {
        for (file, section, key, expected) in [
            (
                "Config/Localization/Game.ini",
                "CommonSettings",
                "CulturesToGenerate",
                0,
            ),
            (
                "Config/Localization/Game.ini",
                "GatherTextStep12",
                "FileNameFilters",
                0,
            ),
            (
                "Config/Localization/Game.ini",
                "GatherTextStepX",
                "FileNameFilters",
                1,
            ),
            ("Config/Game.ini", "CommonSettings", "CulturesToGenerate", 1),
            (
                "Config/Localization/Game.ini",
                "CommonSettings",
                "SourcePath",
                1,
            ),
            (
                "Tags.ini",
                "/Script/GameplayTags.GameplayTagsList",
                "GameplayTagList",
                0,
            ),
            ("Tags.ini", "Other", "GameplayTagList", 1),
        ] {
            let text = format!("[{section}]\n{key}=A\n{key}=B\n");
            let path = Utf8PathBuf::from(file);
            let ctx = FileContext::from_bytes(path.clone(), path, text.into_bytes());
            let diags = check_ini_for_target(&ctx, &UnrealLinterConfig::default(), true);
            assert_eq!(diags.len(), expected, "{file} {section} {key}");
        }
    }

    #[test]
    fn allows_unreal_array_operators_without_duplicate_warning() {
        let ini = "\
[/Script/Engine.GameEngine]
!NetDriverDefinitions=ClearArray
+NetDriverDefinitions=(DefName=\"GameNetDriver\")
+NetDriverDefinitions=(DefName=\"DemoNetDriver\")
.ServerActors=MyActorA
.ServerActors=MyActorB
-ServerActors=LegacyActor
";
        let ctx = FileContext::from_bytes(
            Utf8PathBuf::from("Config/DefaultEngine.ini"),
            Utf8PathBuf::from("Config/DefaultEngine.ini"),
            ini.as_bytes().to_vec(),
        );
        let diags = check_ini_file(&ctx, &UnrealLinterConfig::default());
        assert!(diags.is_empty(), "unexpected diags: {diags:?}");
    }

    #[test]
    fn detects_unclosed_section_and_key_outside_section() {
        let ini = "OrphanKey=1\n[BrokenSection\nGood=2\n";
        let ctx = FileContext::from_bytes(
            Utf8PathBuf::from("Config/DefaultGame.ini"),
            Utf8PathBuf::from("Config/DefaultGame.ini"),
            ini.as_bytes().to_vec(),
        );
        let diags = check_ini_file(&ctx, &UnrealLinterConfig::default());
        assert!(
            diags
                .iter()
                .filter(|d| d.rule_id == RULE_INI_SYNTAX_ERROR)
                .count()
                >= 2
        );
    }

    #[test]
    fn header_recovery_uses_the_outer_brackets_and_keeps_quoted_slashes() {
        // Outside quotes a backslash cannot hide the start of a comment.
        assert_eq!(section_header(r"[Folder\// note]"), None);
        assert_eq!(section_header(r#"["a\"//b"] // note"#), Some(r#""a\"//b""#));
        let parsed = parse_unreal_ini(
            "[Game]\n[CoreRedirects]junk\nA=1\n[CoreRedirects][Game]\nB=2\n[\"a//b\"] // note\nC=3\n",
        );
        assert_eq!(parsed.errors.len(), 1);
        let sections: Vec<_> = parsed.entries.iter().map(|e| e.section.as_str()).collect();
        assert_eq!(sections, ["Game", "CoreRedirects][Game", "\"a//b\""]);
    }

    #[test]
    fn discovery_and_parsing_require_a_complete_section_header() {
        let cfg = UnrealLinterConfig::default();
        for (section, entry) in [
            ("CoreRedirects", "+ClassRedirects=(OldName=Bad)"),
            (
                "/Script/Engine.Engine",
                "+ActiveGameNameRedirects=(OldGameName=Bad)",
            ),
        ] {
            for (suffix, recognized, syntax_error) in [
                (" \t", true, false),
                ("// comment ]", true, false),
                ("  // [Game]", true, false),
                ("junk", false, true),
                (" ; note", false, true),
                (" # note", false, true),
                ("[Game]", false, false),
            ] {
                let header = format!("[{section}]{suffix}");
                let source = format!("[Game]\r\n{header}\r\n{entry}\r\n");
                let plugin = FileContext::from_bytes(
                    "Plugin.ini".into(),
                    "Plugin.ini".into(),
                    source.as_bytes().to_vec(),
                );
                assert_eq!(is_unreal_ini_file(&plugin), recognized, "{header}");
                let source =
                    format!("{source}[CoreRedirects]\r\n+ClassRedirects=(OldName=Last)\r\n");
                let path = "Config/DefaultEngine.ini";
                let ctx = FileContext::from_bytes(path.into(), path.into(), source.into_bytes());
                let hits = check_ini_file(&ctx, &cfg);
                let actual: Vec<_> = hits
                    .iter()
                    .map(|hit| {
                        (
                            hit.rule_id.as_str(),
                            ctx.snippet(hit.location.span.unwrap()).unwrap(),
                        )
                    })
                    .collect();
                let mut expected = Vec::new();
                if syntax_error {
                    expected.push((RULE_INI_SYNTAX_ERROR, header.as_str()));
                } else if recognized {
                    expected.push((RULE_INI_INVALID_REDIRECTOR, entry));
                }
                expected.push((
                    RULE_INI_INVALID_REDIRECTOR,
                    "+ClassRedirects=(OldName=Last)",
                ));
                assert_eq!(actual, expected, "{header}");
            }
        }
    }

    #[test]
    fn standalone_ini_discovery_preserves_redirects_across_header_case() {
        let cfg = UnrealLinterConfig::default();
        for (header, entry) in [
            ("[coreredirects]", "+ClassRedirects=(OldName=Old)"),
            (
                "[/sCrIpT/Engine.Engine]",
                "+ActiveGameNameRedirects=(OldGameName=Old)",
            ),
        ] {
            let source = format!("\u{feff}  {header}\r\n{entry}\r\n");
            let ctx = FileContext::from_bytes(
                "Plugin.ini".into(),
                "Plugin.ini".into(),
                source.into_bytes(),
            );
            let hits = check_ini_file(&ctx, &cfg);
            assert_eq!(hits.len(), 1, "{header}");
            assert_eq!(hits[0].rule_id, RULE_INI_INVALID_REDIRECTOR);
            assert_eq!(ctx.snippet(hits[0].location.span.unwrap()), Some(entry));
        }
        // A malformed line makes accidental activation observable even when
        // the section itself would never select a redirect schema.
        for header in [
            "[CoreRedirectsExtra]",
            "[ CoreRedirects ]",
            "[/Scripts/Game]",
            ";[coreredirects]",
            "[Tool]",
            "[CoreRedirectsé]",
        ] {
            let source = format!("{header}\nFollowRedirects=true\ninvalid\n");
            let ctx =
                FileContext::from_bytes("tool.ini".into(), "tool.ini".into(), source.into_bytes());
            assert!(check_ini_file(&ctx, &cfg).is_empty(), "{header}");
            assert!(check_ini_for_target(&ctx, &cfg, true)
                .iter()
                .any(|d| d.rule_id == RULE_INI_SYNTAX_ERROR));
        }
    }

    #[test]
    fn generic_config_needs_unreal_evidence_or_an_explicit_target() {
        let ctx = FileContext::from_bytes(
            "config/tool.ini".into(),
            "config/tool.ini".into(),
            b"name=test\n".to_vec(),
        );
        let cfg = UnrealLinterConfig::default();
        assert_eq!(check_ini_file(&ctx, &cfg), [] as [Diagnostic; 0]);
        assert!(check_ini_for_target(&ctx, &cfg, true)
            .iter()
            .any(|d| d.rule_id == RULE_INI_SYNTAX_ERROR));
    }

    proptest! {
        #[test]
        fn ini_parser_never_panics_and_spans_stay_in_bounds(input in ".*") {
            let parsed = parse_unreal_ini(&input);
            for entry in &parsed.entries {
                prop_assert!(entry.span.start <= entry.span.end);
                prop_assert!(entry.span.end <= input.len());
            }
            for err in &parsed.errors {
                prop_assert!(err.span.start <= err.span.end);
                prop_assert!(err.span.end <= input.len());
            }
        }
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    fn cycles(path: &str, text: &str) -> Vec<Diagnostic> {
        let ctx = FileContext::from_bytes(path.into(), path.into(), text.as_bytes().to_vec());
        check_ini_file(&ctx, &UnrealLinterConfig::default())
            .into_iter()
            .filter(|d| d.rule_id == "unreal/device-profile-cycle")
            .collect()
    }

    #[test]
    fn effective_device_profile_cycles() {
        let path = "Handheld.resolved-deviceprofiles.ini";
        let text = "[Child DeviceProfile]\nBaseProfileName=Portable\n[Handheld DeviceProfile]\nBaseProfileName=Portable\n[Portable DeviceProfile]\nBaseProfileName=\"Handheld\"\n";
        let found = cycles(path, text);
        assert_eq!(found.len(), 1);
        assert!(found[0]
            .message
            .contains("Portable -> Handheld -> Portable"));
        let span = found[0].location.span.unwrap();
        assert_eq!(&text[span.start..span.end], "BaseProfileName=\"Handheld\"");
        for quiet in [
            format!("{text}BaseProfileName=\n"),
            format!("{text}BaseProfileName=EngineRoot\n"),
            format!("{text}!BaseProfileName=ClearArray\n"),
            text.replace("Portable DeviceProfile", "Portable Other"),
        ] {
            assert_eq!(cycles(path, &quiet).len(), 0);
        }
        assert_eq!(cycles("Config/DefaultDeviceProfiles.ini", text).len(), 0);
        assert_eq!(
            cycles(path, "[A DeviceProfile]\nBaseProfileName=A").len(),
            1
        );
    }
}
