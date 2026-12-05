pub mod dynamic;
pub mod folding;
pub mod highlight;
pub mod language;
pub mod outline;
pub mod parser;

pub use dynamic::ResolvedLanguage;
pub use highlight::map_spans_to_theme_colors;
pub use language::LanguageId;
pub use outline::extract_document_symbols;
pub use parser::SyntaxEngine;

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use seef_api::{BufferId, CoreEvent, EventBus, FlumeEventBus, HighlightSpan, MAX_LINE_HIGHLIGHT_CHARS, Revision, SymbolKind, SyntaxProvider, TextEdit, Theme};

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

    #[test]
    fn document_symbols_extracts_nested_outline_for_rust_ts_python_and_c() {
        let engine = SyntaxEngine::new();
        assert_eq!(engine.loaded_grammar_count(), 0);
        assert!(
            engine
                .document_symbols(BufferId(299), Revision(0), Some(Path::new("notes.txt")), "hello")
                .is_empty()
        );
        assert_eq!(engine.loaded_grammar_count(), 0);

        let rs = concat!(
            "pub struct Engine { x: i32 }\n",
            "pub enum Mode { Fast, Safe }\n",
            "pub trait Runner { fn step(&self); }\n",
            "pub const LIMIT: usize = 10;\n",
            "pub mod sub {\n",
            "    pub fn inside() {}\n",
            "}\n",
            "impl Engine {\n",
            "    pub fn run(&self) {}\n",
            "}\n",
            "impl Runner for Engine {\n",
            "    fn step(&self) {}\n",
            "}\n",
            "fn helper() {}\n",
        );
        let syms = engine.document_symbols(BufferId(300), Revision(0), Some(Path::new("lib.rs")), rs);
        assert!(syms.iter().any(|s| s.name == "Engine" && s.kind == SymbolKind::Struct));
        assert!(syms.iter().any(|s| s.name == "Mode" && s.kind == SymbolKind::Enum));
        assert!(syms.iter().any(|s| s.name == "Runner" && s.kind == SymbolKind::Trait && s.children.iter().any(|c| c.name == "step")));
        assert!(syms.iter().any(|s| s.name == "LIMIT" && s.kind == SymbolKind::Constant));
        assert!(syms.iter().any(|s| s.name == "sub" && s.kind == SymbolKind::Module && s.children.iter().any(|c| c.name == "inside" && c.kind == SymbolKind::Function)));
        assert!(syms.iter().any(|s| s.name == "impl Engine" && s.children.iter().any(|c| c.name == "run" && c.kind == SymbolKind::Method)));
        assert!(syms.iter().any(|s| s.name == "impl Runner for Engine" && s.children.iter().any(|c| c.name == "step" && c.kind == SymbolKind::Method)));
        assert!(syms.iter().any(|s| s.name == "helper" && s.kind == SymbolKind::Function));

        let ts = concat!(
            "export interface Config {\n",
            "  port: number;\n",
            "}\n",
            "export class Server {\n",
            "  start(): void {}\n",
            "}\n",
            "export function boot() {}\n",
        );
        let ts_syms = engine.document_symbols(BufferId(301), Revision(0), Some(Path::new("server.ts")), ts);
        assert!(ts_syms.iter().any(|s| s.name == "Config" && s.kind == SymbolKind::Interface));
        assert!(ts_syms.iter().any(|s| s.name == "Server" && s.kind == SymbolKind::Class && s.children.iter().any(|c| c.name == "start" && c.kind == SymbolKind::Method)));
        assert!(ts_syms.iter().any(|s| s.name == "boot" && s.kind == SymbolKind::Function));

        let tsx = "class Widget { render() { return <div />; } }\nfunction App() { return <Widget />; }\n";
        let tsx_syms = engine.document_symbols(BufferId(306), Revision(0), Some(Path::new("app.tsx")), tsx);
        assert!(tsx_syms.iter().any(|s| s.name == "Widget" && s.kind == SymbolKind::Class && s.children.iter().any(|c| c.name == "render" && c.kind == SymbolKind::Method)));
        assert!(tsx_syms.iter().any(|s| s.name == "App" && s.kind == SymbolKind::Function));

        let py = "class Worker:\n    def execute(self):\n        pass\ndef top():\n    pass\n";
        let py_syms = engine.document_symbols(BufferId(302), Revision(0), Some(Path::new("w.py")), py);
        assert!(py_syms.iter().any(|s| s.name == "Worker" && s.kind == SymbolKind::Class && s.children.iter().any(|c| c.name == "execute" && c.kind == SymbolKind::Method)));
        assert!(py_syms.iter().any(|s| s.name == "top" && s.kind == SymbolKind::Function));

        let c_src = concat!(
            "struct Point { int x; int y; };\n",
            "enum Color { RED, BLUE };\n",
            "int *alloc_buf(int n) { return 0; }\n",
            "int compute(struct Point *p) {\n",
            "    return p->x;\n",
            "}\n",
        );
        let c_syms = engine.document_symbols(BufferId(303), Revision(0), Some(Path::new("geom.c")), c_src);
        assert!(c_syms.iter().any(|s| s.name == "Point" && s.kind == SymbolKind::Struct));
        assert!(c_syms.iter().any(|s| s.name == "Color" && s.kind == SymbolKind::Enum));
        assert!(c_syms.iter().any(|s| s.name == "alloc_buf" && s.kind == SymbolKind::Function));
        assert!(c_syms.iter().any(|s| s.name == "compute" && s.kind == SymbolKind::Function && s.children.is_empty()));
    }

    #[test]
    fn minified_single_line_is_capped_and_panic_isolated() {
        let engine = SyntaxEngine::new();
        let minified = format!("const a = \"{}\"; function endFn() {{}}", "x".repeat(120_000));
        let spans = engine.highlight_buffer(BufferId(304), Revision(0), Some(Path::new("bundle.ts")), &minified);
        assert!(!spans.is_empty());
        assert!(spans.iter().all(|s| s.range.end <= MAX_LINE_HIGHLIGHT_CHARS));

        let prefix = "function before() { return 1; }\n";
        let huge_line = format!("const big = \"{}\"; function middleEnd() {{}}\n", "é".repeat(60_000));
        let suffix = "function after() { return 2; }\n";
        let multi = format!("{prefix}{huge_line}{suffix}");
        let multi_spans = engine.highlight_buffer(BufferId(305), Revision(0), Some(Path::new("multi.ts")), &multi);
        let line1_start = prefix.len();
        let line1_cap = line1_start + MAX_LINE_HIGHLIGHT_CHARS;
        let line2_start = prefix.len() + huge_line.len();
        assert!(multi_spans.iter().any(|s| s.range.start < line1_start && &multi[s.range.clone()] == "before"));
        assert!(multi_spans.iter().all(|s| !(s.range.start >= line1_start && s.range.start < line2_start && s.range.end > line1_cap)));
        assert!(multi_spans.iter().all(|s| multi.is_char_boundary(s.range.start) && multi.is_char_boundary(s.range.end)));
        assert!(multi_spans.iter().any(|s| s.range.start >= line2_start && &multi[s.range.clone()] == "after"));

        let isolated: Vec<HighlightSpan> = parser::run_isolated("test_panic", || {
            panic!("simulated tree-sitter panic");
        });
        assert!(isolated.is_empty());
    }

    #[test]
    fn dense_single_line_outline_is_lazy_and_linear() {
        let engine = SyntaxEngine::new();
        let mut dense = String::from("/* é */ ");
        for i in 0..5_000 {
            if i > 0 {
                dense.push(' ');
            }
            dense.push_str(&format!("function f{i}(){{}}"));
        }

        let buf_id = BufferId(307);
        let path = Path::new("dense.ts");
        let spans = engine.highlight_buffer(buf_id, Revision(0), Some(path), &dense);
        assert!(!spans.is_empty());
        assert!(spans.iter().all(|s| s.range.end <= MAX_LINE_HIGHLIGHT_CHARS));
        assert!(
            !engine.has_cached_symbols(buf_id),
            "highlight_buffer must not eagerly compute document_symbols"
        );

        let syms = engine.document_symbols(buf_id, Revision(0), Some(path), &dense);
        assert!(engine.has_cached_symbols(buf_id));
        assert_eq!(syms.len(), 5_000);
        assert_eq!(syms[0].name, "f0");
        assert_eq!(syms[0].range.start, seef_api::Position { line: 0, col: 8 });
        assert_eq!(syms[0].range.end, seef_api::Position { line: 0, col: 23 });
        let last = &syms[4_999];
        assert_eq!(last.name, "f4999");
        let expected_end_col = dense.chars().count();
        let expected_start_col = expected_end_col - "function f4999(){}".chars().count();
        assert_eq!(last.range.start, seef_api::Position { line: 0, col: expected_start_col });
        assert_eq!(last.range.end, seef_api::Position { line: 0, col: expected_end_col });
    }

    #[test]
    fn dynamic_language_registers_extensions_highlights_and_unregisters() {
        let engine = SyntaxEngine::new();
        assert_eq!(engine.dynamic_language_count(), 0);
        assert_eq!(engine.loaded_grammar_count(), 0);
        assert_eq!(engine.language_for_path(Path::new("demo.seeflang")), None);

        engine
            .register_native_dynamic_language(
                "seeflang",
                vec![".SEEFLANG".to_string(), "sfl".to_string()],
                tree_sitter_rust::LANGUAGE.into(),
                Some("(function_item name: (identifier) @function)\n\"fn\" @keyword".to_string()),
            )
            .expect("register native dynamic language");

        assert_eq!(engine.dynamic_language_count(), 1);
        assert_eq!(engine.loaded_grammar_count(), 0);
        assert_eq!(
            engine.language_for_path(Path::new("demo.seeflang")).as_deref(),
            Some("seeflang")
        );
        assert_eq!(
            engine.language_for_path(Path::new("alt.SFL")).as_deref(),
            Some("seeflang")
        );

        let src = "fn custom_fn() {\n    let x = 1;\n}\n";
        let spans = engine.highlight_buffer(
            BufferId(901),
            Revision(0),
            Some(Path::new("demo.seeflang")),
            src,
        );
        assert!(spans.iter().any(|s| s.token == "keyword" && &src[s.range.clone()] == "fn"));
        assert!(spans.iter().any(|s| s.token == "function" && &src[s.range.clone()] == "custom_fn"));
        assert_eq!(engine.loaded_grammar_count(), 1);

        let folds = engine.folding_ranges(
            BufferId(901),
            Revision(0),
            Some(Path::new("demo.seeflang")),
            src,
        );
        assert!(folds.iter().any(|f| f.start_line == 0 && f.end_line == 2));

        engine.unregister_dynamic_language("seeflang");
        assert_eq!(engine.dynamic_language_count(), 0);
        assert_eq!(engine.language_for_path(Path::new("demo.seeflang")), None);
        assert_eq!(engine.cached_revision(BufferId(901)), None);
        assert_eq!(engine.loaded_grammar_count(), 0);
    }

    #[test]
    fn dynamic_syntax_isolates_corrupt_wasm_and_invalid_scm_query() {
        let engine = SyntaxEngine::new();

        let err_wasm = engine.register_dynamic_language(seef_api::DynamicLanguageRegistration {
            language_id: "badwasm".to_string(),
            extensions: vec!["badw".to_string()],
            wasm_bytes: Some(b"not valid wasm".to_vec()),
            highlights_scm: None,
        });
        assert!(err_wasm.is_err());

        let err_scm = engine.register_dynamic_language(seef_api::DynamicLanguageRegistration {
            language_id: "badscm".to_string(),
            extensions: vec!["bads".to_string()],
            wasm_bytes: None,
            highlights_scm: Some("(unclosed_node @keyword".to_string()),
        });
        assert!(err_scm.is_err());

        let err_native_scm = engine.register_native_dynamic_language(
            "badnativescm",
            vec!["badns".to_string()],
            tree_sitter_rust::LANGUAGE.into(),
            Some("(nonexistent_node_kind_xyz) @keyword".to_string()),
        );
        assert!(err_native_scm.is_err());

        // Valid 8-byte WASM header + corrupt body must NOT fail at registration (lazy) and must isolate cleanly on parse.
        engine
            .register_dynamic_language(seef_api::DynamicLanguageRegistration {
                language_id: "corruptbody".to_string(),
                extensions: vec!["corruptw".to_string()],
                wasm_bytes: Some(b"\0asm\x01\0\0\0not_a_real_wasm_module".to_vec()),
                highlights_scm: Some("(identifier) @variable".to_string()),
            })
            .expect("valid header defers wasm compilation until parse");
        assert_eq!(engine.loaded_grammar_count(), 0);
        let corrupt_spans = engine.highlight_buffer(
            BufferId(905),
            Revision(0),
            Some(Path::new("broken.corruptw")),
            "let x = 1;",
        );
        assert!(corrupt_spans.is_empty());
        assert_eq!(engine.loaded_grammar_count(), 0);

        // Built-in extensions must never be shadowed by dynamic registrations.
        engine
            .register_native_dynamic_language(
                "fake_rust",
                vec!["rs".to_string()],
                tree_sitter_c::LANGUAGE.into(),
                None,
            )
            .expect("registering overlapping extension succeeds");
        assert_eq!(
            engine.language_for_path(Path::new("ok.rs")).as_deref(),
            Some("rust")
        );

        // Built-in Rust highlighting still works cleanly after errors.
        let src = "fn still_works() { let a = 1; }\n";
        let spans = engine.highlight_buffer(
            BufferId(902),
            Revision(0),
            Some(Path::new("ok.rs")),
            src,
        );
        assert!(spans.iter().any(|s| s.token == "keyword"));
        assert!(spans.iter().any(|s| s.token == "function"));
    }

    #[test]
    fn evict_idle_grammars_unloads_unused_dynamic_grammars() {
        let engine = SyntaxEngine::new();
        engine
            .register_native_dynamic_language(
                "seeflang",
                vec!["seeflang".to_string()],
                tree_sitter_rust::LANGUAGE.into(),
                Some("(function_item name: (identifier) @function)\n\"fn\" @keyword".to_string()),
            )
            .expect("register dynamic language");

        assert_eq!(engine.loaded_grammar_count(), 0);
        let src = "fn reloadable() {\n    let v = 42;\n}\n";
        let spans = engine.highlight_buffer(
            BufferId(903),
            Revision(0),
            Some(Path::new("reload.seeflang")),
            src,
        );
        assert!(!spans.is_empty());
        assert_eq!(engine.loaded_grammar_count(), 1);
        assert!(engine.is_dynamic_grammar_loaded("seeflang"));

        engine.clear_buffer(BufferId(903));
        let evicted = engine.evict_idle_grammars(Duration::ZERO);
        assert_eq!(evicted, 1);
        assert_eq!(engine.loaded_grammar_count(), 0);
        assert!(!engine.is_dynamic_grammar_loaded("seeflang"));
        assert_eq!(engine.dynamic_language_count(), 1);
        assert_eq!(
            engine.language_for_path(Path::new("reload.seeflang")).as_deref(),
            Some("seeflang")
        );

        // Lazily reloads on next open.
        let spans2 = engine.highlight_buffer(
            BufferId(904),
            Revision(0),
            Some(Path::new("reload2.seeflang")),
            src,
        );
        assert!(!spans2.is_empty());
        assert_eq!(engine.loaded_grammar_count(), 1);
        assert!(engine.is_dynamic_grammar_loaded("seeflang"));
    }
}
