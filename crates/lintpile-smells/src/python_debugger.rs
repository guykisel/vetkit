//! Resolve a small set of Python call targets without loading project modules.
use std::collections::{HashMap, HashSet};

use ast_grep_core::{tree_sitter::StrDoc, Node};
use ast_grep_language::SupportLang;
use lintpile_core::{
    Confidence, Diagnostic, FileContext, Hint, Location, RuleCategory, RuleMetadata, Severity, Span,
};

use super::LINTER_NAME;

type Py<'a> = Node<'a, StrDoc<SupportLang>>;
const ID: &str = "smells/python-debugger-call";

pub(super) fn metadata() -> RuleMetadata {
    RuleMetadata {
        id: ID.into(),
        linter: LINTER_NAME.into(),
        name: "Python debugger calls".into(),
        description:
            "Calls to Python debugger hooks or stable debugger aliases can stall unattended tools."
                .into(),
        default_severity: Severity::Warning,
        confidence: Confidence::Medium,
        category: RuleCategory::Smell,
        fixable: false,
        tags: vec!["lang:Python".into(), "debugger".into()],
        requires: std::collections::BTreeMap::new(),
        docs_url: None,
    }
}

// An absent entry allows outer lookup. A conflicting or unsupported binding
// blocks it, even if the write occurs later in the function.
#[derive(Default)]
struct Bindings<'a> {
    uncertain_members: HashSet<String>,
    redirected: HashSet<String>,
    scopes: HashMap<usize, HashMap<String, Option<Py<'a>>>>,
}

fn scope(node: &Py<'_>) -> bool {
    matches!(
        node.kind().as_ref(),
        "module" | "function_definition" | "class_definition" | "lambda"
    )
}

fn field_is(parent: &Py<'_>, field: &str, node: &Py<'_>) -> bool {
    parent
        .field(field)
        .is_some_and(|n| n.node_id() == node.node_id())
}

fn direct_statement(statement: &Py<'_>) -> bool {
    statement.parent().is_some_and(|p| {
        p.kind() == "module"
            || (p.kind() == "block"
                && p.parent()
                    .is_some_and(|f| f.kind() == "function_definition"))
    })
}

impl<'a> Bindings<'a> {
    fn collect(root: &Py<'a>) -> Option<Self> {
        let mut result = Self::default();
        for node in root.dfs() {
            if node.is_error() || node.is_missing() || node.kind() == "wildcard_import" {
                return None;
            }
            // A test may replace a hook through a different module alias.
            // Only a direct callee or simple assignment RHS is a known read.
            if node.kind() == "attribute" {
                let parent = node.parent()?;
                if !(parent.kind() == "call" && field_is(&parent, "function", &node)
                    || parent.kind() == "assignment" && field_is(&parent, "right", &node))
                {
                    result
                        .uncertain_members
                        .insert(node.field("attribute")?.text().into_owned());
                }
            }
            if node.kind() != "identifier" {
                continue;
            }
            let parent = node.parent()?;
            // Only exclude known reads. Unclassified uses may bind a name.
            match parent.kind().as_ref() {
                "call" | "attribute" => continue,
                "dotted_name" => {
                    let stmt = parent.parent()?;
                    if stmt.kind() == "aliased_import" || field_is(&stmt, "module_name", &parent) {
                        continue;
                    }
                }
                "assignment" if field_is(&parent, "right", &node) => continue,
                "global_statement" | "nonlocal_statement" => {
                    result.redirected.insert(node.text().into_owned());
                    continue;
                }
                _ => {}
            }
            let owner = node.ancestors().find(scope)?;
            let owner = if matches!(
                owner.kind().as_ref(),
                "function_definition" | "class_definition"
            ) && field_is(&owner, "name", &node)
            {
                owner.ancestors().find(scope)?
            } else {
                owner
            };
            result
                .scopes
                .entry(owner.node_id())
                .or_default()
                .entry(node.text().into_owned())
                .and_modify(|old| *old = None)
                .or_insert(Some(node));
        }
        Some(result)
    }

    fn target(&self, expr: &Py<'a>, allow_alias: bool) -> Option<String> {
        if expr.kind() == "attribute" {
            let object = expr.field("object")?;
            if object.kind() != "identifier" {
                return None;
            }
            let module = self.target(&object, false)?;
            return Some(format!("{module}.{}", expr.field("attribute")?.text()));
        }
        if expr.kind() != "identifier" {
            return None;
        }
        let name = expr.text();
        if self.redirected.contains(name.as_ref()) {
            return None;
        }
        for owner in expr.ancestors() {
            match owner.kind().as_ref() {
                "class_definition"
                | "lambda"
                | "list_comprehension"
                | "set_comprehension"
                | "dictionary_comprehension"
                | "generator_expression" => return None,
                "function_definition"
                    if expr.range().start < owner.field("body")?.range().start =>
                {
                    return None
                }
                "function_definition" | "module" => {}
                _ => continue,
            }
            let Some(binding) = self
                .scopes
                .get(&owner.node_id())
                .and_then(|names| names.get(name.as_ref()))
            else {
                continue;
            };
            let id = binding.as_ref()?;
            let parent = id.parent()?;
            if parent.kind() == "assignment"
                && allow_alias
                && field_is(&parent, "left", id)
                && direct_statement(&parent.parent()?)
                && parent.range().end <= expr.range().start
            {
                return self.target(&parent.field("right")?, false);
            }
            return imported(id, expr.range().start);
        }
        (name == "breakpoint").then(|| "builtins.breakpoint".into())
    }
}

fn imported(id: &Py<'_>, before: usize) -> Option<String> {
    let item = id.parent()?;
    let original = match item.kind().as_ref() {
        "aliased_import" if field_is(&item, "alias", id) => item.field("name")?,
        "dotted_name" if item.text() == id.text() => item.clone(),
        _ => return None,
    };
    let statement = item.parent()?;
    if !direct_statement(&statement) || statement.range().end > before {
        return None;
    }
    match statement.kind().as_ref() {
        "import_statement" if !original.text().contains('.') => Some(original.text().into_owned()),
        "import_from_statement" if !field_is(&statement, "module_name", &item) => Some(format!(
            "{}.{}",
            statement.field("module_name")?.text(),
            original.text()
        )),
        _ => None,
    }
}

pub(super) fn check(ctx: &FileContext, root: &Py<'_>, out: &mut Vec<Diagnostic>) {
    let Some(bindings) = Bindings::collect(root) else {
        return;
    };
    for call in root.dfs().filter(|n| n.kind() == "call") {
        let Some(callee) = call.field("function") else {
            continue;
        };
        // The existing YAML rule owns direct breakpoint() calls.
        if callee.kind() == "identifier" && callee.text() == "breakpoint" {
            continue;
        }
        let Some(target) = bindings.target(&callee, true) else {
            continue;
        };
        if !matches!(
            target.as_str(),
            "pdb.set_trace"
                | "sys.breakpointhook"
                | "sys.__breakpointhook__"
                | "builtins.breakpoint"
        ) {
            continue;
        }
        if target
            .rsplit_once('.')
            .is_some_and(|(_, member)| bindings.uncertain_members.contains(member))
        {
            continue;
        }
        let range = call.range();
        let loc = Location::file(ctx.rel_path.clone())
            .with_span(Span::new(range.start, range.end), ctx.line_col(range.start));
        out.push(
            Diagnostic::new(
                ID,
                LINTER_NAME,
                Severity::Warning,
                format!("Call to `{target}` can pause an unattended Python tool"),
                loc,
            )
            .with_confidence(Confidence::Medium)
            .with_category(RuleCategory::Smell)
            .with_context_fingerprint(&call.text())
            .with_hint(Hint::new(
                "Remove the debugging call or guard it behind an explicit interactive mode.",
            )),
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::SmellsLinter;
    use camino::Utf8Path;
    use lintpile_core::{Linter, LintpileConfig};

    fn calls(linter: &SmellsLinter, text: &str) -> Vec<String> {
        let ctx = FileContext::from_bytes(
            "build.py".into(),
            "build.py".into(),
            text.as_bytes().to_vec(),
        );
        let cfg = LintpileConfig::default();
        let hits = linter.check_file(&ctx, &cfg);
        assert_eq!(
            Some(&hits),
            linter.check_file_unfiltered(&ctx, &cfg).as_ref()
        );
        hits.into_iter()
            .filter(|d| matches!(d.rule_id.as_str(), ID | "smells/python-breakpoint"))
            .map(|d| {
                assert!(d.fix.is_none());
                let span = d.location.span.unwrap();
                let call = &text[span.start..span.end];
                assert_eq!(
                    d.rule_id,
                    if call == "breakpoint()" {
                        "smells/python-breakpoint"
                    } else {
                        ID
                    }
                );
                call.to_owned()
            })
            .collect()
    }

    #[test]
    fn resolves_imports_and_one_stable_alias_at_the_call() {
        let load =
            |enabled| SmellsLinter::load_with_builtins(Utf8Path::new("."), enabled, &[]).unwrap();
        let linter = load(true);
        let source = "# café\r\nimport sys, pdb as p\r\nfrom pdb import set_trace as stop\r\np.set_trace()\r\nsys.breakpointhook()\r\nstop( )\r\nb = breakpoint\r\nb()\r\nbreakpoint()\r\n";
        assert_eq!(
            calls(&linter, source),
            [
                "p.set_trace()",
                "sys.breakpointhook()",
                "stop( )",
                "b()",
                "breakpoint()"
            ]
        );
        assert_eq!(calls(&load(false), source), Vec::<String>::new());
        assert_eq!(
            calls(&linter, "import builtins as bi\nbi.breakpoint()\n"),
            ["bi.breakpoint()"]
        );
        assert_eq!(
            calls(&linter, "from sys import breakpointhook\nbreakpointhook()"),
            ["breakpointhook()"]
        );
        assert_eq!(
            calls(&linter, "import pdb\npdb.set_trace()\n"),
            ["pdb.set_trace()"]
        );
        let nested = "import pdb\ndef build():\n    pause = pdb.set_trace\n    pause()\ndef other(pdb):\n    pdb.set_trace()\n";
        assert_eq!(calls(&linter, nested), ["pause()"]);
        assert_eq!(
            calls(
                &linter,
                "def build():\n    from sys import __breakpointhook__ as hook\n    hook()\n"
            ),
            ["hook()"]
        );
    }

    #[test]
    fn uncertain_or_non_debugger_bindings_are_not_stops() {
        let linter = SmellsLinter::load_with_builtins(Utf8Path::new("."), true, &[]).unwrap();
        for source in [
            "import pdb\ndef change():\n    global pdb\n    pdb = fake\npdb.set_trace()",
            "import pdb\nclass pdb:\n    pass\npdb.set_trace()",
            "import pdb.set_trace as stop\nstop()",
            "import pdb\npdb = fake\npdb.set_trace()",
            "from pdb import set_trace as stop\nstop = noop\nstop()",
            "from pdb import set_trace as stop\ndef build(stop):\n    stop()",
            "import sys\nsys.breakpointhook = test_hook\nsys.breakpointhook()",
            "import pdb\nstop = pdb.set_trace if enabled else noop\nstop()",
            "import pdb\ndef f():\n    pdb.set_trace()\n    pdb = local",
            "import pdb\n[pdb.set_trace() for pdb in plugins]",
            "import pdb\n(lambda pdb: pdb.set_trace())(fake)",
            "import pdb\nif debug:\n    pdb = other\npdb.set_trace()",
            "pdb.set_trace()\nimport pdb",
            "if enabled:\n    import pdb\npdb.set_trace()",
            "import pdb\nfrom fake import *\npdb.set_trace()",
            "import pdb\npdb.Pdb()\nplugin.set_trace()\n# pdb.set_trace()\n'pdb.set_trace()'",
            "import sys\nsys.settrace(callback)\nsys.set_trace()",
            "from .pdb import set_trace\nset_trace()",
            "def build(breakpoint):\n    stop = breakpoint\n    stop()",
            "import pdb\npdb.set_trace()\nif :",
        ] {
            assert!(calls(&linter, source).is_empty(), "{source}");
        }
    }
}
