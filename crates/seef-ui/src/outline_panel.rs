use gpui::{Div, ParentElement, Styled, div, px};
use seef_api::{DocumentSymbol, LargeFileTier, SymbolKind, SyntaxProvider, Theme};
use seef_core::TextBuffer;

use crate::icons::{IconName, render_icon};
use crate::theme::to_gpui_rgba;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineRow {
    pub name: String,
    pub kind: SymbolKind,
    pub line: usize,
    pub col: usize,
    pub depth: usize,
}

#[derive(Debug, Default)]
pub struct OutlinePanelState {
    pub symbols: Vec<DocumentSymbol>,
}

impl OutlinePanelState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn refresh(&mut self, syntax: Option<&dyn SyntaxProvider>, buffer: Option<&TextBuffer>) {
        let (Some(syntax), Some(buffer)) = (syntax, buffer) else {
            self.symbols.clear();
            return;
        };

        if buffer.file_tier() != LargeFileTier::Full {
            self.symbols.clear();
            return;
        }

        let snap = buffer.text_snapshot();
        let text = snap.text();
        let id = buffer.id();
        let rev = buffer.revision();
        let path = buffer.path().cloned();

        let extracted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            syntax.document_symbols(id, rev, path.as_deref(), &text)
        }))
        .unwrap_or_default();

        self.symbols = extracted;
    }

    pub fn flattened_rows(&self) -> Vec<OutlineRow> {
        let mut out = Vec::new();
        flatten_recursive(&self.symbols, 0, &mut out);
        out
    }
}

fn flatten_recursive(symbols: &[DocumentSymbol], depth: usize, out: &mut Vec<OutlineRow>) {
    for sym in symbols {
        out.push(OutlineRow {
            name: sym.name.clone(),
            kind: sym.kind,
            line: sym.range.start.line,
            col: sym.range.start.col,
            depth,
        });
        flatten_recursive(&sym.children, depth + 1, out);
    }
}

pub fn symbol_kind_badge(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::Function => "fn",
        SymbolKind::Method => "m",
        SymbolKind::Struct => "S",
        SymbolKind::Enum => "E",
        SymbolKind::Trait => "T",
        SymbolKind::Class => "C",
        SymbolKind::Interface => "I",
        SymbolKind::Module => "mod",
        SymbolKind::Constant => "K",
    }
}

/// Renders a single Outline symbol row with nesting indentation, kind badge, and icon.
pub fn render_outline_row(row: &OutlineRow, is_active: bool, theme: &Theme) -> Div {
    let fg = to_gpui_rgba(theme.colors.foreground);
    let muted = to_gpui_rgba(theme.colors.gutter_foreground);
    let accent = to_gpui_rgba(theme.colors.accent);
    let bg = if is_active {
        to_gpui_rgba(theme.colors.active_line)
    } else {
        to_gpui_rgba(theme.colors.gutter_background)
    };

    let indent = px((row.depth * 12 + 8) as f32);
    div()
        .h(px(22.0))
        .w_full()
        .pl(indent)
        .pr_2()
        .flex()
        .items_center()
        .justify_between()
        .bg(bg)
        .text_xs()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .overflow_hidden()
                .child(render_icon(IconName::FileCode, 12.0, accent))
                .child(
                    div()
                        .text_color(muted)
                        .child(format!("[{}]", symbol_kind_badge(row.kind))),
                )
                .child(
                    div()
                        .text_color(if is_active { accent } else { fg })
                        .child(row.name.clone()),
                ),
        )
        .child(
            div()
                .text_color(muted)
                .child(format!(":{}", row.line + 1)),
        )
}
