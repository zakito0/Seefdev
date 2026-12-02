pub mod folding;
pub mod highlight;
pub mod language;
pub mod parser;

pub use highlight::map_spans_to_theme_colors;
pub use language::LanguageId;
pub use parser::SyntaxEngine;

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use seef_api::{BufferId, CoreEvent, EventBus, FlumeEventBus, Revision, SyntaxProvider, TextEdit, Theme};

    use super::*;

    #[test]
    fn lazy_registry_loads_zero_grammars_at_init_and_unloads_idle() {
        let engine = SyntaxEngine::new();
        assert_eq!(engine.loaded_grammar_count(), 0);
        assert_eq!(engine.active_buffer_count(), 0);

        engine.highlight_buffer(
            BufferId(1),
            Revision(0),
            Some(Path::new("a.rs")),
            "fn f() {}",
        );
        assert_eq!(engine.loaded_grammar_count(), 1);

        std::thread::sleep(Duration::from_millis(15));
        let evicted = engine.evict_idle_buffers(Duration::from_millis(5));
        assert_eq!(evicted, 1);
        assert_eq!(engine.loaded_grammar_count(), 0);
    }

    #[test]
    fn rayon_background_parse_publishes_syntax_updated_and_updates_folds() {
        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let rx = bus.subscribe();
        let engine = Arc::new(SyntaxEngine::new());

        engine.parse_async_on_rayon(
            BufferId(77),
            Revision(3),
            Some(std::path::PathBuf::from("mod.rs")),
            "fn bg() {\n    let v = 1;\n}\n".to_string(),
            Arc::clone(&bus),
        );

        let ev = rx.recv_timeout(Duration::from_secs(2)).expect("SyntaxUpdated");
        assert!(matches!(
            ev,
            CoreEvent::SyntaxUpdated {
                id: BufferId(77),
                revision: Revision(3)
            }
        ));
    }

    #[test]
    fn theme_token_capture_mapping_colors_syntax_spans() {
        let engine = SyntaxEngine::new();
        let src = "fn main() {\n    let msg = \"seef\";\n    let count = 7;\n}\n";
        let spans = engine.highlight_buffer(
            BufferId(88),
            Revision(0),
            Some(Path::new("theme_test.rs")),
            src,
        );
        let dark = Theme::default();
        let light = Theme::seef_light();
        let dark_colors = map_spans_to_theme_colors(&spans, &dark);
        let light_colors = map_spans_to_theme_colors(&spans, &light);
        assert!(!dark_colors.is_empty());
        assert_eq!(dark_colors.len(), light_colors.len());
        assert_ne!(dark_colors, light_colors);
    }

    #[test]
    fn highlights_and_folds_rust_typescript_python_and_c() {
        let engine = SyntaxEngine::new();
        assert_eq!(engine.active_buffer_count(), 0);
        let theme = Theme::default();

        let rust_src = "fn greet(name: &str) {\n    let x = 42;\n    // hi\n}\n";
        let rust_spans = engine.highlight_buffer(
            BufferId(1),
            Revision(0),
            Some(Path::new("main.rs")),
            rust_src,
        );
        assert!(rust_spans.iter().any(|s| s.token == "keyword"));
        assert!(rust_spans.iter().any(|s| s.token == "function"));
        assert!(rust_spans.iter().any(|s| s.token == "number"));
        assert!(rust_spans.iter().any(|s| s.token == "comment"));
        assert!(!map_spans_to_theme_colors(&rust_spans, &theme).is_empty());
        let rust_folds = engine.folding_ranges(
            BufferId(1),
            Revision(0),
            Some(Path::new("main.rs")),
            rust_src,
        );
        assert!(rust_folds.iter().any(|f| f.start_line == 0 && f.end_line == 3));

        let ts_src = "export function add(a: number, b: number): number {\n  const s = \"ok\";\n  return a + b;\n}\n";
        let ts_spans = engine.highlight_buffer(
            BufferId(2),
            Revision(0),
            Some(Path::new("app.ts")),
            ts_src,
        );
        assert!(ts_spans.iter().any(|s| s.token == "keyword"));
        assert!(ts_spans.iter().any(|s| s.token == "string"));
        assert!(ts_spans.iter().any(|s| s.token == "type"));
        let ts_folds = engine.folding_ranges(
            BufferId(2),
            Revision(0),
            Some(Path::new("app.ts")),
            ts_src,
        );
        assert!(!ts_folds.is_empty());

        let py_src = "def compute(v):\n    # note\n    return v + 1\n";
        let py_spans = engine.highlight_buffer(
            BufferId(3),
            Revision(0),
            Some(Path::new("script.py")),
            py_src,
        );
        assert!(py_spans.iter().any(|s| s.token == "keyword"));
        assert!(py_spans.iter().any(|s| s.token == "function"));
        assert!(py_spans.iter().any(|s| s.token == "comment"));
        let py_folds = engine.folding_ranges(
            BufferId(3),
            Revision(0),
            Some(Path::new("script.py")),
            py_src,
        );
        assert!(py_folds.iter().any(|f| f.start_line == 0 && f.end_line >= 2));

        let c_src = "int sum(int a) {\n    /* block */\n    return a + 7;\n}\n";
        let c_spans = engine.highlight_buffer(
            BufferId(4),
            Revision(0),
            Some(Path::new("util.c")),
            c_src,
        );
        assert!(c_spans.iter().any(|s| s.token == "type"));
        assert!(c_spans.iter().any(|s| s.token == "function"));
        assert!(c_spans.iter().any(|s| s.token == "comment"));
        assert!(c_spans.iter().any(|s| s.token == "number"));
        let c_folds = engine.folding_ranges(
            BufferId(4),
            Revision(0),
            Some(Path::new("util.c")),
            c_src,
        );
        assert!(!c_folds.is_empty());
    }

    #[test]
    fn incremental_reparse_updates_highlights_and_revision() {
        let engine = SyntaxEngine::new();
        let id = BufferId(10);
        let path = Path::new("lib.rs");
        let old_src = "fn alpha() {\n    let a = 1;\n}\n";
        let spans0 = engine.highlight_buffer(id, Revision(0), Some(path), old_src);
        assert!(spans0.iter().any(|s| &old_src[s.range.clone()] == "alpha"));

        let new_src = "fn alpha() {\n    let a = \"hello\";\n}\n";
        let edit_start = old_src.find('1').unwrap();
        engine.on_buffer_edited(
            id,
            Revision(0),
            Revision(1),
            Some(path),
            &[TextEdit {
                range: edit_start..edit_start + 1,
                new_text: "\"hello\"".to_string(),
            }],
            new_src,
        );

        assert_eq!(engine.cached_revision(id), Some(Revision(1)));
        let spans1 = engine.highlight_buffer(id, Revision(1), Some(path), new_src);
        assert!(spans1.iter().any(|s| s.token == "string" && &new_src[s.range.clone()] == "\"hello\""));
        engine.clear_buffer(id);
        assert_eq!(engine.cached_revision(id), None);
    }
}
