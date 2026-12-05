use seef_api::{ColorToken, HighlightSpan, Theme};
use streaming_iterator::StreamingIterator;
use tree_sitter::{Query, QueryCursor, Tree};

use crate::language::LanguageId;

pub const RUST_HIGHLIGHT_QUERY: &str = r#"
(line_comment) @comment
(block_comment) @comment
(string_literal) @string
(raw_string_literal) @string
(char_literal) @string
(integer_literal) @number
(float_literal) @number
(boolean_literal) @keyword
(type_identifier) @type
(primitive_type) @type
(mutable_specifier) @keyword
(function_item name: (identifier) @function)
(call_expression function: (identifier) @function)
[
  "fn" "let" "struct" "enum" "impl" "trait" "for" "in"
  "if" "else" "match" "while" "loop" "return" "use" "mod" "const" "static" "where" "async" "await"
] @keyword
"#;

pub const TS_HIGHLIGHT_QUERY: &str = r#"
(comment) @comment
(string) @string
(template_string) @string
(number) @number
(true) @keyword
(false) @keyword
(type_identifier) @type
(predefined_type) @type
(function_declaration name: (identifier) @function)
(call_expression function: (identifier) @function)
[
  "function" "const" "let" "var" "return" "if" "else" "for" "while"
  "import" "export" "from" "interface" "type" "class" "extends" "async" "await" "new"
] @keyword
"#;

pub const PYTHON_HIGHLIGHT_QUERY: &str = r#"
(comment) @comment
(string) @string
(integer) @number
(float) @number
(true) @keyword
(false) @keyword
(none) @keyword
(function_definition name: (identifier) @function)
(class_definition name: (identifier) @type)
(call function: (identifier) @function)
[
  "def" "class" "return" "if" "elif" "else" "for" "while" "in"
  "import" "from" "as" "with" "pass" "break" "continue" "async" "await" "lambda"
] @keyword
"#;

pub const C_HIGHLIGHT_QUERY: &str = r#"
(comment) @comment
(string_literal) @string
(char_literal) @string
(number_literal) @number
(primitive_type) @type
(type_identifier) @type
(function_declarator declarator: (identifier) @function)
(call_expression function: (identifier) @function)
[
  "if" "else" "for" "while" "do" "switch" "case" "default" "return"
  "struct" "enum" "typedef" "const" "static" "sizeof"
] @keyword
"#;

pub fn collect_highlights(lang: LanguageId, tree: &Tree, source: &str) -> Vec<HighlightSpan> {
    collect_highlights_with_query(lang.highlight_query(), tree, source)
}

pub fn collect_highlights_with_query(query: &Query, tree: &Tree, source: &str) -> Vec<HighlightSpan> {
    let capture_names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut captures = cursor.captures(query, tree.root_node(), source.as_bytes());
    let mut spans = Vec::new();

    while let Some((mat, capture_idx)) = captures.next() {
        let cap = mat.captures()[*capture_idx];
        let range = cap.node.byte_range();
        if range.is_empty() {
            continue;
        }
        let token = capture_names[cap.index as usize].to_string();
        spans.push(HighlightSpan { range, token });
    }

    spans.sort_by_key(|s| (s.range.start, s.range.end));
    spans
}

pub fn map_spans_to_theme_colors(
    spans: &[HighlightSpan],
    theme: &Theme,
) -> Vec<(std::ops::Range<usize>, ColorToken)> {
    spans
        .iter()
        .map(|s| (s.range.clone(), theme.token_color(&s.token)))
        .collect()
}
