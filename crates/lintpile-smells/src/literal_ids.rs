//! Snapshot, literal-call and bounded edit operations shared by project-owned ID checks.
use ast_grep_core::{tree_sitter::StrDoc, Node};
use ast_grep_language::SupportLang;
use camino::Utf8Path;
use lintpile_core::{Location, Span};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn valid_name(s: &str, allow_dollar: bool) -> bool {
    !s.is_empty()
        && s.bytes().enumerate().all(|(i, b)| {
            b.is_ascii_alphabetic()
                || b == b'_'
                || (allow_dollar && b == b'$')
                || (i > 0 && b.is_ascii_digit())
        })
}

// Walk the parsed chain, not the source spelling: whitespace and comments
// are immaterial, but calls, subscripts and extra qualifiers are not.
pub(super) fn matches_api(function: &Node<'_, StrDoc<SupportLang>>, api: &str) -> bool {
    let mut node = function.clone();
    let mut path = api;
    while let Some((prefix, name)) = path.rsplit_once('.') {
        let field = match node.kind().as_ref() {
            "member_expression" => "property",
            "attribute" => "attribute",
            _ => return false,
        };
        if node
            .field(field)
            .is_none_or(|property| property.text() != name)
        {
            return false;
        }
        let Some(object) = node.field("object") else {
            return false;
        };
        node = object;
        path = prefix;
    }
    matches!(node.kind().as_ref(), "identifier" | "this") && node.text() == path
}

pub(super) fn candidates<'a, W>(
    reads: &'a BTreeMap<String, Vec<Location>>,
    writes: &'a BTreeMap<String, W>,
) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let mut candidates = BTreeMap::<&str, BTreeSet<&str>>::new();
    for read in reads.keys() {
        variants(read, |variant| {
            if let Some((write, _)) = writes.get_key_value(variant) {
                candidates.entry(read).or_default().insert(write);
            }
        });
    }
    // Probe both directions to find missing as well as extra letters.
    for write in writes.keys() {
        variants(write, |variant| {
            if let Some((read, _)) = reads.get_key_value(variant) {
                candidates.entry(read).or_default().insert(write);
            }
        });
    }
    candidates
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FirstArgument {
    Absent,
    Other,
    Plain { token: Span, content: Span },
}

/// Inspect a Python or JavaScript call without searching later arguments or
/// decoding escapes. Callers own syntax recovery, scope and API selection.
pub(super) fn first_argument(call: &Node<'_, StrDoc<SupportLang>>) -> FirstArgument {
    let Some(arg) = call.field("arguments").and_then(|args| {
        args.children()
            .find(|n| n.is_named() && n.kind() != "comment")
    }) else {
        return FirstArgument::Absent;
    };
    if arg.kind() != "string" || !literal(&arg.text()) {
        return FirstArgument::Other;
    }
    let range = arg.range();
    FirstArgument::Plain {
        token: Span::new(range.start, range.end),
        content: Span::new(range.start + 1, range.end - 1),
    }
}

fn literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2
        && matches!(bytes[0], b'\'' | b'"')
        && bytes.first() == bytes.last()
        && !text[1..text.len() - 1].contains(['\\', '\'', '"'])
}

// Bound work per key; do not conflate numbered variants or word boundaries.
fn variants(key: &str, mut visit: impl FnMut(&str)) {
    if !key.is_ascii() || !(8..=64).contains(&key.len()) {
        return;
    }
    let bytes = key.as_bytes();
    for i in 0..bytes.len() - 1 {
        if !bytes[i].is_ascii_alphabetic() || !bytes[i + 1].is_ascii_alphabetic() {
            continue;
        }
        let mut candidate = key.to_owned();
        let removed = candidate.remove(i);
        if i > 0 && bytes[i - 1].is_ascii_alphabetic() {
            visit(&candidate);
        }
        if bytes[i] != bytes[i + 1] {
            candidate.insert(i + 1, removed);
            visit(&candidate);
        }
    }
}

pub(super) fn literal_extension(path: &str) -> Option<&str> {
    if path.contains([':', '\\', '*', '?', '[', ']'])
        || path.split('/').any(|p| matches!(p, "" | "." | ".."))
    {
        return None;
    }
    Utf8Path::new(path).extension()
}

// Configured API calls intentionally support fewer languages than file detection.
pub(super) fn script_language(path: &str) -> Option<SupportLang> {
    match literal_extension(path)? {
        "py" => Some(SupportLang::Python),
        "js" => Some(SupportLang::JavaScript),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ast_grep_language::LanguageExt;

    #[test]
    fn configured_scripts_require_literal_paths_and_exact_extensions() {
        assert_eq!(script_language("game/menu.py"), Some(SupportLang::Python));
        assert_eq!(script_language("ui/menu.js"), Some(SupportLang::JavaScript));
        for path in [
            "menu.PY",
            "menu.JS",
            "menu.ts",
            "menu.json",
            "menu",
            ".py",
            "game/../menu.py",
            "./menu.js",
            "/menu.py",
            "game//menu.js",
            "C:menu.py",
            r"game\menu.js",
            "*.py",
            "menu?.js",
            "[ab].py",
            "menu].js",
        ] {
            assert_eq!(script_language(path), None, "{path}");
        }
    }

    #[test]
    fn first_argument_keeps_token_and_content_byte_ranges() {
        use FirstArgument::{Absent, Other, Plain};

        for (lang, comment) in [
            (SupportLang::Python, "# note\r\n"),
            (SupportLang::JavaScript, "/* note */"),
        ] {
            let prefix = format!("'é'\r\npress({comment}");
            let start = prefix.len();
            let plain = |end| Plain {
                token: Span::new(start, end),
                content: Span::new(start + 1, end - 1),
            };
            for (args, expected) in [
                ("", Absent),
                ("'', key", plain(start + 2)),
                ("\"雪\", 'later'", plain(start + "\"雪\"".len())),
                ("key, 'later'", Other),
                ("lookup('nested')", Other),
                (r"'a\nb'", Other),
                ("'a' + 'b'", Other),
            ] {
                let source = format!("{prefix}{args})");
                let tree = lang.ast_grep(&source);
                let root = tree.root();
                assert!(!crate::node_has_error(&root), "{source}");
                let call = root
                    .dfs()
                    .find(|n| matches!(n.kind().as_ref(), "call" | "call_expression"))
                    .unwrap();
                assert_eq!(first_argument(&call), expected, "{source}");
            }
        }
    }

    #[test]
    fn spelling_pairs_keep_both_directions_and_ties_for_callers() {
        let reads = [
            "jump_haevy",
            "harbour_flag",
            "harbor_flag",
            "chapter_01",
            "unrelated",
        ]
        .map(|key| (key.to_owned(), Vec::new()))
        .into();
        let writes = [
            "jump_heavy",
            "jump_haevyy",
            "harbor_flag",
            "harbour_flag",
            "chapter_02",
        ]
        .map(|key| (key.to_owned(), Location::file("catalog")))
        .into();
        assert_eq!(
            candidates(&reads, &writes),
            BTreeMap::from([
                ("jump_haevy", BTreeSet::from(["jump_heavy", "jump_haevyy"])),
                ("harbour_flag", BTreeSet::from(["harbor_flag"])),
                ("harbor_flag", BTreeSet::from(["harbour_flag"])),
            ])
        );
    }
}
