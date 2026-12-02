use std::ops::Range;

use seef_api::{DocumentSymbol, Position, SymbolKind};
use tree_sitter::{Node, Point, Tree};

use crate::language::LanguageId;

/// Extracts a hierarchical document symbol outline from a Tree-sitter syntax tree.
pub fn extract_document_symbols(
    lang: LanguageId,
    tree: &Tree,
    source: &str,
) -> Vec<DocumentSymbol> {
    let line_starts = compute_line_starts(source);
    let mut out = Vec::new();
    collect_children(lang, tree.root_node(), source, &line_starts, false, &mut out);
    out
}

fn compute_line_starts(source: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (idx, b) in source.as_bytes().iter().enumerate() {
        if *b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn point_to_position(point: Point, byte_offset: usize, line_starts: &[usize], source: &str) -> Position {
    let line = point.row;
    let line_start = line_starts.get(line).copied().unwrap_or(0);
    let clamped_end = byte_offset.min(source.len()).max(line_start);
    let col = source
        .get(line_start..clamped_end)
        .map_or(point.column, |slice| slice.chars().count());
    Position { line, col }
}

fn node_range(node: Node<'_>, line_starts: &[usize], source: &str) -> Range<Position> {
    let start = point_to_position(node.start_position(), node.start_byte(), line_starts, source);
    let end = point_to_position(node.end_position(), node.end_byte(), line_starts, source);
    start..end
}

fn node_text<'a>(node: Node<'_>, source: &'a str) -> Option<&'a str> {
    source
        .get(node.start_byte()..node.end_byte())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn field_text(node: Node<'_>, field: &str, source: &str) -> Option<String> {
    node.child_by_field_name(field)
        .and_then(|child| node_text(child, source))
        .map(str::to_string)
}

fn extract_c_declarator_name(declarator: Option<Node<'_>>, source: &str) -> Option<String> {
    let mut current = declarator?;
    loop {
        match current.kind() {
            "identifier" | "field_identifier" | "type_identifier" => {
                return node_text(current, source).map(str::to_string);
            }
            "function_declarator"
            | "pointer_declarator"
            | "parenthesized_declarator"
            | "array_declarator"
            | "attributed_declarator" => {
                current = current.child_by_field_name("declarator").or_else(|| {
                    let mut cursor = current.walk();
                    current
                        .named_children(&mut cursor)
                        .find(|n| !matches!(n.kind(), "parameter_list" | "type_qualifier"))
                })?;
            }
            _ => return None,
        }
    }
}

fn classify_symbol(
    lang: LanguageId,
    node: Node<'_>,
    source: &str,
    in_method_scope: bool,
) -> Option<(String, SymbolKind, bool)> {
    match lang {
        LanguageId::Rust => match node.kind() {
            "struct_item" => Some((field_text(node, "name", source)?, SymbolKind::Struct, false)),
            "enum_item" => Some((field_text(node, "name", source)?, SymbolKind::Enum, false)),
            "trait_item" => Some((field_text(node, "name", source)?, SymbolKind::Trait, true)),
            "impl_item" => {
                let trait_name = field_text(node, "trait", source);
                let type_name = field_text(node, "type", source);
                let name = match (trait_name, type_name) {
                    (Some(tr), Some(ty)) => format!("impl {tr} for {ty}"),
                    (None, Some(ty)) => format!("impl {ty}"),
                    _ => "impl".to_string(),
                };
                Some((name, SymbolKind::Struct, true))
            }
            "function_item" => {
                let kind = if in_method_scope {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                Some((field_text(node, "name", source)?, kind, false))
            }
            "function_signature_item" if in_method_scope => {
                Some((field_text(node, "name", source)?, SymbolKind::Method, false))
            }
            "mod_item" => Some((field_text(node, "name", source)?, SymbolKind::Module, false)),
            "const_item" => Some((field_text(node, "name", source)?, SymbolKind::Constant, false)),
            _ => None,
        },
        LanguageId::TypeScript | LanguageId::Tsx => match node.kind() {
            "function_declaration" => {
                Some((field_text(node, "name", source)?, SymbolKind::Function, false))
            }
            "class_declaration" => {
                Some((field_text(node, "name", source)?, SymbolKind::Class, true))
            }
            "interface_declaration" => {
                Some((field_text(node, "name", source)?, SymbolKind::Interface, true))
            }
            "method_definition" => {
                Some((field_text(node, "name", source)?, SymbolKind::Method, false))
            }
            _ => None,
        },
        LanguageId::Python => match node.kind() {
            "class_definition" => {
                Some((field_text(node, "name", source)?, SymbolKind::Class, true))
            }
            "function_definition" => {
                let kind = if in_method_scope {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                Some((field_text(node, "name", source)?, kind, false))
            }
            _ => None,
        },
        LanguageId::C => match node.kind() {
            "function_definition" => {
                let name = extract_c_declarator_name(node.child_by_field_name("declarator"), source)?;
                Some((name, SymbolKind::Function, false))
            }
            "struct_specifier" => {
                node.child_by_field_name("body")?;
                Some((field_text(node, "name", source)?, SymbolKind::Struct, false))
            }
            "enum_specifier" => {
                node.child_by_field_name("body")?;
                Some((field_text(node, "name", source)?, SymbolKind::Enum, false))
            }
            _ => None,
        },
    }
}

fn collect_children(
    lang: LanguageId,
    parent: Node<'_>,
    source: &str,
    line_starts: &[usize],
    in_method_scope: bool,
    out: &mut Vec<DocumentSymbol>,
) {
    let mut cursor = parent.walk();
    for child in parent.children(&mut cursor) {
        if let Some((name, kind, child_method_scope)) =
            classify_symbol(lang, child, source, in_method_scope)
        {
            let mut nested = Vec::new();
            collect_children(lang, child, source, line_starts, child_method_scope, &mut nested);
            out.push(DocumentSymbol {
                name,
                kind,
                range: node_range(child, line_starts, source),
                children: nested,
            });
        } else {
            collect_children(lang, child, source, line_starts, in_method_scope, out);
        }
    }
}
