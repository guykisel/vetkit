//! Source evidence for Unreal's consuming `TQueue::Dequeue(T&)` overload.
use std::collections::HashMap;
use tree_sitter::Node;

use super::{argument, nodes, strip_parentheses};

// Body identity, receiver name -> earliest use. Restrict both ends to the
// outer block of the same free function; no member or nested scope lookup.
#[derive(Default)]
pub(super) struct Queues<'a>(HashMap<(usize, &'a str), usize>);

impl<'a> Queues<'a> {
    pub(super) fn collect(root: Node<'_>, text: &'a str) -> Self {
        if !text.contains("Dequeue")
            || !text.contains("Containers/Queue.h")
            || !text.contains("TQueue")
            || root.has_error()
        {
            return Self::default();
        }
        // Do not guess through local macro definitions, aliases or specializations.
        if nodes(root).any(|n| {
            matches!(
                n.kind(),
                "preproc_def" | "preproc_function_def" | "preproc_call"
            ) || (matches!(n.kind(), "type_identifier" | "identifier")
                && &text[n.byte_range()] == "TQueue"
                && n.parent().is_none_or(|p| {
                    p.kind() != "template_type"
                        || p.parent().is_some_and(|owner| {
                            matches!(owner.kind(), "class_specifier" | "struct_specifier")
                        })
                }))
        }) {
            return Self::default();
        }
        let mut result = Self::default();
        let mut included = false;
        for item in root.named_children(&mut root.walk()) {
            if item.kind() == "preproc_include" {
                included |= item.child_by_field_name("path").is_some_and(|p| {
                    matches!(
                        &text[p.byte_range()],
                        "\"Containers/Queue.h\"" | "<Containers/Queue.h>"
                    )
                });
            }
            if included && item.kind() == "function_definition" {
                result.function(item, text);
            }
        }
        result
    }

    fn function(&mut self, function: Node<'_>, text: &'a str) {
        let Some(sig) = function.child_by_field_name("declarator") else {
            return;
        };
        if sig
            .child_by_field_name("declarator")
            .is_none_or(|n| n.kind() != "identifier")
        {
            return;
        }
        let (Some(params), Some(body)) = (
            sig.child_by_field_name("parameters"),
            function.child_by_field_name("body"),
        ) else {
            return;
        };
        for decl in params
            .named_children(&mut params.walk())
            .chain(body.named_children(&mut body.walk()))
        {
            if let Some(name) = queue_name(decl, text) {
                self.0.insert((body.id(), name), decl.end_byte());
            }
        }
    }

    pub(super) fn dequeue<'t>(
        &self,
        assertion: Node<'t>,
        condition: Node<'t>,
        text: &str,
    ) -> Option<Node<'t>> {
        if self.0.is_empty() {
            return None;
        }
        let statement = assertion.parent()?;
        let call = strip_parentheses(condition)?;
        if statement.kind() != "expression_statement" || call.kind() != "call_expression" {
            return None;
        }
        let callee = call.child_by_field_name("function")?;
        let receiver = callee.child_by_field_name("argument")?;
        let args = call.child_by_field_name("arguments")?;
        let key = (statement.parent()?.id(), &text[receiver.byte_range()]);
        (callee.kind() == "field_expression"
            && receiver.kind() == "identifier"
            && &text[callee.child_by_field_name("operator")?.byte_range()] == "."
            && &text[callee.child_by_field_name("field")?.byte_range()] == "Dequeue"
            && argument(args, 0)?.kind() == "identifier"
            && argument(args, 1).is_none()
            && *self.0.get(&key)? <= assertion.start_byte())
        .then_some(call)
    }
}

fn queue_name<'a>(decl: Node<'_>, text: &'a str) -> Option<&'a str> {
    if !matches!(decl.kind(), "declaration" | "parameter_declaration") {
        return None;
    }
    if decl
        .named_children(&mut decl.walk())
        .any(|n| n.kind() == "type_qualifier")
    {
        return None;
    }
    let mut ty = decl.child_by_field_name("type")?;
    if ty.kind() == "qualified_identifier" && ty.child_by_field_name("scope").is_none() {
        ty = ty.child_by_field_name("name")?;
    }
    if ty.kind() != "template_type"
        || &text[ty.child_by_field_name("name")?.byte_range()] != "TQueue"
    {
        return None;
    }
    let mut name = decl.child_by_field_name("declarator")?;
    if name.kind() == "reference_declarator" {
        name = argument(name, 0)?;
    }
    (name.kind() == "identifier").then(|| &text[name.byte_range()])
}
