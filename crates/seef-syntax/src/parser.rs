use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use seef_api::{
    BufferId, CoreEvent, DocumentSymbol, DynamicLanguageRegistration, EventBus, FoldRange,
    HighlightSpan, MAX_LINE_HIGHLIGHT_CHARS, Revision, SyntaxProvider, TextEdit,
};
use tree_sitter::{InputEdit, Parser, Point, Tree};

use crate::dynamic::{DynamicLanguageRegistry, ResolvedLanguage};
use crate::folding::collect_folding_ranges_for_resolved;
use crate::highlight::{collect_highlights, collect_highlights_with_query};
use crate::language::LanguageId;
use crate::outline::extract_document_symbols_for_resolved;

#[derive(Debug)]
struct CachedSyntaxState {
    lang: ResolvedLanguage,
    revision: Revision,
    tree: Tree,
    highlights: Vec<HighlightSpan>,
    folds: Vec<FoldRange>,
    symbols: Option<Vec<DocumentSymbol>>,
    last_used: Instant,
}

struct ParsedOutput {
    tree: Tree,
    highlights: Vec<HighlightSpan>,
    folds: Vec<FoldRange>,
}

#[derive(Debug, Default)]
pub struct SyntaxEngine {
    buffers: RwLock<HashMap<BufferId, CachedSyntaxState>>,
    loaded_langs: RwLock<HashSet<LanguageId>>,
    dynamic: DynamicLanguageRegistry,
}

impl SyntaxEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_dynamic_language(&self, reg: DynamicLanguageRegistration) -> anyhow::Result<()> {
        self.dynamic.register(reg)
    }

    pub fn unregister_dynamic_language(&self, language_id: &str) {
        self.dynamic.unregister(language_id);
        let mut guard = self.buffers.write().expect("syntax lock poisoned");
        guard.retain(|_, state| {
            !matches!(&state.lang, ResolvedLanguage::Dynamic(id) if id == language_id)
        });
    }

    pub fn evict_idle_grammars(&self, idle_timeout: Duration) -> usize {
        let (evicted_ids, any_loaded) = self.dynamic.evict_idle(idle_timeout);
        if !evicted_ids.is_empty() {
            let mut guard = self.buffers.write().expect("syntax lock poisoned");
            guard.retain(|_, state| {
                !matches!(&state.lang, ResolvedLanguage::Dynamic(id) if evicted_ids.contains(id))
            });
        }
        if !any_loaded {
            self.dynamic.reset_wasm_store_if_unused();
        }
        evicted_ids.len()
    }

    pub fn dynamic_language_count(&self) -> usize {
        self.dynamic.registered_count()
    }

    pub fn loaded_grammar_count(&self) -> usize {
        self.loaded_langs.read().expect("lang lock poisoned").len() + self.dynamic.loaded_count()
    }

    #[cfg(test)]
    pub(crate) fn register_native_dynamic_language(
        &self,
        language_id: &str,
        extensions: Vec<String>,
        language: tree_sitter::Language,
        highlights_scm: Option<String>,
    ) -> anyhow::Result<()> {
        self.dynamic
            .register_native(language_id, extensions, language, highlights_scm)
    }

    #[cfg(test)]
    pub(crate) fn is_dynamic_grammar_loaded(&self, language_id: &str) -> bool {
        self.dynamic.is_loaded(language_id)
    }

    fn resolve_language(&self, path: &Path) -> Option<ResolvedLanguage> {
        if let Some(builtin) = LanguageId::from_path(path) {
            return Some(ResolvedLanguage::Builtin(builtin));
        }
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        self.dynamic
            .resolve_extension(&ext)
            .map(ResolvedLanguage::Dynamic)
    }

    pub fn evict_idle_buffers(&self, idle_timeout: Duration) -> usize {
        let now = Instant::now();
        let mut guard = self.buffers.write().expect("syntax lock poisoned");
        let before = guard.len();
        guard.retain(|_, state| now.duration_since(state.last_used) < idle_timeout);
        if guard.is_empty() {
            self.loaded_langs.write().expect("lang lock poisoned").clear();
        }
        before.saturating_sub(guard.len())
    }

    pub fn parse_async_on_rayon(
        self: &Arc<Self>,
        id: BufferId,
        revision: Revision,
        path: Option<std::path::PathBuf>,
        text: String,
        event_bus: Arc<dyn EventBus>,
    ) {
        let engine = Arc::clone(self);
        rayon::spawn(move || {
            let _ = engine.highlight_buffer(id, revision, path.as_deref(), &text);
            event_bus.publish(CoreEvent::SyntaxUpdated { id, revision });
        });
    }

    pub fn cached_revision(&self, id: BufferId) -> Option<Revision> {
        self.buffers
            .read()
            .expect("syntax lock poisoned")
            .get(&id)
            .map(|s| s.revision)
    }

    pub fn active_buffer_count(&self) -> usize {
        self.buffers.read().expect("syntax lock poisoned").len()
    }

    #[cfg(test)]
    pub(crate) fn has_cached_symbols(&self, id: BufferId) -> bool {
        self.buffers
            .read()
            .expect("syntax lock poisoned")
            .get(&id)
            .is_some_and(|s| s.symbols.is_some())
    }

    fn parse_and_cache(
        &self,
        id: BufferId,
        revision: Revision,
        lang: ResolvedLanguage,
        text: &str,
        old_tree: Option<&Tree>,
    ) -> Option<ParsedOutput> {
        let (tree, highlights) = match &lang {
            ResolvedLanguage::Builtin(builtin) => {
                let builtin = *builtin;
                let tree = run_isolated("tree_sitter_parse", || {
                    let mut parser = Parser::new();
                    if parser.set_language(&builtin.grammar()).is_err() {
                        return None;
                    }
                    parser.parse(text, old_tree)
                })?;
                self.loaded_langs
                    .write()
                    .expect("lang lock poisoned")
                    .insert(builtin);

                let highlights = run_isolated("collect_highlights", || {
                    cap_highlights_per_line(text, collect_highlights(builtin, &tree, text))
                });
                (tree, highlights)
            }
            ResolvedLanguage::Dynamic(lang_id) => {
                let loaded = self.dynamic.get_or_load(lang_id)?;
                let tree = self.dynamic.parse(&loaded, text, old_tree)?;
                let highlights = match loaded.query.as_deref() {
                    Some(query) => run_isolated("collect_dynamic_highlights", || {
                        cap_highlights_per_line(
                            text,
                            collect_highlights_with_query(query, &tree, text),
                        )
                    }),
                    None => Vec::new(),
                };
                (tree, highlights)
            }
        };

        let folds = run_isolated("collect_folding_ranges", || {
            collect_folding_ranges_for_resolved(&lang, &tree)
        });

        let mut guard = self.buffers.write().expect("syntax lock poisoned");
        guard.insert(
            id,
            CachedSyntaxState {
                lang,
                revision,
                tree: tree.clone(),
                highlights: highlights.clone(),
                folds: folds.clone(),
                symbols: None,
                last_used: Instant::now(),
            },
        );
        Some(ParsedOutput {
            tree,
            highlights,
            folds,
        })
    }

    fn get_or_parse<T: Default>(
        &self,
        id: BufferId,
        revision: Revision,
        path: Option<&Path>,
        text: &str,
        from_cache: impl FnOnce(&CachedSyntaxState) -> T,
        from_parsed: impl FnOnce(ParsedOutput) -> T,
    ) -> T {
        let Some(lang) = path.and_then(|p| self.resolve_language(p)) else {
            return T::default();
        };

        let cached_hit = {
            let guard = self.buffers.read().expect("syntax lock poisoned");
            guard
                .get(&id)
                .filter(|cached| cached.revision == revision && cached.lang == lang)
                .map(from_cache)
        };
        if let Some(hit) = cached_hit {
            if let ResolvedLanguage::Dynamic(ref lang_id) = lang {
                self.dynamic.touch(lang_id);
            }
            return hit;
        }

        self.parse_and_cache(id, revision, lang, text, None)
            .map(from_parsed)
            .unwrap_or_default()
    }
}

pub(crate) fn run_isolated<T: Default>(label: &str, f: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(_) => {
            tracing::warn!(stage = label, "seef-syntax isolated a panic");
            T::default()
        }
    }
}

fn floor_char_boundary(source: &str, index: usize) -> usize {
    let mut idx = index.min(source.len());
    while idx > 0 && !source.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn cap_highlights_per_line(source: &str, spans: Vec<HighlightSpan>) -> Vec<HighlightSpan> {
    if spans.is_empty() || source.is_empty() {
        return Vec::new();
    }

    let mut line_starts = vec![0usize];
    let mut line_caps = Vec::new();
    let bytes = source.as_bytes();

    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let start = *line_starts.last().expect("line_starts non-empty");
            let cap = floor_char_boundary(
                source,
                start.saturating_add(MAX_LINE_HIGHLIGHT_CHARS).min(idx),
            );
            line_caps.push(cap);
            line_starts.push(idx + 1);
        }
    }
    let last_start = *line_starts.last().expect("line_starts non-empty");
    let last_cap = floor_char_boundary(
        source,
        last_start
            .saturating_add(MAX_LINE_HIGHLIGHT_CHARS)
            .min(source.len()),
    );
    line_caps.push(last_cap);

    let mut capped = Vec::with_capacity(spans.len());
    for mut span in spans {
        if span.range.start >= span.range.end || span.range.start >= source.len() {
            continue;
        }
        let end_byte = span.range.end.min(source.len());
        let start_line = line_starts
            .partition_point(|&start| start <= span.range.start)
            .saturating_sub(1);
        let end_probe = end_byte.saturating_sub(1).max(span.range.start);
        let end_line = line_starts
            .partition_point(|&start| start <= end_probe)
            .saturating_sub(1);

        let start_cap = line_caps[start_line];
        if span.range.start >= start_cap {
            continue;
        }

        let end_cap = line_caps[end_line];
        let capped_end = end_byte.min(end_cap);
        if capped_end > span.range.start {
            span.range.end = capped_end;
            capped.push(span);
        }
    }

    capped
}

fn byte_to_point(text: &str, byte_offset: usize) -> Point {
    let clamped = byte_offset.min(text.len());
    let mut row = 0usize;
    let mut col = 0usize;
    for &b in &text.as_bytes()[..clamped] {
        if b == b'\n' {
            row += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    Point { row, column: col }
}

fn advance_point(start: Point, inserted: &str) -> Point {
    let mut row = start.row;
    let mut col = start.column;
    for &b in inserted.as_bytes() {
        if b == b'\n' {
            row += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    Point { row, column: col }
}

impl SyntaxProvider for SyntaxEngine {
    fn language_for_path(&self, path: &Path) -> Option<String> {
        self.resolve_language(path)
            .map(|lang| lang.as_str().to_string())
    }

    fn highlight_buffer(
        &self,
        id: BufferId,
        revision: Revision,
        path: Option<&Path>,
        text: &str,
    ) -> Vec<HighlightSpan> {
        self.get_or_parse(
            id,
            revision,
            path,
            text,
            |cached| cached.highlights.clone(),
            |out| out.highlights,
        )
    }

    fn folding_ranges(
        &self,
        id: BufferId,
        revision: Revision,
        path: Option<&Path>,
        text: &str,
    ) -> Vec<FoldRange> {
        self.get_or_parse(
            id,
            revision,
            path,
            text,
            |cached| cached.folds.clone(),
            |out| out.folds,
        )
    }

    fn document_symbols(
        &self,
        id: BufferId,
        revision: Revision,
        path: Option<&Path>,
        text: &str,
    ) -> Vec<DocumentSymbol> {
        let Some(lang) = path.and_then(|p| self.resolve_language(p)) else {
            return Vec::new();
        };

        let cached_tree = {
            let guard = self.buffers.read().expect("syntax lock poisoned");
            if let Some(cached) = guard.get(&id)
                && cached.revision == revision
                && cached.lang == lang
            {
                if let Some(symbols) = &cached.symbols {
                    let symbols = symbols.clone();
                    drop(guard);
                    if let ResolvedLanguage::Dynamic(ref lang_id) = lang {
                        self.dynamic.touch(lang_id);
                    }
                    return symbols;
                }
                Some(cached.tree.clone())
            } else {
                None
            }
        };

        if cached_tree.is_some()
            && let ResolvedLanguage::Dynamic(ref lang_id) = lang
        {
            self.dynamic.touch(lang_id);
        }

        let Some(tree) = cached_tree.or_else(|| {
            self.parse_and_cache(id, revision, lang.clone(), text, None)
                .map(|out| out.tree)
        }) else {
            return Vec::new();
        };

        let symbols = run_isolated("extract_document_symbols", || {
            extract_document_symbols_for_resolved(&lang, &tree, text)
        });

        let mut guard = self.buffers.write().expect("syntax lock poisoned");
        if let Some(state) = guard.get_mut(&id)
            && state.revision == revision
            && state.lang == lang
        {
            state.symbols = Some(symbols.clone());
        }

        symbols
    }

    fn on_buffer_edited(
        &self,
        id: BufferId,
        old_revision: Revision,
        new_revision: Revision,
        path: Option<&Path>,
        edits: &[TextEdit],
        new_text: &str,
    ) {
        let Some(lang) = path.and_then(|p| self.resolve_language(p)) else {
            return;
        };

        let existing_tree = {
            let guard = self.buffers.read().expect("syntax lock poisoned");
            guard.get(&id).and_then(|state| {
                if state.lang != lang || state.revision != old_revision {
                    return None;
                }
                Some(state.tree.clone())
            })
        };

        let edited_tree = existing_tree.and_then(|mut cloned| {
            run_isolated("tree_edit", || {
                // Apply edits using positions computed against the updated text where possible.
                for edit in edits {
                    let start_byte = edit.range.start.min(new_text.len());
                    let start_position = byte_to_point(new_text, start_byte);
                    let old_end_byte = edit.range.end;
                    let new_end_byte = start_byte + edit.new_text.len();
                    let new_end_position = advance_point(start_position, &edit.new_text);
                    // Estimate old_end_position cleanly on same-line or fallback
                    let old_span = old_end_byte.saturating_sub(edit.range.start);
                    let old_end_position = Point {
                        row: start_position.row,
                        column: start_position.column + old_span,
                    };
                    cloned.edit(&InputEdit {
                        start_byte,
                        old_end_byte,
                        new_end_byte,
                        start_position,
                        old_end_position,
                        new_end_position,
                    });
                }
                Some(cloned)
            })
        });

        let _ = self.parse_and_cache(id, new_revision, lang, new_text, edited_tree.as_ref());
    }

    fn clear_buffer(&self, id: BufferId) {
        self.buffers.write().expect("syntax lock poisoned").remove(&id);
    }

    fn register_dynamic_language(&self, reg: DynamicLanguageRegistration) -> anyhow::Result<()> {
        SyntaxEngine::register_dynamic_language(self, reg)
    }

    fn unregister_dynamic_language(&self, language_id: &str) {
        SyntaxEngine::unregister_dynamic_language(self, language_id);
    }
}
