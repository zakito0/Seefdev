use std::ops::Range;

use seef_api::{DocumentSymbol, Position, SymbolKind};
use tree_sitter::{Node, Point, Tree};

use crate::dynamic::ResolvedLanguage;
use crate::language::LanguageId;

/// Extracts a hierarchical document symbol outline from a Tree-sitter syntax tree.
pub fn extract_document_symbols(
    lang: LanguageId,
    tree: &Tree,
    source: &str,
) -> Vec<DocumentSymbol> {
    extract_document_symbols_for_resolved(&ResolvedLanguage::Builtin(lang), tree, source)
}

pub fn extract_document_symbols_for_resolved(
    lang: &ResolvedLanguage,
    tree: &Tree,
    source: &str,
) -> Vec<DocumentSymbol> {
    let mut converter = PositionConverter::new(source);
    let mut out = Vec::new();
    collect_children(lang, tree.root_node(), source, &mut converter, false, &mut out);
    out
}

struct PositionConverter<'a> {
    source: &'a str,
    line_starts: Vec<usize>,
    line_is_ascii: Vec<bool>,
    cursor_line: usize,
    cursor_byte: usize,
    cursor_char: usize,
}

impl<'a> PositionConverter<'a> {
    fn new(source: &'a str) -> Self {
        let mut line_starts = vec![0];
        let mut line_is_ascii = Vec::new();
        let mut ascii = true;

        for (idx, &b) in source.as_bytes().iter().enumerate() {
            if !b.is_ascii() {
                ascii = false;
            }
            if b == b'\n' {
                line_is_ascii.push(ascii);
                ascii = true;
                line_starts.push(idx + 1);
            }
        }
        line_is_ascii.push(ascii);

        Self {
            source,
            line_starts,
            line_is_ascii,
            cursor_line: 0,
            cursor_byte: 0,
            cursor_char: 0,
        }
    }

    fn position_for(&mut self, point: Point, byte_offset: usize) -> Position {
        let line = point.row;
        let line_start = self.line_starts.get(line).copied().unwrap_or(0);
        let clamped_end = byte_offset.min(self.source.len()).max(line_start);

        if self.line_is_ascii.get(line).copied().unwrap_or(false) {
            return Position {
                line,
                col: clamped_end - line_start,
            };
        }

        let (base_byte, base_char) = if line == self.cursor_line && clamped_end >= self.cursor_byte {
            (self.cursor_byte, self.cursor_char)
        } else {
            (line_start, 0)
        };

        let col = self
            .source
            .get(base_byte..clamped_end)
            .map_or(point.column, |slice| base_char + slice.chars().count());

        self.cursor_line = line;
        self.cursor_byte = clamped_end;
        self.cursor_char = col;

        Position { line, col }
    }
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
    lang: &ResolvedLanguage,
    node: Node<'_>,
    source: &str,
    in_method_scope: bool,
) -> Option<(String, SymbolKind, bool)> {
    match lang {
        ResolvedLanguage::Builtin(LanguageId::Rust) => match node.kind() {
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
        ResolvedLanguage::Builtin(LanguageId::TypeScript | LanguageId::Tsx) => match node.kind() {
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
        ResolvedLanguage::Builtin(LanguageId::Python) => match node.kind() {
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
        ResolvedLanguage::Builtin(LanguageId::C) => match node.kind() {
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
        ResolvedLanguage::Dynamic(_) => match node.kind() {
            "function_declaration" | "function_definition" | "function_item" => {
                let name = field_text(node, "name", source)
                    .or_else(|| extract_c_declarator_name(node.child_by_field_name("declarator"), source))?;
                let kind = if in_method_scope {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                Some((name, kind, false))
            }
            "method_declaration" | "method_definition" => {
                Some((field_text(node, "name", source)?, SymbolKind::Method, false))
            }
            "struct_declaration" | "struct_specifier" | "struct_item" | "type_declaration" => {
                Some((field_text(node, "name", source)?, SymbolKind::Struct, false))
            }
            "class_declaration" | "class_definition" => {
                Some((field_text(node, "name", source)?, SymbolKind::Class, true))
            }
            "interface_declaration" | "trait_item" => {
                Some((field_text(node, "name", source)?, SymbolKind::Interface, true))
            }
            "enum_declaration" | "enum_specifier" | "enum_item" => {
                Some((field_text(node, "name", source)?, SymbolKind::Enum, false))
            }
            _ => None,
        },
    }
}

fn collect_children(
    lang: &ResolvedLanguage,
    parent: Node<'_>,
    source: &str,
    converter: &mut PositionConverter<'_>,
    in_method_scope: bool,
    out: &mut Vec<DocumentSymbol>,
) {
    let mut cursor = parent.walk();
    for child in parent.children(&mut cursor) {
        if let Some((name, kind, child_method_scope)) =
            classify_symbol(lang, child, source, in_method_scope)
        {
            let start = converter.position_for(child.start_position(), child.start_byte());
            let mut nested = Vec::new();
            collect_children(lang, child, source, converter, child_method_scope, &mut nested);
            let end = converter.position_for(child.end_position(), child.end_byte());
            let range: Range<Position> = start..end;
            out.push(DocumentSymbol {
                name,
                kind,
                range,
                children: nested,
            });
        } else {
            collect_children(lang, child, source, converter, in_method_scope, out);
        }
    }
}
