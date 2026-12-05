use seef_api::FoldRange;
use tree_sitter::{Node, Tree};

use crate::dynamic::ResolvedLanguage;
use crate::language::LanguageId;

fn is_foldable_kind(lang: &ResolvedLanguage, kind: &str) -> bool {
    match lang {
        ResolvedLanguage::Builtin(LanguageId::Rust) => matches!(
            kind,
            "function_item"
                | "struct_item"
                | "enum_item"
                | "impl_item"
                | "trait_item"
                | "mod_item"
                | "block"
                | "block_comment"
        ),
        ResolvedLanguage::Builtin(LanguageId::TypeScript | LanguageId::Tsx) => matches!(
            kind,
            "function_declaration"
                | "method_definition"
                | "class_declaration"
                | "interface_declaration"
                | "statement_block"
                | "object"
                | "comment"
        ),
        ResolvedLanguage::Builtin(LanguageId::Python) => matches!(
            kind,
            "function_definition" | "class_definition" | "if_statement" | "for_statement" | "while_statement"
        ),
        ResolvedLanguage::Builtin(LanguageId::C) => matches!(
            kind,
            "function_definition" | "struct_specifier" | "enum_specifier" | "compound_statement" | "comment"
        ),
        ResolvedLanguage::Dynamic(_) => matches!(
            kind,
            "function_declaration"
                | "function_definition"
                | "function_item"
                | "method_declaration"
                | "method_definition"
                | "struct_declaration"
                | "struct_specifier"
                | "struct_item"
                | "type_declaration"
                | "class_declaration"
                | "class_definition"
                | "interface_declaration"
                | "enum_declaration"
                | "enum_item"
                | "impl_item"
                | "trait_item"
                | "mod_item"
                | "block"
                | "statement_block"
                | "compound_statement"
                | "object"
                | "array"
                | "table"
        ),
    }
}

pub fn collect_folding_ranges(lang: LanguageId, tree: &Tree) -> Vec<FoldRange> {
    collect_folding_ranges_for_resolved(&ResolvedLanguage::Builtin(lang), tree)
}

pub fn collect_folding_ranges_for_resolved(lang: &ResolvedLanguage, tree: &Tree) -> Vec<FoldRange> {
    let mut ranges = Vec::new();
    let mut stack: Vec<Node<'_>> = vec![tree.root_node()];

    while let Some(node) = stack.pop() {
        let start_line = node.start_position().row;
        let end_line = node.end_position().row;
        if end_line > start_line && is_foldable_kind(lang, node.kind()) {
            ranges.push(FoldRange {
                start_line,
                end_line,
            });
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }

    ranges.sort_by_key(|r| (r.start_line, r.end_line));
    ranges.dedup();
    ranges
}
