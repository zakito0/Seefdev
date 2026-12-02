use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use seef_api::{BufferId, CoreEvent, EventBus, FoldRange, HighlightSpan, Revision, SyntaxProvider, TextEdit};
use tree_sitter::{InputEdit, Parser, Point, Tree};

use crate::folding::collect_folding_ranges;
use crate::highlight::collect_highlights;
use crate::language::LanguageId;

#[derive(Debug)]
struct CachedSyntaxState {
    lang: LanguageId,
    revision: Revision,
    tree: Tree,
    highlights: Vec<HighlightSpan>,
    folds: Vec<FoldRange>,
    last_used: Instant,
}

#[derive(Debug, Default)]
pub struct SyntaxEngine {
    buffers: RwLock<HashMap<BufferId, CachedSyntaxState>>,
    loaded_langs: RwLock<HashSet<LanguageId>>,
}

impl SyntaxEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn loaded_grammar_count(&self) -> usize {
        self.loaded_langs.read().expect("lang lock poisoned").len()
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

    fn parse_and_cache(
        &self,
        id: BufferId,
        revision: Revision,
        lang: LanguageId,
        text: &str,
        old_tree: Option<&Tree>,
    ) -> Option<(Vec<HighlightSpan>, Vec<FoldRange>)> {
        let mut parser = Parser::new();
        parser.set_language(&lang.grammar()).ok()?;
        self.loaded_langs.write().expect("lang lock poisoned").insert(lang);
        let tree = parser.parse(text, old_tree)?;
        let highlights = collect_highlights(lang, &tree, text);
        let folds = collect_folding_ranges(lang, &tree);

        let mut guard = self.buffers.write().expect("syntax lock poisoned");
        guard.insert(
            id,
            CachedSyntaxState {
                lang,
                revision,
                tree,
                highlights: highlights.clone(),
                folds: folds.clone(),
                last_used: Instant::now(),
            },
        );
        Some((highlights, folds))
    }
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
        LanguageId::from_path(path).map(|l| l.as_str().to_string())
    }

    fn highlight_buffer(
        &self,
        id: BufferId,
        revision: Revision,
        path: Option<&Path>,
        text: &str,
    ) -> Vec<HighlightSpan> {
        let Some(lang) = path.and_then(LanguageId::from_path) else {
            return Vec::new();
        };

        {
            let guard = self.buffers.read().expect("syntax lock poisoned");
            if let Some(cached) = guard.get(&id)
                && cached.revision == revision
                && cached.lang == lang
            {
                return cached.highlights.clone();
            }
        }

        self.parse_and_cache(id, revision, lang, text, None)
            .map(|(h, _)| h)
            .unwrap_or_default()
    }

    fn folding_ranges(
        &self,
        id: BufferId,
        revision: Revision,
        path: Option<&Path>,
        text: &str,
    ) -> Vec<FoldRange> {
        let Some(lang) = path.and_then(LanguageId::from_path) else {
            return Vec::new();
        };

        {
            let guard = self.buffers.read().expect("syntax lock poisoned");
            if let Some(cached) = guard.get(&id)
                && cached.revision == revision
                && cached.lang == lang
            {
                return cached.folds.clone();
            }
        }

        self.parse_and_cache(id, revision, lang, text, None)
            .map(|(_, f)| f)
            .unwrap_or_default()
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
        let Some(lang) = path.and_then(LanguageId::from_path) else {
            return;
        };

        let existing_tree = {
            let mut guard = self.buffers.write().expect("syntax lock poisoned");
            guard.get_mut(&id).and_then(|state| {
                if state.lang != lang || state.revision != old_revision {
                    return None;
                }
                let mut cloned = state.tree.clone();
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
        };

        let _ = self.parse_and_cache(id, new_revision, lang, new_text, existing_tree.as_ref());
    }

    fn clear_buffer(&self, id: BufferId) {
        self.buffers.write().expect("syntax lock poisoned").remove(&id);
    }
}
