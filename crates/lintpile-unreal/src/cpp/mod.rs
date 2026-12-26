//! Unreal Engine C++ Garbage Collection, `UPROPERTY`/`TObjectPtr`, Incremental Cook,
//! and Shipping assertion safety checks.
//!
//! Designed to avoid classic Unreal false positives:
//! - Uses direct fields of reflected class bodies, not method parameters or stack locals.
//! - Supports studio-fork macro aliases via `UnrealAliasesConfig`.

mod generated;
mod queue;
mod reflection;

use lintpile_core::{
    version_satisfies, Confidence, Diagnostic, FileContext, Hint, LintpileConfig, Location,
    RuleCategory, Severity, Span, UnrealLinterConfig,
};

use crate::{
    LINTER_NAME, RULE_CPP_CHECK_SIDE_EFFECT, RULE_CPP_HARDCODED_GAME_PATH,
    RULE_CPP_RAW_UOBJECT_MEMBER, RULE_CPP_STL_UOBJECT, RULE_CPP_TRANSIENT_GC_NOTE,
};

const UNREAL_MARKERS: &[&str] = &[
    "UCLASS",
    "USTRUCT",
    "GENERATED_BODY",
    "GENERATED_UCLASS_BODY",
    "UPROPERTY",
    "UFUNCTION",
    "TObjectPtr",
    "ConstructorHelpers",
    "StaticLoadObject",
    "LoadObject<",
    "UE_LOG",
    "checkf",
];

const STL_CONTAINERS: &[&str] = &[
    "vector",
    "unordered_map",
    "map",
    "set",
    "unordered_set",
    "list",
    "deque",
];

const HARDCODED_LOADER_CALLS: &[&str] = &[
    "StaticLoadObject",
    "LoadObject",
    "FindObject",
    "FObjectFinder",
    "FClassFinder",
];

// A split "/Ga" "me/" still starts one literal with a slash.
fn may_have_loader_path(text: &str) -> bool {
    text.contains("\"/") && HARDCODED_LOADER_CALLS.iter().any(|s| text.contains(s))
}

/// Returns true if the file is a C++ file containing Unreal markers (or in an Unreal target repo).
pub fn is_unreal_cpp_file(ctx: &FileContext, config: &LintpileConfig) -> bool {
    if crate::SourceKind::from_path(&ctx.rel_path) != Some(crate::SourceKind::Cpp) {
        return false;
    }
    let Some(text) = ctx.text() else {
        return false;
    };
    if UNREAL_MARKERS.iter().any(|m| text.contains(m))
        || has_reflection(text, &config.linters.unreal)
    {
        return true;
    }
    config
        .targets
        .keys()
        .any(|k| k.eq_ignore_ascii_case("unreal"))
        && (text.contains("check") || text.contains("std") || may_have_loader_path(text))
}

pub fn check_cpp_file(ctx: &FileContext, config: &LintpileConfig) -> Vec<Diagnostic> {
    let cfg = &config.linters.unreal;
    if !cfg.check_cpp_cook || !is_unreal_cpp_file(ctx, config) {
        return Vec::new();
    }
    let Some(text) = ctx.text() else {
        return Vec::new();
    };

    let mut diagnostics = Vec::new();
    check_syntax(ctx, text, config, &mut diagnostics);
    diagnostics
}

fn has_reflection(text: &str, cfg: &UnrealLinterConfig) -> bool {
    cfg.aliases
        .reflected_type_macros
        .iter()
        .any(|m| !m.is_empty() && text.contains(m))
}

fn emit_raw_uobject_member(
    ctx: &FileContext,
    span: Span,
    type_name: &str,
    recommend_tobjectptr: bool,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let loc = Location::file(ctx.rel_path.clone()).with_span(span, ctx.line_col(span.start));
    let replacement_hint = if recommend_tobjectptr {
        format!("Annotate with `UPROPERTY()` and prefer `TObjectPtr<{type_name}>` on Unreal Engine 5+ for GC and Zen Incremental Cook tracking.")
    } else {
        format!("Annotate `{type_name}*` with `UPROPERTY()` so Unreal's Garbage Collector tracks this reference.")
    };
    diagnostics.push(
        Diagnostic::new(
            RULE_CPP_RAW_UOBJECT_MEMBER,
            LINTER_NAME,
            Severity::Error,
            format!(
                "Raw `{type_name}*` member in UCLASS/USTRUCT without `UPROPERTY()` risks dangling GC pointers"
            ),
            loc,
        )
        .with_category(RuleCategory::Correctness)
        .with_confidence(Confidence::High)
        .with_hint(Hint::new(replacement_hint).with_steps([
            "Add `UPROPERTY()` above the member declaration for strong GC tracking.".to_string(),
            format!("If the reference should not keep the object alive, use `TWeakObjectPtr<{type_name}>` instead."),
        ])),
    );
}

fn emit_transient_gc_note(
    ctx: &FileContext,
    span: Span,
    type_name: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let loc = Location::file(ctx.rel_path.clone()).with_span(span, ctx.line_col(span.start));
    diagnostics.push(
        Diagnostic::new(
            RULE_CPP_TRANSIENT_GC_NOTE,
            LINTER_NAME,
            Severity::Hint,
            format!(
                "`UPROPERTY(Transient)` on `{type_name}` skips serialization but still keeps the target alive in GC"
            ),
            loc,
        )
        .with_category(RuleCategory::Smell)
        .with_confidence(Confidence::Medium)
        .with_hint(Hint::new(
            "Keep `UPROPERTY(Transient)` if a strong runtime-only GC reference is intended; switch to `TWeakObjectPtr<T>` if you intended a non-owning reference.",
        )),
    );
}

fn location(ctx: &FileContext, node: tree_sitter::Node<'_>) -> Location {
    let span = Span::new(node.start_byte(), node.end_byte());
    Location::file(ctx.rel_path.clone()).with_span(span, ctx.line_col(span.start))
}

// rule-source: unreal/cpp-stl-uobject-container tree
fn container(ctx: &FileContext, text: &str, node: tree_sitter::Node<'_>) -> Option<Diagnostic> {
    let ty = node.child_by_field_name("type")?;
    if ty.kind() != "qualified_identifier"
        || ty.has_error()
        || node.child_by_field_name("declarator")?.kind() == "function_declarator"
    {
        return None;
    }
    let scope = ty.child_by_field_name("scope")?;
    let template = ty.child_by_field_name("name")?;
    let name = &text[template.child_by_field_name("name")?.byte_range()];
    if &text[scope.byte_range()] != "std" || !STL_CONTAINERS.contains(&name) {
        return None;
    }
    let args = template.child_by_field_name("arguments")?;
    let mut cursor = args.walk();
    let has_pointer = args.named_children(&mut cursor).any(|arg| {
        arg.child_by_field_name("declarator")
            .is_some_and(|decl| decl.kind() == "abstract_pointer_declarator")
            && arg
                .child_by_field_name("type")
                .is_some_and(|t| is_unreal_uobject_type_name(&text[t.byte_range()]))
    });
    has_pointer.then(|| Diagnostic::new(RULE_CPP_STL_UOBJECT, LINTER_NAME, Severity::Error,
        format!("Check GC tracking of raw object pointers in `std::{name}`"), location(ctx, ty))
        .with_category(RuleCategory::Correctness)
        .with_confidence(Confidence::Medium)
        .with_hint(Hint::new("If these pointers must survive GC, use reflected storage or report references to the collector. For non-owning references consider TWeakObjectPtr.")))
}

// Stay inside the condition, not checkf's diagnostic-only formatting arguments.
// Walk iteratively: deeply nested expressions must not consume the Rust stack.
fn mutation<'a>(condition: tree_sitter::Node<'a>, text: &str) -> Option<tree_sitter::Node<'a>> {
    let mut pending = vec![condition];
    let mut cursor = condition.walk();
    while let Some(node) = pending.pop() {
        match node.kind() {
            "assignment_expression" | "update_expression" => return Some(node),
            "sizeof_expression"
            | "alignof_expression"
            | "noexcept_expression"
            | "requires_expression"
            | "decltype"
            // Local type definitions in an invoked body do not run their members.
            | "class_specifier" | "struct_specifier" | "union_specifier" => continue,
            // Constructing a closure evaluates its init-captures, not its body.
            "lambda_expression" => {
                pending.extend(node.child_by_field_name("captures"));
                continue;
            }
            "call_expression" => {
                if let Some(callee) = node
                    .child_by_field_name("function")
                    .and_then(strip_parentheses)
                {
                    // The C++ grammar represents noexcept(expr) as a call.
                    if &text[callee.byte_range()] == "noexcept" {
                        continue;
                    }
                    // Only a directly invoked lambda proves the body is a call target.
                    // Push in reverse source order to preserve the first mutation span.
                    if callee.kind() == "lambda_expression" {
                        pending.extend(node.child_by_field_name("arguments"));
                        pending.extend(callee.child_by_field_name("body"));
                        pending.push(callee);
                        continue;
                    }
                }
            }
            _ => (),
        }
        let start = pending.len();
        pending.extend(node.named_children(&mut cursor));
        pending[start..].reverse();
    }
    None
}

// tree-sitter-cpp recovers literal.operator()() as a call on the literal
// with an ERROR containing just ".operator()" before the argument list.
// In that one shape mutation() already walks the correct direct callee.
fn recovered_lambda_call(error: tree_sitter::Node<'_>) -> bool {
    let Some(call) = error.parent() else {
        return false;
    };
    let Some(function) = call.child_by_field_name("function") else {
        return false;
    };
    call.kind() == "call_expression"
        && function.end_byte() <= error.start_byte()
        && strip_parentheses(function).is_some_and(|n| n.kind() == "lambda_expression")
        && call
            .child_by_field_name("arguments")
            .is_some_and(|args| error.end_byte() <= args.start_byte())
        && nodes(error)
            .skip(1)
            .map(|n| n.kind())
            .filter(|kind| *kind != "comment")
            .eq([".", "operator_name", "operator", "()"])
}

// rule-source: unreal/cpp-check-side-effect tree
fn assertion(
    ctx: &FileContext,
    text: &str,
    node: tree_sitter::Node<'_>,
    queues: &queue::Queues<'_>,
) -> Option<Diagnostic> {
    let function = node.child_by_field_name("function")?;
    if function.kind() != "identifier" {
        return None;
    }
    let name = &text[function.byte_range()];
    let guard = match name {
        "check" | "checkf" => "DO_CHECK",
        "checkSlow" => "DO_GUARD_SLOW",
        _ => return None,
    };
    let args = node.child_by_field_name("arguments")?;
    if args.has_error()
        && nodes(args).any(|n| n.is_missing() || (n.is_error() && !recovered_lambda_call(n)))
    {
        return None;
    }
    let condition = argument(args, 0)?;
    let diagnostic = if let Some(site) = mutation(condition, text) {
        Diagnostic::new(
            RULE_CPP_CHECK_SIDE_EFFECT,
            LINTER_NAME,
            Severity::Error,
            format!("Mutation in `{name}` may not execute when {guard} is disabled"),
            location(ctx, site),
        )
    } else {
        let call = queues.dequeue(node, condition, text)?;
        Diagnostic::new(RULE_CPP_CHECK_SIDE_EFFECT, LINTER_NAME, Severity::Error,
            format!("`TQueue::Dequeue` in `{name}` may skip removing the item and writing the output when {guard} is disabled"), location(ctx,call))
            .with_context_fingerprint(&text[call.byte_range()])
    };
    Some(diagnostic
        .with_category(RuleCategory::Correctness).with_confidence(Confidence::High)
        .with_hint(Hint::new("Move required mutations outside the assertion so they run in all build configurations.")))
}

fn check_syntax(
    ctx: &FileContext,
    text: &str,
    config: &LintpileConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let loaders = may_have_loader_path(text);
    let assertions = text.contains("check");
    let containers = text.contains("std") && STL_CONTAINERS.iter().any(|s| text.contains(s));
    let reflected = has_reflection(text, &config.linters.unreal);
    if !reflected && !loaders && !assertions && !containers {
        return;
    }
    let Some(tree) = parse_cpp(text) else {
        return;
    };
    if reflected {
        let recommend = config
            .targets
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("unreal"))
            .is_none_or(|(_, v)| version_satisfies(v, ">=5.0"));
        reflection::check(
            ctx,
            text,
            tree.root_node(),
            &config.linters.unreal.aliases,
            recommend,
            diagnostics,
        );
    }
    if !loaders && !assertions && !containers {
        return;
    }
    let queues = if assertions {
        queue::Queues::collect(tree.root_node(), text)
    } else {
        queue::Queues::default()
    };
    for node in nodes(tree.root_node()) {
        if assertions && node.kind() == "call_expression" {
            diagnostics.extend(assertion(ctx, text, node, &queues));
        }
        if containers && matches!(node.kind(), "declaration" | "field_declaration") {
            diagnostics.extend(container(ctx, text, node));
        }
        if loaders && matches!(node.kind(), "call_expression" | "init_declarator") {
            diagnostics.extend(loader(ctx, text, node));
        }
    }
}

fn nodes(root: tree_sitter::Node<'_>) -> impl Iterator<Item = tree_sitter::Node<'_>> {
    let mut cursor = root.walk();
    let mut done = false;
    std::iter::from_fn(move || {
        if done {
            return None;
        }
        let node = cursor.node();
        if !cursor.goto_first_child() {
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    done = true;
                    break;
                }
            }
        }
        Some(node)
    })
}

fn parse_cpp(text: &str) -> Option<tree_sitter::Tree> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_cpp::LANGUAGE.into())
        .ok()?;
    parser.parse(text, None)
}

// rule-source: unreal/cpp-hardcoded-game-path tree
fn loader(ctx: &FileContext, text: &str, node: tree_sitter::Node<'_>) -> Option<Diagnostic> {
    let arg = loader_argument(node, text)?;
    is_game_literal(arg,text).then(|| Diagnostic::new(
        RULE_CPP_HARDCODED_GAME_PATH,LINTER_NAME,Severity::Warning,
        "Hardcoded /Game/ asset path in a loader call requires cook coverage review",
        location(ctx,node),
    ).with_category(RuleCategory::Correctness)
    .with_confidence(Confidence::High)
    .with_hint(Hint::new("Verify the package is included for the intended target or use a configured soft asset reference.")))
}

fn argument(list: tree_sitter::Node<'_>, index: usize) -> Option<tree_sitter::Node<'_>> {
    let mut cursor = list.walk();
    let mut args = list
        .named_children(&mut cursor)
        .filter(|arg| !arg.is_extra());
    args.nth(index)
}

fn loader_argument<'a>(node: tree_sitter::Node<'a>, text: &str) -> Option<tree_sitter::Node<'a>> {
    let (callee, args) = if node.kind() == "init_declarator" {
        let value = node.child_by_field_name("value")?;
        if !matches!(value.kind(), "argument_list" | "initializer_list") {
            return None;
        }
        (node.parent()?.child_by_field_name("type")?, value)
    } else {
        (
            node.child_by_field_name("function")?,
            node.child_by_field_name("arguments")?,
        )
    };
    let mut name = callee;
    let mut scope = None;
    if name.kind() == "qualified_identifier" {
        scope = name
            .child_by_field_name("scope")
            .map(|n| &text[n.byte_range()]);
        name = name.child_by_field_name("name")?;
    }
    if scope.is_none()
        && (node.kind() != "call_expression"
            || !matches!(name.kind(), "identifier" | "template_function"))
    {
        return None;
    }
    let base = name.child_by_field_name("name").unwrap_or(name);
    let index = match (scope, &text[base.byte_range()]) {
        (None, "StaticLoadObject") => 2,
        (None, "LoadObject" | "FindObject") => 1,
        (Some("ConstructorHelpers"), "FObjectFinder" | "FClassFinder") => 0,
        _ => return None,
    };
    argument(args, index)
}

fn strip_parentheses(mut node: tree_sitter::Node<'_>) -> Option<tree_sitter::Node<'_>> {
    while node.kind() == "parenthesized_expression" {
        node = argument(node, 0)?;
    }
    Some(node)
}

fn is_game_literal(node: tree_sitter::Node<'_>, text: &str) -> bool {
    let Some(mut node) = strip_parentheses(node) else {
        return false;
    };
    if node.kind() == "call_expression" {
        let Some(function) = node.child_by_field_name("function") else {
            return false;
        };
        if &text[function.byte_range()] != "TEXT" {
            return false;
        }
        let Some(inner) = node
            .child_by_field_name("arguments")
            .and_then(|args| argument(args, 0))
            .and_then(strip_parentheses)
        else {
            return false;
        };
        node = inner;
    }
    literal_starts_with(node, text, "/Game/")
}

// Match a source prefix across ordinary C++ literals, not an evaluated value.
// Stop at the first unknown token; never skip a macro to find a later slash.
fn literal_starts_with(node: tree_sitter::Node<'_>, text: &str, prefix: &str) -> bool {
    if node.kind() != "concatenated_string" {
        return node.kind() == "string_literal"
            && text[node.byte_range()]
                .split_once('"')
                .is_some_and(|(_, s)| s.starts_with(prefix));
    }

    // Consume only the required prefix, without allocating a joined path or
    // treating macro identifiers, escapes or raw strings as decoded text.
    let mut remaining = prefix;
    let mut cursor = node.walk();
    for part in node
        .named_children(&mut cursor)
        .filter(|n| n.kind() != "comment")
    {
        if part.kind() != "string_literal" {
            return false;
        }
        let Some(body) = text[part.byte_range()]
            .split_once('"')
            .and_then(|(_, s)| s.strip_suffix('"'))
        else {
            return false;
        };
        if body.starts_with(remaining) {
            return true;
        }
        let Some(rest) = remaining.strip_prefix(body) else {
            return false;
        };
        remaining = rest;
    }
    false
}

fn is_unreal_uobject_type_name(token: &str) -> bool {
    const EXCLUDED: &[&str] = &["UINT", "UINT8", "UINT16", "UINT32", "UINT64", "ANSICHAR"];
    if token.len() < 3 || EXCLUDED.contains(&token) {
        return false;
    }
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let Some(second) = chars.next() else {
        return false;
    };
    if !matches!(first, 'U' | 'A') || !second.is_ascii_uppercase() {
        return false;
    }
    // Require at least one lowercase letter so ALL_CAPS macros like `API_EXPORT` aren't misread.
    token.chars().any(|c| c.is_ascii_lowercase())
        && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use camino::Utf8PathBuf;
    use lintpile_core::{FileContext, LintpileConfig};

    use super::*;

    fn syntax_hits(source: &str) -> Vec<(String, String)> {
        let ctx = FileContext::from_bytes(
            "Case.cpp".into(),
            "Case.cpp".into(),
            source.as_bytes().to_vec(),
        );
        let mut config = LintpileConfig::default();
        config.targets.insert("unreal".into(), "5.5".into());
        check_cpp_file(&ctx, &config)
            .into_iter()
            .map(|d| {
                assert!(d.fix.is_none());
                (
                    d.rule_id,
                    ctx.snippet(d.location.span.unwrap()).unwrap().to_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn dequeue_requires_the_queue_binding_and_the_guarded_condition() {
        let source = r#"#include "Containers/Queue.h"
void Consume(TQueue<int>& Pending, Other& Fake, int Next) {
    check(Pending.Dequeue(Next));
    checkSlow((Pending.Dequeue(/* out */ Next)));
    checkf(
        Pending.Dequeue(Next), TEXT("expected item"));
    check(Pending.IsEmpty());
    check(Pending.Peek(Next));
    check(Fake.Dequeue(Next));
    check(Unknown.Dequeue(Next));
    check(Pending.Dequeue());
    check(Pending.Dequeue(Next, Next));
    checkf(true, TEXT("%d"), Pending.Dequeue(Next));
    check(sizeof(Pending.Dequeue(Next)));
    check(noexcept(Pending.Dequeue(Next)));
    verify(Pending.Dequeue(Next));
    bool ok = Pending.Dequeue(Next); check(ok);
    { Other Pending; check(Pending.Dequeue(Next)); }
    check([](Other& Pending){ return Pending.Dequeue(Next); });
    check(Local.Dequeue(Next));
    ::TQueue<int> Local;
    Local.Enqueue(1);
    check(Local.Dequeue(Next));
}
void Different(Other& Pending, int Next) { check(Pending.Dequeue(Next)); }
"#;
        assert_eq!(
            syntax_hits(source),
            [
                "Pending.Dequeue(Next)",
                "Pending.Dequeue(/* out */ Next)",
                "Pending.Dequeue(Next)",
                "Local.Dequeue(Next)"
            ]
            .map(|s| (RULE_CPP_CHECK_SIDE_EFFECT.into(), s.into()))
        );
    }

    #[test]
    fn queue_lookalikes_do_not_prove_a_consuming_call() {
        let header = "#include <Containers/Queue.h>\n";
        let body = "void F(TQueue<int>& q, int n) { check(q.Dequeue(n)); }";
        let direct = format!("{header}{body}");
        assert_eq!(
            syntax_hits(&direct),
            [(RULE_CPP_CHECK_SIDE_EFFECT.into(), "q.Dequeue(n)".into())]
        );
        for code in [
            body.into(),
            format!("{body}\n{header}"),
            format!("#if ENABLED\n{header}#endif\n{body}"),
            direct.replace("TQueue", "Other::TQueue"),
            direct.replace("TQueue", "const TQueue"),
            format!("{header}template<> class TQueue<int> {{}};\n{body}"),
            format!("{header}using fake::TQueue;\n{body}"),
            direct.replace("TQueue<int>&", "auto&"),
            direct.replace("q.Dequeue", "self.q.Dequeue"),
            direct.replace("q.Dequeue", "q->Dequeue"),
            format!("{header}namespace Other {{ {body} }}"),
            format!("{header}#define TQueue Stub\n{body}"),
            format!("{header}#define Dequeue Read\n{body}"),
            format!("{header}#define check(x) use(x)\n{body}"),
            format!("{header}template<class T> using TQueue = Other<T>;\n{body}"),
            format!("{direct}\nvoid broken(;"),
        ] {
            assert!(syntax_hits(&code).is_empty(), "{code}");
        }
    }

    #[test]
    fn assertions_ignore_text_and_unevaluated_operations() {
        let text = r#"void f() {
            check(a == b); check(Count++); check(++Other);
            checkf((Count += 2) > 0, TEXT("count++"));
            checkf(true, TEXT("%d"), ++Count);
            check(sizeof(++Count)); check(noexcept(Count++));
            check([] { return ++Count; });
            verify(++Count); obj.check(++Count); ns::check(++Count);
            check(/* ++Count */ true); Log("check(++Count)");
            // check(++Count);
        }"#;
        assert_eq!(
            syntax_hits(text),
            ["Count++", "++Other", "Count += 2"]
                .map(|s| (RULE_CPP_CHECK_SIDE_EFFECT.into(), s.into()))
        );
    }

    #[test]
    fn assertion_lambda_construction_is_not_body_execution() {
        for (expr, expected) in [
            ("[&] { return ++Count; }()", Some("++Count")),
            ("([&] { return Count += 2; })()", Some("Count += 2")),
            ("[&] { return ++Count; }.operator()()", Some("++Count")),
            (
                "(([&] { return Count++; })).operator /* gap */ ()()",
                Some("Count++"),
            ),
            (
                "[&](int n) { return n; }.operator()(++Count)",
                Some("++Count"),
            ),
            (
                "Queue([&] { return [&] { return ++Count; }.operator()(); })",
                None,
            ),
            ("noexcept([&] { return ++Count; }.operator()())", None),
            ("Make([&] { return ++Count; }).operator()()", None),
            ("[&] { return ++Count; }.operator+()", None),
            ("[&] { return ++Count; }.operator()(1 + )", None),
            ("[&] { return ++Count; }->operator()()", None),
            ("Queue([n = ++Count] { return n; })", Some("++Count")),
            ("Queue([n = Count] { return n; })", None),
            (
                "([n = ++Count, &Other] { return ++Other; }())",
                Some("++Count"),
            ),
            (
                "[] { struct S { int n; int next() { return ++n; } }; return true; }()",
                None,
            ),
            ("Queue([&] { return ++Count; })", None),
            ("[&](int n) { return n; }(++Count)", Some("++Count")),
            ("[&] { return Queue([&] { return ++Count; }); }()", None),
            ("Queue([&] { return [&] { return ++Count; }(); })", None),
            ("sizeof([&] { return ++Count; }())", None),
            ("noexcept(Queue([n = ++Count] { return n; }))", None),
        ] {
            let code =
                format!("void f(int& Count, int& Other) {{ check({expr}); check(++Other); }}");
            let wanted: Vec<_> = expected
                .into_iter()
                .chain(["++Other"])
                .map(|site| (RULE_CPP_CHECK_SIDE_EFFECT.to_owned(), site.to_owned()))
                .collect();
            assert_eq!(syntax_hits(&code), wanted, "{expr}");
        }
    }

    #[test]
    fn containers_need_a_declaration_not_a_substring() {
        let text = r#"struct FData {
            std::map<int, AActor*> Actors;
            std::vector<TWeakObjectPtr<UObject>> Weak;
            other::vector<UObject*> Other;
            const char* Example = "std::vector<UObject*>";
            void Visit(std::vector<UObject*> Args);
        };"#;
        assert_eq!(
            syntax_hits(text),
            [(RULE_CPP_STL_UOBJECT.into(), "std::map<int, AActor*>".into())]
        );
    }

    proptest::proptest! {
        #[test]
        fn layout_preserves_syntax_and_identity(gap in "( |\t|\r?\n|/\\*gap\\*/){0,5}") {
            for name in ["check", "checkSlow", "checkf"] {
                let extra = if name == "checkf" { ", TEXT(\"x\")" } else { "" };
                let code = format!("void f() {{ {name}{gap}({gap}++Count > 0{extra}); }}");
                proptest::prop_assert_eq!(syntax_hits(&code), [(RULE_CPP_CHECK_SIDE_EFFECT.into(), "++Count".into())]);
            }
            let ty = format!("std{gap}::{gap}vector{gap}<{gap}UObject{gap}*>");
            let code = format!("UCLASS()\nclass UDemo : public UObject {{\n GENERATED_BODY()\n {ty} Items;\n}};");
            proptest::prop_assert_eq!(syntax_hits(&code), [(RULE_CPP_STL_UOBJECT.into(), ty)]);
        }
    }

    fn loader_matches(text: &str) -> Vec<String> {
        let ctx = FileContext::from_bytes(
            "test.cpp".into(),
            "test.cpp".into(),
            text.as_bytes().to_vec(),
        );
        let mut diagnostics = Vec::new();
        check_syntax(&ctx, text, &LintpileConfig::default(), &mut diagnostics);
        diagnostics
            .iter()
            .map(|d| ctx.snippet(d.location.span.unwrap()).unwrap().to_owned())
            .collect()
    }

    #[test]
    fn loader_respects_target_file_type_and_cook_setting() {
        let source = br#"void F() { FindObject<T>(nullptr, TEXT("/Game/A")); }"#;
        let check = |file: &str, config: &LintpileConfig| {
            let ctx = FileContext::from_bytes(file.into(), file.into(), source.to_vec());
            check_cpp_file(&ctx, config)
                .into_iter()
                .filter(|d| d.rule_id == RULE_CPP_HARDCODED_GAME_PATH)
                .count()
        };
        let mut config = LintpileConfig::default();
        assert_eq!(check("test.cpp", &config), 0);
        config.targets.insert("unreal".into(), "5.5".into());
        assert_eq!(check("test.cpp", &config), 1);
        assert_eq!(check("test.txt", &config), 0);
        config.linters.unreal.check_cpp_cook = false;
        assert_eq!(check("test.cpp", &config), 0);
    }

    #[test]
    fn loader_prefilter_requires_both_a_loader_and_a_possible_root() {
        assert!(!may_have_loader_path("FindObject<T>(nullptr, path);"));
        assert!(!may_have_loader_path(r#"Log("/Game/A");"#));
        assert!(may_have_loader_path(
            r#"FindObject<T>(nullptr, "/Ga" "me/A");"#
        ));
    }

    #[test]
    fn loader_joins_only_literal_parts_of_the_selected_path() {
        for (path, game) in [
            (r#"L"/Ga" L"me/A""#, true),
            (r#""/" "G" "a" "m" "e" "/" "A""#, true),
            (r#"L"/Game/" L"A""#, true),
            (r#"L"" /* gap */ L"/Game/A""#, true),
            (r#"TEXT(("/G" "ame/A"))"#, true),
            (r#"L"/Engine" L"/Game/A""#, false),
            (r#"L"/Engine/A", L"/Game/A""#, false),
            (r#"L"\0" L"/Game/A""#, false),
            (r#"L"/Ga" L"meplay/A""#, false),
            (r#"ROOT L"/Game/A""#, false),
            (r#"L"/Ga" ROOT L"me/A""#, false),
            (r#"L"/Ga" L"me""#, false),
        ] {
            let call = format!("FindObject<T>(nullptr, {path})");
            let expected = if game {
                vec![(RULE_CPP_HARDCODED_GAME_PATH.to_owned(), call.clone())]
            } else {
                vec![]
            };
            assert_eq!(
                syntax_hits(&format!("void F() {{ {call}; }}")),
                expected,
                "{path}"
            );
        }
    }

    #[test]
    fn paths_belong_to_the_correct_loader_and_argument() {
        let text = r#"void Init() {
            // LoadObject<T>(nullptr, TEXT("/Game/Comment"));
            StaticLoadObject(C, nullptr, TEXT("/Engine/A"), TEXT("/Game/Other"));
            obj.LoadObject(nullptr, "/Game/Other");
            FindObject<T>(nullptr, TEXT("/Game/A")); LoadObject<T>(nullptr, "/Game/B");
            ConstructorHelpers::FClassFinder<T> Finder{TEXT("/Game/C")};
        }"#;
        assert_eq!(
            loader_matches(text),
            [
                r#"FindObject<T>(nullptr, TEXT("/Game/A"))"#,
                r#"LoadObject<T>(nullptr, "/Game/B")"#,
                r#"Finder{TEXT("/Game/C")}"#,
            ]
        );
    }

    proptest::proptest! {
        #[test]
        fn loader_layout_preserves_call_span(gap in "( |\t|\r?\n|/\\*gap\\*/){0,8}", game in proptest::bool::ANY) {
            let root = if game { "Game" } else { "Engine" };
            let call = format!(r#"LoadObject<T>(nullptr,{gap}TEXT("/{root}/A"))"#);
            let text = format!(r#"void Init() {{ {call}; Log("/Game/Other"); }}"#);
            proptest::prop_assert_eq!(loader_matches(&text), if game { vec![call] } else { vec![] });
        }
    }

    #[test]
    fn reflection_belongs_to_exactly_one_declaration() {
        for gap in [" ", "\t", "\r\n", " /*gap*/\n"] {
            let field = format!("UActor*{gap}Other;");
            let code = format!(
                r#"UCLASS(BlueprintType)
class GAME_API UExample : public UObject {{
    GENERATED_BODY()
    UPROPERTY(EditAnywhere, meta=(DisplayName="Transient)")){gap}UActor* Managed; {field}
    void Take(UActor* Param); void Run() {{ UActor* Local; }}
    static UActor* Shared;
    UPROPERTY({gap}Transient{gap}) TObjectPtr<UActor> Cached;
    UActor* Get() const; // UPROPERTY()
    UActor* Last;
}};
class Other {{ UActor* Outside; }};"#
            );
            assert_eq!(
                syntax_hits(&code),
                [
                    (RULE_CPP_RAW_UOBJECT_MEMBER.into(), field),
                    (
                        RULE_CPP_TRANSIENT_GC_NOTE.into(),
                        "TObjectPtr<UActor> Cached;".into()
                    ),
                    (RULE_CPP_RAW_UOBJECT_MEMBER.into(), "UActor* Last;".into()),
                ]
            );
        }
    }

    #[test]
    fn reflection_keeps_conditional_fields_and_transient_containers() {
        let text = "USTRUCT() struct FData {\n#if WITH_EDITOR\n UActor* Preview = nullptr;\n#endif\n UPROPERTY(Transient) TMap<int, TObjectPtr<UActor>> Cache;\n UPROPERTY(DuplicateTransient) TObjectPtr<UActor> Quiet;\n};";
        assert_eq!(
            syntax_hits(text),
            [
                (
                    RULE_CPP_RAW_UOBJECT_MEMBER.into(),
                    "UActor* Preview = nullptr;".into()
                ),
                (
                    RULE_CPP_TRANSIENT_GC_NOTE.into(),
                    "TMap<int, TObjectPtr<UActor>> Cache;".into()
                ),
            ]
        );
    }

    #[test]
    fn reflected_fields_respect_aliases_and_ignore_lookalikes() {
        let code = r#"// MYSTRUCT()
struct FQuiet { UActor* Other; };
MYSTRUCT() struct FData {
    MYPROP() UActor* Managed;
    const char* Note = "MYPROP()";
    class UActor* Raw;
    struct Nested { UActor* Other; };
};"#;
        let mut cfg = LintpileConfig::default();
        cfg.linters.unreal.aliases.reflected_type_macros = vec!["MYSTRUCT".into()];
        cfg.linters.unreal.aliases.property_macros = vec!["MYPROP".into()];
        let ctx =
            FileContext::from_bytes("Test.h".into(), "Test.h".into(), code.as_bytes().to_vec());
        let hits = check_cpp_file(&ctx, &cfg);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(
            ctx.snippet(hits[0].location.span.unwrap()).unwrap(),
            "class UActor* Raw;"
        );
    }

    #[test]
    fn wrapped_parameters_are_not_reflected_fields() {
        for signature in [
            "void Get(int A, UWidget*& OutWidget);",
            "void Get(int A,\n UWidget*& OutWidget) override;",
            "void Get(TArray<TPair<int, int>> Values,\n UWidget* Optional = nullptr);",
            "void Get(\n UWidget* Optional = MakeWidget());",
        ] {
            let code = format!("UCLASS()\nclass UView : public UObject\n{{\n{signature}\n UWidget* Cached = FindWidget();\n UPROPERTY()\n UWidget* Managed;\n}};\n");
            let ctx = FileContext::from_bytes("View.h".into(), "View.h".into(), code.into_bytes());
            let findings = check_cpp_file(&ctx, &LintpileConfig::default());
            let fields: Vec<_> = findings
                .iter()
                .filter(|d| d.rule_id == RULE_CPP_RAW_UOBJECT_MEMBER)
                .collect();
            assert_eq!(fields.len(), 1, "{signature}: {fields:?}");
            let span = fields[0].location.span.unwrap();
            assert_eq!(
                &ctx.text().unwrap()[span.start..span.end],
                "UWidget* Cached = FindWidget();"
            );
        }
    }

    #[test]
    fn flags_raw_uobject_member_but_ignores_stack_locals_and_uproperty_members() {
        let header = r"
UCLASS()
class UMyComponent : public UActorComponent
{
    GENERATED_BODY()
public:
    UStaticMesh* UnmanagedMesh = nullptr;

    UPROPERTY()
    UStaticMesh* ManagedMesh = nullptr;

    UPROPERTY(Transient)
    AActor* CachedOwner = nullptr;

    void Helper()
    {
        UStaticMesh* StackLocal = nullptr;
        AActor* AnotherLocal = nullptr;
    }
};
";
        let ctx = FileContext::from_bytes(
            Utf8PathBuf::from("Source/MyGame/MyComponent.h"),
            Utf8PathBuf::from("Source/MyGame/MyComponent.h"),
            header.as_bytes().to_vec(),
        );
        let diags = check_cpp_file(&ctx, &LintpileConfig::default());
        assert_eq!(
            diags
                .iter()
                .filter(|d| d.rule_id == RULE_CPP_RAW_UOBJECT_MEMBER)
                .count(),
            1,
            "should flag only UnmanagedMesh, not stack locals or ManagedMesh: {diags:?}"
        );
        assert_eq!(
            diags
                .iter()
                .filter(|d| d.rule_id == RULE_CPP_TRANSIENT_GC_NOTE)
                .count(),
            1
        );
    }

    #[test]
    fn detects_stl_uobject_hardcoded_game_path_and_check_side_effect() {
        let cpp = r#"
#include "MyActor.h"
void AMyActor::Init()
{
    std::vector<UObject*> LeakedRefs;
    UStaticMesh* Mesh = LoadObject<UStaticMesh>(nullptr, TEXT("/Game/Props/SM_Crate.SM_Crate"));
    check(Count++ > 0);
    check(Mesh != nullptr);
    verify(Count++ > 0);
}
"#;
        let mut cfg = LintpileConfig::default();
        cfg.targets.insert("unreal".into(), "5.5".into());
        let ctx = FileContext::from_bytes(
            Utf8PathBuf::from("Source/MyGame/MyActor.cpp"),
            Utf8PathBuf::from("Source/MyGame/MyActor.cpp"),
            cpp.as_bytes().to_vec(),
        );
        let diags = check_cpp_file(&ctx, &cfg);
        let ids: Vec<&str> = diags.iter().map(|d| d.rule_id.as_str()).collect();
        assert!(ids.contains(&RULE_CPP_STL_UOBJECT), "ids={ids:?}");
        assert!(ids.contains(&RULE_CPP_HARDCODED_GAME_PATH), "ids={ids:?}");
        assert!(ids.contains(&RULE_CPP_CHECK_SIDE_EFFECT), "ids={ids:?}");
        assert_eq!(diags.len(), 3, "diags={diags:?}");
    }
}
