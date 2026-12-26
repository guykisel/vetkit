//! Select only the declared fields. Keep token ranges even for escaped strings.
use ast_grep_language::{LanguageExt, SupportLang};
use camino::Utf8Path;
use lintpile_core::{config::IdentifierField, Span};

use crate::{
    literal_ids::{first_argument, matches_api, script_language, FirstArgument},
    node_has_error,
    schema_paths::object,
};

pub(super) type Values = Vec<(String, Span)>;

pub(super) fn data(text: &str, source: &IdentifierField) -> Option<Values> {
    match Utf8Path::new(&source.path).extension()? {
        "json" => json(text, source),
        "toml" => toml(text, source),
        _ => None,
    }
}

fn json(text: &str, source: &IdentifierField) -> Option<Values> {
    // Tree-sitter recovers invalid JSON and even accepts multiple documents.
    serde_json::from_str::<serde_json::Value>(text).ok()?;
    let tree = SupportLang::Json.ast_grep(text);
    let root = tree.root();
    if node_has_error(&root) {
        return None;
    }
    let top = root.child(0)?;
    let rows = if let Some(key) = &source.records {
        let array = object(&top)?.remove(key)?;
        if array.kind() != "array" {
            return None;
        }
        array
            .children()
            .filter(ast_grep_core::Node::is_named)
            .collect::<Vec<_>>()
    } else {
        vec![top]
    };
    rows.iter()
        .map(|row| {
            let value = object(row)?.remove(&source.field)?;
            let range = value.range();
            Some((
                serde_json::from_str::<String>(&value.text()).ok()?,
                Span::new(range.start, range.end),
            ))
        })
        .collect()
}

fn toml(text: &str, source: &IdentifierField) -> Option<Values> {
    let doc = toml_edit::ImDocument::parse(text).ok()?;
    let field = |row: &toml_edit::Table| {
        let value = row.get(&source.field)?;
        let range = value.span()?;
        Some((
            value.as_str()?.to_owned(),
            Span::new(range.start, range.end),
        ))
    };
    if let Some(key) = &source.records {
        doc.as_table()
            .get(key)?
            .as_array_of_tables()?
            .iter()
            .map(field)
            .collect()
    } else {
        Some(vec![field(doc.as_table())?])
    }
}

pub(super) fn calls(text: &str, path: &str, function: &str) -> Option<Values> {
    let lang = script_language(path)?;
    let tree = lang.ast_grep(text);
    let root = tree.root();
    if node_has_error(&root) {
        return None;
    }
    // No recursive search: nested calls may refer to a shadowing parameter.
    let mut values = Vec::new();
    for statement in root
        .children()
        .filter(|n| n.kind() == "expression_statement")
    {
        let Some(call) = statement.child(0) else {
            continue;
        };
        if !matches!(call.kind().as_ref(), "call" | "call_expression")
            || !call
                .field("function")
                .is_some_and(|f| matches_api(&f, function))
        {
            continue;
        }
        if let FirstArgument::Plain { token, content } = first_argument(&call) {
            values.push((text[content.start..content.end].to_owned(), token));
        }
    }
    Some(values)
}
