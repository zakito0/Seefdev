# Seef IDE Phase A — Crash-Proof Engine & VS Code/JetBrains GUI Shell Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver Phase A of the Seef GUI & UX Blueprint: a crash-proof large-repo/large-file engine paired with a VS Code/JetBrains-grade workbench shell (36 px top bar, SVG icons, resizable left/right/bottom docks, recursive split panes, preview/permanent tabs, O(viewport) minimap, 6-view lazy Explorer with safe file ops, pure-Rust `gix` Source Control, and session persistence) while keeping all 165 `seef-e2e --tier 1` checks green.

**Architecture:** Extend UI-agnostic contracts in `seef-api`, implement large-file streaming in `seef-core`, AST outlines and minified-line guards in `seef-syntax`, strict depth=1 lazy Explorer + bounded streaming search + debounced watcher + safe OS trash ops + session storage in `seef-workspace`, and full local staging/commit in pure-Rust `seef-git`. Assemble the modular workbench UI under `crates/seef-ui/src/` (`icons`, `layout`, `tabs`, `minimap`, `explorer`, `git_panel`, `outline_panel`, `editor_view`, `workspace_view`) and wire factories in `seef-app` without violating hexagonal crate boundaries.

**Tech Stack:** Rust (edition 2024), `gpui 0.2.2`, `ropey 1.6`, `tree-sitter 0.24`, `ignore 0.4`, `grep-searcher 0.1`, `notify 7`, `gix 0.68` (pure Rust), `flume 0.11`, `rayon 1.10`, `tokio 1`, `tokio-util 0.7`, `trash 5`, `directories 6.0`.

**Spec:** [seef_ide_gui_ux_architecture_blueprint.md](../../../seef_ide_gui_ux_architecture_blueprint.md) and [ARCHITECTURE.md](../../../ARCHITECTURE.md) (Phase B — Pluggable Language Packs & Mason Registry, and Phase C — `crates/seef-dap` Debugging Stack will each receive dedicated follow-up plans after Phase A ships).

## Global Constraints

- **Strict UI Isolation (`ARCHITECTURE.md` §1.1):** Zero `gpui` types or dependencies outside `crates/seef-ui` and `crates/seef-app`.
- **Hexagonal Dependency Rule (`ARCHITECTURE.md` §1.2):** Peer feature crates (`seef-syntax`, `seef-workspace`, `seef-lsp`, `seef-term`, `seef-git`, `seef-plugins`, `seef-ui`) MUST NEVER import each other; only `seef-api` (plus `seef-core` for `seef-ui`) and wired solely in `seef-app`.
- **OS-Agnostic Core (`ARCHITECTURE.md` §7):** `crates/seef-core` must contain zero `cfg(windows)`, `cfg(unix)`, or `target_os` checks.
- **Pure-Rust Git (`ARCHITECTURE.md` §7):** `crates/seef-git` must use `gix` with `default-features = false` and zero `git2`, `libgit2-sys`, `openssl-sys`, `curl-sys`, `libssh2-sys`, or spawned `git.exe` child processes.
- **Zero Startup Background Processes (`ARCHITECTURE.md` §1.5):** Opening the app or a folder performs only depth=1 directory reading; zero background walkers, LSPs, PTYs, or Git processes spawn at startup.
- **Cross-Platform Shortcuts & Paths:** Zero hardcoded `"ctrl+s"`, `"cmd+s"`, `"ctrl-s"`, `"cmd-s"`, `~/.config/seef`, `/Users/`, or `C:\Users\` strings in production code; always use `Modifiers::PRIMARY` and `seef_api::platform::project_dirs()`.
- **Binary & E2E Guardrails:** `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, all 7 single-feature-disable `cargo check` builds, `minimal` release binary strictly `< 50 MiB` (`< 52_428_800` bytes), and `cargo run --manifest-path e2e/Cargo.toml -- --root . --tier 1` (**165/165**) must pass. Preserve all 58 existing unit test names.
- **Windows Toolchain Note:** Prepend `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"` in PowerShell commands when `cargo` is not on the default shell PATH.

## Review Focus

1. **Multi-byte UTF-8 boundary split inside `> 50 MB` chunked streaming files:** A 4-byte emoji or CJK character straddling a 64 KiB chunk boundary in `StreamingFileView` must never panic or corrupt surrounding lines; pinned in Task 2 (`streaming_file_view_handles_utf8_across_chunk_boundaries_and_rejects_edits`).
2. **Infinite symlink directory cycle during bounded background search/index:** A circular symlink (`a/loop -> a`) must terminate cleanly with visited-inode/canonical-path tracking instead of exhausting stack or RAM; pinned in Task 4 (`bounded_tree_and_search_break_symlink_cycles_and_respect_caps`).
3. **Rapid file-watcher event flood (`git checkout` / `npm install` burst):** 200+ rapid file modifications must coalesce within the 100 ms debounce window into bounded `WorkspaceBatchChanged` events without deadlocking or flooding subscribers; pinned in Task 4 (`debounced_watcher_coalesces_burst_into_batch_event`).
4. **Minified 100,000-character single-line file opened in Editor + SyntaxEngine:** Syntax highlighting and GPUI text shaping must cap at `max_line_highlight_chars` (`10_000`) and stay well within interactive latency without panicking; pinned in Task 3 (`minified_single_line_is_capped_and_panic_isolated`) and Task 8 (`editor_caps_minified_line_shaping_and_shows_large_file_banner`).
5. **Closing the last tab in a nested split leaf & unsaved dirty tab protection:** Closing the last tab in a non-root `PaneNode::Leaf` must collapse its parent `Split` without leaving dangling `PaneId`s, and attempting to close a dirty tab must open the non-blocking save modal instead of silently losing edits; pinned in Task 7 (`pane_tree_collapses_empty_leaf_and_dirty_tab_prompts_modal`).

---

## File Structure

| Crate / Path | Action | Responsibility |
| --- | --- | --- |
| `Cargo.toml` | Modify | Add workspace deps `trash = "5"`, `tokio-util = "0.7"`. |
| `crates/seef-api/src/events.rs` | Modify | Add `ToastLevel`, `CoreEvent::WorkspaceBatchChanged`, `CoreEvent::NotificationToast`. |
| `crates/seef-api/src/config.rs` | Modify | Add `auto_save_delay_ms`, `show_minimap`, `max_line_highlight_chars`, `max_indexed_files`, `max_tree_depth`, `show_hidden_files`, `show_ignored_files`. |
| `crates/seef-api/src/subsystems.rs` | Modify | Add `LargeFileTier`, `DocumentSymbol`, `SymbolKind`, `GitFileStatus`, `GitFileStatusKind`; extend `SyntaxProvider`, `WorkspaceProvider`, `GitProvider` with defaulted methods. |
| `crates/seef-api/src/session.rs` | Create | Serializable `WorkspaceSessionState`, `PaneLayoutSnapshot`, `DockLayoutState`. |
| `crates/seef-core/src/stream_buffer.rs` | Create | OS-agnostic `StreamingFileView` (chunked `File::seek` + sparse line index + `TextSnapshot`). |
| `crates/seef-core/src/buffer.rs` | Modify | Add `open_file_tiered`, `file_tier()`, `is_read_only()`, `CoreError::ReadOnlyBuffer`. |
| `crates/seef-syntax/src/outline.rs` | Create | Tree-sitter AST walker producing `Vec<DocumentSymbol>` for Rust, TS/TSX, Python, C. |
| `crates/seef-syntax/src/parser.rs` | Modify | Enforce `MAX_LINE_HIGHLIGHT_CHARS`, panic isolation (`catch_unwind`), implement `document_symbols`. |
| `crates/seef-workspace/src/tree.rs` | Modify | Add `read_dir_shallow` (depth=1), `compact_folder_chains`, `build_file_tree_bounded` with symlink cycle detection & depth/count caps. |
| `crates/seef-workspace/src/ops.rs` | Create | Safe workspace-scoped `rename_path`, `duplicate_path`, `trash_path`, `move_path`, `reveal_in_os`. |
| `crates/seef-workspace/src/search.rs` | Modify | Cancellable (`CancellationToken`) bounded-channel (`flume::bounded(256)`) streaming fuzzy find & ripgrep search. |
| `crates/seef-workspace/src/watcher.rs` | Modify | 100 ms debounced `WorkspaceBatchChanged` coalescer alongside existing watcher compatibility. |
| `crates/seef-workspace/src/session.rs` | Create | Per-workspace `WorkspaceSessionState` + recent workspaces persistence in `ProjectDirs` data dir. |
| `crates/seef-git/src/repo.rs` | Modify | Pure-Rust `gix` `file_statuses`, `head_file_text`, real index `stage_path`/`unstage_path`, `commit_staged`. |
| `crates/seef-ui/assets/icons/*.svg` + `src/icons.rs` | Create | Embedded vector SVG icon set + `SeefAssetSource` (`gpui::AssetSource`). |
| `crates/seef-ui/src/tabs/mod.rs` | Create | `PaneId`, `SplitAxis`, `PaneNode`, `TabItem`, `PaneGroup`, preview/permanent tabs, drag-and-drop split docking, tab context actions, dirty-close modal state. |
| `crates/seef-ui/src/layout/mod.rs` | Create | Resizable dock sash state (Left, Right, Bottom, Split ratios) + Zen Mode state. |
| `crates/seef-ui/src/minimap.rs` | Create | `O(viewport)` GPUI `canvas` minimap element with click-to-scroll. |
| `crates/seef-ui/src/editor_view.rs` | Modify | Large-file banner, minified-line shaping cap, inline diff mode, minimap integration, panic-isolated provider calls. |
| `crates/seef-ui/src/explorer/mod.rs` | Create | Strict depth=1 lazy Explorer state + 6 switchable views (Project Tree, Compact Folders, Open Editors, Changed Files, Outline, Flat/Package) + inline file ops + Git/diag propagation. |
| `crates/seef-ui/src/git_panel.rs` | Create | Source Control sidebar view (Staged/Changes, Stage/Unstage, inline diff trigger, Commit input). |
| `crates/seef-ui/src/outline_panel.rs` | Create | Right Sidebar Outline/Symbols & File Inspector panel (Phase 2 AI slot ready). |
| `crates/seef-ui/src/workspace_view.rs` | Modify | Full Workbench Shell: 36 px Top Bar, SVG Activity Bar, resizable docks, recursive split panes, Bottom Dock (`Terminal`/`Problems`/`Output`/`Debug Console`), streaming overlays, toasts, session restore. |
| `crates/seef-app/src/lib.rs` | Modify | Wire `SessionStore` & upgraded factories, register new commands, preserve zero startup processes. |

---

### Task 1: Extend `seef-api` Contracts, Events, Config & Session State

**Files:**
- Modify: `crates/seef-api/src/events.rs`
- Modify: `crates/seef-api/src/config.rs`
- Modify: `crates/seef-api/src/subsystems.rs`
- Create: `crates/seef-api/src/session.rs`
- Modify: `crates/seef-api/src/lib.rs`

**Interfaces:**
- Consumes: Existing `seef_api` IDs (`BufferId`, `Position`, `Revision`), `FileEntry`, `EventBus`, `Config`, `WorkspaceProvider`, `SyntaxProvider`, `GitProvider`.
- Produces:
  - `ToastLevel` (`Info`, `Warning`, `Error`), `CoreEvent::WorkspaceBatchChanged { paths: Vec<PathBuf> }`, `CoreEvent::NotificationToast { level: ToastLevel, message: String }`
  - `LargeFileTier` (`Full`, `LargeEditable`, `ReadOnlyStreaming`) with `LARGE_FILE_BYTES = 5 * 1024 * 1024`, `STREAMING_FILE_BYTES = 50 * 1024 * 1024`, `MAX_LINE_HIGHLIGHT_CHARS = 10_000`, `LargeFileTier::for_byte_len(len: u64) -> Self`
  - `SymbolKind` (`Function`, `Method`, `Struct`, `Enum`, `Trait`, `Class`, `Interface`, `Module`, `Constant`), `DocumentSymbol { name: String, kind: SymbolKind, range: Range<Position>, children: Vec<DocumentSymbol> }`
  - `SyntaxProvider::document_symbols(&self, id: BufferId, revision: Revision, path: Option<&Path>, text: &str) -> Vec<DocumentSymbol>` (default returns `Vec::new()`)
  - `WorkspaceProvider` defaulted methods: `list_dir(&self, rel_dir: &Path, include_hidden: bool, include_ignored: bool) -> anyhow::Result<Vec<FileEntry>>`, `rename_path(&self, from_rel: &Path, to_rel: &Path) -> anyhow::Result<PathBuf>`, `duplicate_path(&self, rel: &Path) -> anyhow::Result<PathBuf>`, `trash_path(&self, rel: &Path) -> anyhow::Result<()>`, `move_path(&self, from_rel: &Path, target_dir_rel: &Path) -> anyhow::Result<PathBuf>`, `reveal_in_os(&self, rel: &Path) -> anyhow::Result<()>`, `stream_fuzzy_find(&self, query: &str, limit: usize) -> (flume::Receiver<Vec<FileEntry>>, Arc<std::sync::atomic::AtomicBool>)`
  - `GitFileStatusKind` (`Added`, `Modified`, `Deleted`, `Untracked`, `Renamed`), `GitFileStatus { relative_path: PathBuf, staged: Option<GitFileStatusKind>, worktree: Option<GitFileStatusKind> }`, and `GitProvider` defaulted methods: `file_statuses(&self) -> anyhow::Result<Vec<GitFileStatus>>`, `head_file_text(&self, file_path: &Path) -> anyhow::Result<Option<String>>`, `commit_staged(&self, message: &str) -> anyhow::Result<String>`
  - `DockLayoutState`, `PaneLayoutSnapshot`, `WorkspaceSessionState` + `SessionStore` trait (`load_session(&self, root: &Path) -> WorkspaceSessionState`, `save_session(&self, root: &Path, state: &WorkspaceSessionState) -> anyhow::Result<()>`, `recent_workspaces(&self) -> Vec<PathBuf>`, `record_recent_workspace(&self, root: &Path) -> anyhow::Result<()>`)
  - `EditorConfig` additions: `show_minimap: bool` (`true`), `auto_save_delay_ms: Option<u64>` (`None`), `max_line_highlight_chars: usize` (`10_000`), `max_indexed_files: usize` (`250_000`), `max_tree_depth: usize` (`64`), `show_hidden_files: bool` (`false`), `show_ignored_files: bool` (`false`)

- [ ] **Step 1: Write failing unit test in `crates/seef-api/src/lib.rs`**

```rust
#[test]
fn phase_a_contracts_tiers_events_config_and_session_roundtrip() {
    assert_eq!(LargeFileTier::for_byte_len(1024), LargeFileTier::Full);
    assert_eq!(LargeFileTier::for_byte_len(LARGE_FILE_BYTES), LargeFileTier::LargeEditable);
    assert_eq!(LargeFileTier::for_byte_len(STREAMING_FILE_BYTES), LargeFileTier::ReadOnlyStreaming);

    let cfg = Config::default();
    assert!(cfg.editor.show_minimap);
    assert_eq!(cfg.editor.auto_save_delay_ms, None);
    assert_eq!(cfg.editor.max_line_highlight_chars, 10_000);
    assert_eq!(cfg.editor.max_indexed_files, 250_000);
    assert_eq!(cfg.editor.max_tree_depth, 64);

    let state = WorkspaceSessionState::default();
    let json = serde_json::to_string(&state).unwrap();
    let decoded: WorkspaceSessionState = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, state);

    let bus = FlumeEventBus::new();
    let rx = bus.subscribe();
    bus.publish(CoreEvent::WorkspaceBatchChanged { paths: vec![PathBuf::from("src/lib.rs")] });
    bus.publish(CoreEvent::NotificationToast { level: ToastLevel::Warning, message: "capped".into() });
    assert!(matches!(rx.recv().unwrap(), CoreEvent::WorkspaceBatchChanged { .. }));
    assert!(matches!(rx.recv().unwrap(), CoreEvent::NotificationToast { level: ToastLevel::Warning, .. }));
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-api phase_a_contracts`
Expected: FAIL with unresolved symbols (`LargeFileTier`, `WorkspaceSessionState`, `ToastLevel`).

- [ ] **Step 3: Implement the contract extensions in `crates/seef-api/src/{events,config,subsystems,session,lib}.rs`**

Add the types, constants, defaulted trait methods, and `SessionStore` trait listed in **Interfaces** above. Re-export all new types from `crates/seef-api/src/lib.rs`. Keep all existing `CoreEvent` variants, `Config` field defaults, and `FlumeEventBus` semantics unchanged.

- [ ] **Step 4: Run tests to verify pass**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-api`
Expected: PASS (6 passed, 0 failed).

- [ ] **Step 5: Commit**

```bash
git add crates/seef-api
git commit -m "feat(seef-api): add Phase A contracts for large files, lazy explorer, git status, symbols, and sessions"
```

---

### Task 2: Crash-Proof Large-File Tiers & Safe Read-Only Streaming Buffer (`seef-core`)

**Files:**
- Create: `crates/seef-core/src/stream_buffer.rs`
- Modify: `crates/seef-core/src/error.rs`
- Modify: `crates/seef-core/src/buffer.rs`
- Modify: `crates/seef-core/src/lib.rs`

**Interfaces:**
- Consumes: `seef_api::{LargeFileTier, LARGE_FILE_BYTES, STREAMING_FILE_BYTES, TextSnapshot, LineEnding, BufferId, Revision}`.
- Produces:
  - `CoreError::ReadOnlyBuffer`
  - `StreamingFileView::open_with_chunk_size(id: BufferId, path: PathBuf, chunk_bytes: usize) -> Result<Self, CoreError>` (default `64 * 1024` bytes; OS-agnostic `std::fs::File` + `Seek`, builds sparse newline byte-offset checkpoints without holding file text in heap, implements `TextSnapshot`, safely decodes UTF-8 across chunk boundaries via `from_utf8_lossy` / incomplete-sequence carryover)
  - `TextBuffer::open_file_tiered(id: BufferId, path: impl AsRef<Path>, default_line_ending: LineEnding) -> Result<Self, CoreError>`
  - `TextBuffer::open_file_with_thresholds(id: BufferId, path: impl AsRef<Path>, default_line_ending: LineEnding, large_threshold: u64, streaming_threshold: u64) -> Result<Self, CoreError>`
  - `TextBuffer::file_tier(&self) -> LargeFileTier`, `TextBuffer::is_read_only(&self) -> bool`, `TextBuffer::line_without_ending_tiered(&self, line_idx: usize) -> Option<String>`, `TextBuffer::total_lines_tiered(&self) -> usize`

- [ ] **Step 1: Write failing tests in `crates/seef-core/src/lib.rs` (including Review Focus #1)**

```rust
#[test]
fn streaming_file_view_handles_utf8_across_chunk_boundaries_and_rejects_edits() {
    let dir = std::env::temp_dir().join(format!("seef_core_stream_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("big.log");

    // Craft content where 4-byte emoji crosses a 64-byte chunk boundary
    let mut content = String::new();
    for i in 0..40 {
        content.push_str(&format!("line-{i:02}-🦀-payload-0123456789abcdef-🚀\n"));
    }
    std::fs::write(&file, content.as_bytes()).unwrap();

    let view = StreamingFileView::open_with_chunk_size(BufferId(50), file.clone(), 64).unwrap();
    assert_eq!(view.len_lines(), 41); // 40 lines + trailing empty line
    assert!(view.line_str(0).unwrap().contains("line-00-🦀"));
    assert!(view.line_str(39).unwrap().contains("line-39-🦀"));

    // Open through tiered API with small test thresholds
    let mut buf = TextBuffer::open_file_with_thresholds(BufferId(51), &file, LineEnding::Lf, 100, 500).unwrap();
    assert_eq!(buf.file_tier(), LargeFileTier::ReadOnlyStreaming);
    assert!(buf.is_read_only());
    assert!(matches!(buf.insert_text("x"), Err(CoreError::ReadOnlyBuffer)));
    assert_eq!(buf.total_lines_tiered(), 41);
    assert!(buf.line_without_ending_tiered(15).unwrap().contains("line-15-🦀"));

    let _ = std::fs::remove_dir_all(&dir);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-core streaming_file_view`
Expected: FAIL with `StreamingFileView` / `open_file_with_thresholds` not found.

- [ ] **Step 3: Implement `StreamingFileView` in `crates/seef-core/src/stream_buffer.rs` and tiered opening in `crates/seef-core/src/buffer.rs`**

In `stream_buffer.rs`, index line start offsets in chunks of `chunk_bytes` (keeping only checkpoint byte offsets every `K` lines, e.g., every 64 lines, so a 4 GB file needs `< 4 MB` of offset checkpoints). When reading `line_str(idx)`, seek to the nearest checkpoint, scan forward to `idx`, read until `\n` (capped cleanly), and decode UTF-8 safely without splitting multi-byte scalars. In `buffer.rs`, reject `insert_text`, `insert_newline`, `backspace`, `delete_forward`, `apply_edits` with `Err(CoreError::ReadOnlyBuffer)` when `self.is_read_only()`. Ensure zero `cfg(windows)` / `cfg(unix)` anywhere in `seef-core`.

- [ ] **Step 4: Run tests to verify pass**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-core`
Expected: PASS (15 passed, 0 failed).

- [ ] **Step 5: Commit**

```bash
git add crates/seef-core
git commit -m "feat(seef-core): add tiered large-file opening and OS-agnostic read-only streaming view"
```

---

### Task 3: AST Outline Symbols & Minified-Line Circuit Breaker (`seef-syntax`)

**Files:**
- Create: `crates/seef-syntax/src/outline.rs`
- Modify: `crates/seef-syntax/src/parser.rs`
- Modify: `crates/seef-syntax/src/lib.rs`

**Interfaces:**
- Consumes: `seef_api::{DocumentSymbol, SymbolKind, HighlightSpan, SyntaxProvider, MAX_LINE_HIGHLIGHT_CHARS}`.
- Produces:
  - `extract_document_symbols(lang: LanguageId, tree: &tree_sitter::Tree, source: &str) -> Vec<DocumentSymbol>`
  - `SyntaxEngine::highlight_buffer(...)` and `SyntaxEngine::document_symbols(...)` with `MAX_LINE_HIGHLIGHT_CHARS` (10,000-byte per-line cap) and `std::panic::catch_unwind` isolation.

- [ ] **Step 1: Write failing tests in `crates/seef-syntax/src/lib.rs` (including Review Focus #4)**

```rust
#[test]
fn document_symbols_extracts_nested_outline_for_rust_ts_python_and_c() {
    let engine = SyntaxEngine::new();
    let rs = "pub struct Engine { x: i32 }\nimpl Engine {\n    pub fn run(&self) {}\n}\nfn helper() {}\n";
    let syms = engine.document_symbols(BufferId(300), Revision(0), Some(Path::new("lib.rs")), rs);
    assert!(syms.iter().any(|s| s.name == "Engine" && s.kind == SymbolKind::Struct));
    assert!(syms.iter().any(|s| s.name == "helper" && s.kind == SymbolKind::Function));

    let py = "class Worker:\n    def execute(self):\n        pass\ndef top():\n    pass\n";
    let py_syms = engine.document_symbols(BufferId(301), Revision(0), Some(Path::new("w.py")), py);
    assert!(py_syms.iter().any(|s| s.name == "Worker" && s.kind == SymbolKind::Class && s.children.iter().any(|c| c.name == "execute")));
}

#[test]
fn minified_single_line_is_capped_and_panic_isolated() {
    let engine = SyntaxEngine::new();
    let minified = format!("const a = \"{}\"; function endFn() {{}}", "x".repeat(120_000));
    let spans = engine.highlight_buffer(BufferId(302), Revision(0), Some(Path::new("bundle.ts")), &minified);
    assert!(spans.iter().all(|s| s.range.end <= seef_api::MAX_LINE_HIGHLIGHT_CHARS));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-syntax document_symbols`
Expected: FAIL (returns empty `Vec` from default trait impl; minified line not capped).

- [ ] **Step 3: Implement `crates/seef-syntax/src/outline.rs` and update `crates/seef-syntax/src/parser.rs`**

Walk Tree-sitter AST nodes recursively for Rust (`struct_item`, `enum_item`, `trait_item`, `impl_item`, `function_item`, `mod_item`), TypeScript/TSX (`function_declaration`, `class_declaration`, `interface_declaration`, `method_definition`), Python (`class_definition`, `function_definition`), and C (`function_definition`, `struct_specifier`, `enum_specifier`), populating nested `children`. In `parser.rs`, skip/truncate highlighting spans past `MAX_LINE_HIGHLIGHT_CHARS` on any single line and wrap Tree-sitter parsing/querying inside `std::panic::catch_unwind(AssertUnwindSafe(...))`.

- [ ] **Step 4: Run tests to verify pass**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-syntax`
Expected: PASS (7 passed, 0 failed).

- [ ] **Step 5: Commit**

```bash
git add crates/seef-syntax
git commit -m "feat(seef-syntax): add AST outline symbols, minified-line highlight cap, and panic isolation"
```

---

### Task 4: Strict Lazy Depth=1 Explorer, Symlink/Cap Safeguards, Safe File Ops, Debounced Watcher & Sessions (`seef-workspace`)

**Files:**
- Modify: `Cargo.toml` (add `trash = "5"`, `tokio-util = "0.7"`)
- Modify: `crates/seef-workspace/Cargo.toml`
- Modify: `crates/seef-workspace/src/tree.rs`
- Create: `crates/seef-workspace/src/ops.rs`
- Modify: `crates/seef-workspace/src/search.rs`
- Modify: `crates/seef-workspace/src/watcher.rs`
- Create: `crates/seef-workspace/src/session.rs`
- Modify: `crates/seef-workspace/src/lib.rs`

**Interfaces:**
- Consumes: `seef_api::{WorkspaceProvider, FileEntry, SearchMatch, CoreEvent, EventBus, WorkspaceSessionState, SessionStore, platform}`.
- Produces:
  - `tree::read_dir_shallow(root: &Path, rel_dir: &Path, include_hidden: bool, include_ignored: bool) -> anyhow::Result<Vec<FileEntry>>` (strict depth=1, folders-first)
  - `tree::compact_folder_display(rel_dir: &Path, list_children: impl Fn(&Path) -> Vec<FileEntry>) -> (PathBuf, String)`
  - `tree::build_file_tree_bounded(root: &Path, max_depth: usize, max_entries: usize) -> anyhow::Result<Vec<FileEntry>>` (tracks visited canonical paths / `(dev, ino)` to break symlink cycles)
  - `ops::{rename_in_workspace, duplicate_in_workspace, trash_in_workspace, move_in_workspace, reveal_in_os}` (all reject `..` / out-of-root traversal)
  - `search::stream_fuzzy_find_cancellable(root: PathBuf, query: String, limit: usize, max_depth: usize, max_files: usize) -> (flume::Receiver<Vec<FileEntry>>, Arc<AtomicBool>)` (bounded `flume::bounded(256)` channel + cancellation token)
  - `watcher::WorkspaceWatcher::watch_debounced(root: &Path, event_bus: Arc<dyn EventBus>, debounce: Duration) -> anyhow::Result<Self>`
  - `session::DiskSessionStore` implementing `seef_api::SessionStore` stored under `seef_api::platform::data_local_dir()`
  - `WorkspaceManager` implementing all new `WorkspaceProvider` methods (`list_dir`, `rename_path`, `duplicate_path`, `trash_path`, `move_path`, `reveal_in_os`, `stream_fuzzy_find`).

- [ ] **Step 1: Write failing tests in `crates/seef-workspace/src/lib.rs` (including Review Focus #2 & #3)**

```rust
#[test]
fn shallow_dir_reads_only_depth_one_and_supports_rename_duplicate_move_trash() {
    let dir = tempfile_dir("shallow_ops");
    std::fs::create_dir_all(dir.join("a/b/c")).unwrap();
    std::fs::write(dir.join("a/b/c/deep.rs"), "").unwrap();
    std::fs::write(dir.join("root.txt"), "hello").unwrap();

    let mgr = WorkspaceManager::new(dir.clone());
    let top = mgr.list_dir(Path::new(""), false, false).unwrap();
    assert_eq!(top.len(), 2); // only "a" and "root.txt" — never walks a/b/c!
    assert!(top[0].is_dir && top[0].relative_path == Path::new("a"));

    let dup = mgr.duplicate_path(Path::new("root.txt")).unwrap();
    assert!(dup.is_file());
    let renamed = mgr.rename_path(Path::new("root.txt"), Path::new("renamed.txt")).unwrap();
    assert!(renamed.is_file() && !dir.join("root.txt").exists());
    let moved = mgr.move_path(Path::new("renamed.txt"), Path::new("a")).unwrap();
    assert_eq!(moved, dir.join("a/renamed.txt"));
    assert!(mgr.rename_path(Path::new("a/renamed.txt"), Path::new("../escape.txt")).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bounded_tree_and_search_break_symlink_cycles_and_respect_caps() {
    let dir = tempfile_dir("symlink_cap");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/file.rs"), "needle").unwrap();
    #[cfg(unix)]
    let _ = std::os::unix::fs::symlink(dir.join("sub"), dir.join("sub/loop"));
    #[cfg(windows)]
    let _ = std::os::windows::fs::symlink_dir(dir.join("sub"), dir.join("sub/loop"));

    let entries = build_file_tree_bounded(&dir, 8, 50).unwrap();
    assert!(entries.len() <= 50);

    let mgr = WorkspaceManager::new(dir.clone());
    let (rx, cancel) = mgr.stream_fuzzy_find("file", 10);
    let mut found = Vec::new();
    while let Ok(batch) = rx.recv_timeout(Duration::from_secs(2)) {
        found.extend(batch);
    }
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(found.iter().any(|e| e.relative_path.ends_with("file.rs")));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn debounced_watcher_coalesces_burst_into_batch_event() {
    let dir = tempfile_dir("debounce");
    let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
    let rx = bus.subscribe();
    let _w = WorkspaceWatcher::watch_debounced(&dir, Arc::clone(&bus), Duration::from_millis(100)).unwrap();

    for i in 0..50 {
        std::fs::write(dir.join(format!("f_{i}.txt")), "x").unwrap();
    }
    let mut batch_events = 0usize;
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline {
        if let Ok(CoreEvent::WorkspaceBatchChanged { paths }) = rx.recv_timeout(Duration::from_millis(150)) {
            assert!(!paths.is_empty());
            batch_events += 1;
        }
    }
    assert!((1..=5).contains(&batch_events), "expected coalesced batches, got {batch_events}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disk_session_store_persists_recent_workspaces_and_layout() {
    let dir = tempfile_dir("session_store");
    let store = DiskSessionStore::with_base_dir(dir.clone());
    let ws = dir.join("my_project");
    std::fs::create_dir_all(&ws).unwrap();

    let mut state = WorkspaceSessionState::default();
    state.dock.left_width = 310.0;
    store.save_session(&ws, &state).unwrap();
    store.record_recent_workspace(&ws).unwrap();

    let loaded = store.load_session(&ws);
    assert!((loaded.dock.left_width - 310.0).abs() < f32::EPSILON);
    assert_eq!(store.recent_workspaces(), vec![ws]);

    let _ = std::fs::remove_dir_all(&dir);
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-workspace shallow_dir`
Expected: FAIL with missing symbols.

- [ ] **Step 3: Implement `tree.rs`, `ops.rs`, `search.rs`, `watcher.rs`, `session.rs`, and wire `WorkspaceManager`**

Keep existing `WorkspaceWatcher::watch` emitting `WorkspaceFileChanged` so existing `file_watcher_emits_workspace_file_changed_events` stays 100% green, and add `watch_debounced` using a background coalescing thread (`100 ms` flush window) publishing `CoreEvent::WorkspaceBatchChanged`. In `ops.rs`, use `trash::delete(&full_path)` for `trash_in_workspace` and `configure_silent_command` (`explorer.exe /select,<path>` on Windows, `open -R` on macOS, `xdg-open <parent>` on Linux) for `reveal_in_os`. Use `tokio_util::sync::CancellationToken` synced with the returned `Arc<AtomicBool>` in `stream_fuzzy_find_cancellable`.

- [ ] **Step 4: Run tests to verify pass**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-workspace`
Expected: PASS (14 passed, 0 failed).

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml crates/seef-workspace
git commit -m "feat(seef-workspace): add depth-1 lazy tree, symlink caps, safe file ops, debounced watcher, and sessions"
```

---

### Task 5: Full Pure-Rust Local Source Control (`seef-git`)

**Files:**
- Modify: `crates/seef-git/src/repo.rs`
- Modify: `crates/seef-git/src/lib.rs`

**Interfaces:**
- Consumes: `seef_api::{GitProvider, GitStatusSummary, GitFileStatus, GitFileStatusKind, GutterDiff, CoreEvent, EventBus}`.
- Produces:
  - `GitService` implementing `file_statuses(&self)`, `head_file_text(&self, file_path)`, real pure-Rust index `stage_path(&self, file_path)` / `unstage_path(&self, file_path)`, and `commit_staged(&self, message: &str) -> anyhow::Result<String>` (returns short commit hex OID; rejects empty/whitespace commit messages).

- [ ] **Step 1: Write failing test in `crates/seef-git/src/lib.rs`**

```rust
#[test]
fn pure_rust_file_statuses_stage_unstage_and_commit_roundtrip() {
    let dir = temp_git_dir();
    let _repo = gix::init(&dir).expect("init gix repo");
    let f1 = dir.join("alpha.rs");
    std::fs::write(&f1, "fn a() {}\n").unwrap();

    let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
    let git = GitService::discover(&dir, Arc::clone(&bus)).unwrap();

    assert!(git.commit_staged("   ").is_err(), "empty commit message must fail");
    let st0 = git.file_statuses().unwrap();
    assert!(st0.iter().any(|s| s.relative_path == Path::new("alpha.rs") && s.worktree == Some(GitFileStatusKind::Untracked)));

    git.stage_path(&f1).unwrap();
    let st1 = git.file_statuses().unwrap();
    assert!(st1.iter().any(|s| s.relative_path == Path::new("alpha.rs") && s.staged == Some(GitFileStatusKind::Added)));

    let oid = git.commit_staged("feat: add alpha").unwrap();
    assert!(!oid.is_empty());
    assert_eq!(git.head_file_text(&f1).unwrap().as_deref(), Some("fn a() {}\n"));

    std::fs::write(&f1, "fn a() { let x = 1; }\n").unwrap();
    let st2 = git.file_statuses().unwrap();
    assert!(st2.iter().any(|s| s.relative_path == Path::new("alpha.rs") && s.worktree == Some(GitFileStatusKind::Modified)));

    let _ = std::fs::remove_dir_all(&dir);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-git pure_rust_file_statuses`
Expected: FAIL (`file_statuses` returns empty / `commit_staged` returns unsupported error).

- [ ] **Step 3: Implement pure-Rust `gix` staging, unstaging, file statuses, and commit in `crates/seef-git/src/repo.rs`**

Keep `gix::open::Options::isolated()` everywhere so zero `git.exe` processes spawn. Maintain pure-Rust index updates using `gix::index::File` (write blob object with `repo.write_blob`, insert/update/remove index entry sorted by path, write index file back to `.git/index`), build hierarchical `gix::objs::Tree` from index entries for `commit_staged`, resolve author/committer from repo-local config or fallback `("Seef User", "seef@local")`, and commit onto `HEAD` (handling both initial unborn HEAD and parented commits).

- [ ] **Step 4: Run tests to verify pass**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-git`
Expected: PASS (4 passed, 0 failed).

- [ ] **Step 5: Commit**

```bash
git add crates/seef-git
git commit -m "feat(seef-git): implement pure-Rust file statuses, index stage/unstage, and local commit"
```

---

### Task 6: Embedded Vector SVG Icon Pipeline & GPUI `AssetSource` (`seef-ui`)

**Files:**
- Create: `crates/seef-ui/assets/icons/` (clean minimal 16x16 `currentColor` SVGs: `explorer.svg`, `search.svg`, `git.svg`, `debug.svg`, `extensions.svg`, `terminal.svg`, `folder.svg`, `folder-open.svg`, `file.svg`, `file-code.svg`, `chevron-right.svg`, `chevron-down.svg`, `plus.svg`, `new-folder.svg`, `close.svg`, `split.svg`, `zen.svg`, `panel-left.svg`, `panel-bottom.svg`, `panel-right.svg`, `refresh.svg`, `collapse-all.svg`, `warning.svg`, `error.svg`, `check.svg`, `git-branch.svg`, `trash.svg`)
- Create: `crates/seef-ui/src/icons.rs`
- Modify: `crates/seef-ui/src/lib.rs`

**Interfaces:**
- Consumes: `gpui::{AssetSource, SharedString, svg, Svg, Rgba, px}`.
- Produces:
  - `IconName` enum covering all 27 bundled SVG icons with `pub fn path(self) -> &'static str`
  - `SeefAssetSource` implementing `gpui::AssetSource` via compile-time `include_bytes!`
  - `render_icon(icon: IconName, size_px: f32, color: gpui::Rgba) -> gpui::Svg`
  - `Application::new().with_assets(SeefAssetSource)` wired in `launch_gui`

- [ ] **Step 1: Write failing unit test in `crates/seef-ui/src/lib.rs`**

```rust
#[test]
fn test_embedded_svg_asset_source_loads_all_icons() {
    use gpui::AssetSource;
    let source = crate::icons::SeefAssetSource;
    for icon in crate::icons::IconName::all() {
        let bytes = source.load(icon.path()).unwrap().expect("embedded icon bytes");
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.contains("<svg"), "invalid SVG for {:?}", icon);
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-ui test_embedded_svg_asset_source`
Expected: FAIL (`crate::icons` module does not exist).

- [ ] **Step 3: Add the 27 minimal `<svg viewBox="0 0 16 16">` files and implement `crates/seef-ui/src/icons.rs` + wire `SeefAssetSource` in `crates/seef-ui/src/lib.rs`**

Use clean monochrome strokes/fills so `gpui::svg().text_color(color)` tints icons dynamically for both `seef-dark` and `seef-light` themes.

- [ ] **Step 4: Run tests to verify pass**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-ui test_embedded_svg_asset_source`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/seef-ui/assets crates/seef-ui/src/icons.rs crates/seef-ui/src/lib.rs
git commit -m "feat(seef-ui): bundle vector SVG icon set and GPUI AssetSource"
```

---

### Task 7: Recursive `PaneNode` Split Tree, Preview/Permanent Tabs, Drag-Docking & Dirty Save Modal (`seef-ui`)

**Files:**
- Create: `crates/seef-ui/src/tabs/mod.rs`
- Modify: `crates/seef-ui/src/lib.rs`

**Interfaces:**
- Consumes: `crate::editor_view::EditorView`, `gpui::{Entity, App}`.
- Produces:
  - `PaneId(pub u64)`, `SplitAxis` (`Horizontal`, `Vertical`), `DropZone` (`Center`, `Left`, `Right`, `Top`, `Bottom`)
  - `TabItem { pub editor: Entity<EditorView>, pub is_preview: bool, pub is_pinned: bool }`
  - `PaneLeaf { pub id: PaneId, pub tabs: Vec<TabItem>, pub active_tab: usize }`
  - `PaneNode` (`Leaf(PaneId)` | `Split { axis: SplitAxis, ratios: Vec<f32>, children: Vec<PaneNode> }`)
  - `PendingClosePrompt { pub pane_id: PaneId, pub tab_index: usize, pub label: String }`
  - `TabContextAction` (`Close`, `CloseOthers`, `CloseToRight`, `CloseSaved`, `TogglePin`, `CopyPath`, `CopyRelativePath`)
  - `PaneTree` state manager: `open_in_pane(pane_id, editor, as_preview)`, `promote_preview(pane_id, tab_idx)`, `split_pane(pane_id, axis, new_editor) -> PaneId`, `dock_tab_to_zone(src_pane, src_idx, dst_pane, zone)`, `close_tab(pane_id, idx, force, cx) -> Option<PendingClosePrompt>`, `apply_tab_context_action(...)`, `collapse_empty_leaves()`, `leaf_ids()`, `to_layout_snapshot(cx) -> seef_api::PaneLayoutSnapshot`.

- [ ] **Step 1: Write failing tests in `crates/seef-ui/src/lib.rs` (including Review Focus #5)**

```rust
#[gpui::test]
fn pane_tree_collapses_empty_leaf_and_dirty_tab_prompts_modal(cx: &mut TestAppContext) {
    let (bus, commands, config, theme) = test_harness();
    let (view, visual_cx) = cx.add_window_view(|window, cx| {
        let b1 = TextBuffer::from_str(BufferId(1), "one", LineEnding::Lf);
        EditorView::new(b1, config.clone(), theme.clone(), Arc::clone(&bus), Arc::clone(&commands), window, cx)
    });

    visual_cx.update(|window, cx| {
        let mut tree = crate::tabs::PaneTree::new_single(view.clone());
        let root_pane = tree.active_pane();

        // Preview tab replaced by next preview tab, promoted on edit
        let preview_a = cx.new(|cx| EditorView::new(TextBuffer::from_str(BufferId(2), "a", LineEnding::Lf), config.clone(), theme.clone(), Arc::clone(&bus), Arc::clone(&commands), window, cx));
        let preview_b = cx.new(|cx| EditorView::new(TextBuffer::from_str(BufferId(3), "b", LineEnding::Lf), config.clone(), theme.clone(), Arc::clone(&bus), Arc::clone(&commands), window, cx));
        tree.open_in_pane(root_pane, preview_a, true);
        assert_eq!(tree.leaf(root_pane).unwrap().tabs.len(), 2);
        tree.open_in_pane(root_pane, preview_b.clone(), true);
        assert_eq!(tree.leaf(root_pane).unwrap().tabs.len(), 2); // replaced preview_a!

        // Split pane vertically via dock_tab_to_zone and verify auto-collapse when closed
        let new_pane = tree.split_pane(root_pane, crate::tabs::SplitAxis::Horizontal, preview_b.clone());
        assert_eq!(tree.leaf_ids().len(), 2);

        // Dirty tab close returns PendingClosePrompt instead of closing
        preview_b.update(cx, |ed, cx| ed.handle_action(EditorAction::InsertText("!".into()), cx));
        let prompt = tree.close_tab(new_pane, 0, false, cx);
        assert!(prompt.is_some());
        assert_eq!(tree.leaf_ids().len(), 2);

        // Force-closing collapses the empty non-root leaf back to 1 pane
        assert!(tree.close_tab(new_pane, 0, true, cx).is_none());
        assert_eq!(tree.leaf_ids().len(), 1);
    });
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-ui pane_tree_collapses`
Expected: FAIL (`crate::tabs` does not exist).

- [ ] **Step 3: Implement `crates/seef-ui/src/tabs/mod.rs`**

Implement the `PaneNode` enum and `PaneTree` methods listed in **Interfaces**. Ensure `collapse_empty_leaves` recursively removes any empty non-root `Leaf` and unwraps single-child `Split` nodes so `PaneNode` stays normalized.

- [ ] **Step 4: Run tests to verify pass**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-ui pane_tree_collapses`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/seef-ui/src/tabs crates/seef-ui/src/lib.rs
git commit -m "feat(seef-ui): add recursive PaneNode split tree, preview tabs, and dirty-close modal state"
```

---

### Task 8: Editor Upgrades — `O(viewport)` Canvas Minimap, Large-File Banner, Minified-Line Shaping Cap & Inline Diff View (`seef-ui`)

**Files:**
- Create: `crates/seef-ui/src/minimap.rs`
- Modify: `crates/seef-ui/src/editor_view.rs`
- Modify: `crates/seef-ui/src/lib.rs`

**Interfaces:**
- Consumes: `seef_api::{LargeFileTier, ToastLevel, CoreEvent, GutterDiff}`, `seef_core::TextBuffer`, `gpui::{canvas, Bounds, Pixels, fill}`.
- Produces:
  - `minimap::render_minimap(lines: Vec<String>, total_lines: usize, visible_start: usize, visible_count: usize, theme: &Theme, on_jump: impl Fn(usize, &mut Window, &mut App) + 'static) -> impl IntoElement`
  - `EditorView::set_inline_diff_base(&mut self, head_text: Option<String>, cx: &mut Context<Self>)`
  - `EditorView::file_tier(&self) -> LargeFileTier`
  - `EditorView::truncated_line_display(line: &str, max_chars: usize) -> (String, usize)` (caps shaped text at `max_chars` and returns count of omitted characters)
  - Panic-isolated syntax/LSP/Git calls publishing `CoreEvent::NotificationToast` on panic.

- [ ] **Step 1: Write failing test in `crates/seef-ui/src/lib.rs` (including Review Focus #4)**

```rust
#[gpui::test]
fn editor_caps_minified_line_shaping_and_shows_large_file_banner(cx: &mut TestAppContext) {
    let long_line = "a".repeat(25_000);
    let (display, omitted) = EditorView::truncated_line_display(&long_line, 10_000);
    assert_eq!(display.chars().count(), 10_000);
    assert_eq!(omitted, 15_000);

    let dir = std::env::temp_dir().join(format!("seef_ui_big_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("huge.log");
    std::fs::write(&file, "line 0\nline 1\n".repeat(100)).unwrap();

    let (bus, commands, config, theme) = test_harness();
    let buf = TextBuffer::open_file_with_thresholds(BufferId(700), &file, LineEnding::Lf, 100, 500).unwrap();
    let (view, visual_cx) = cx.add_window_view(|window, cx| {
        EditorView::new(buf, config, theme, bus, commands, window, cx)
    });

    view.update(visual_cx, |ed, cx| {
        assert_eq!(ed.file_tier(), seef_api::LargeFileTier::ReadOnlyStreaming);
        ed.handle_action(EditorAction::InsertText("blocked".into()), cx);
        assert!(ed.status_message().contains("Read-only"));
    });

    let _ = std::fs::remove_dir_all(&dir);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-ui editor_caps_minified`
Expected: FAIL (`truncated_line_display` and `file_tier` do not exist).

- [ ] **Step 3: Implement `crates/seef-ui/src/minimap.rs` and upgrade `crates/seef-ui/src/editor_view.rs`**

In `minimap.rs`, paint a compact 64 px right-hand density strip using `gpui::canvas` drawing horizontal micro-bars only for the sampled viewport window + semi-transparent viewport slider box (`O(viewport)` draw calls). In `editor_view.rs`, render the minimap when `config.editor.show_minimap && buffer.file_tier() == LargeFileTier::Full`, show a subtle top banner for `LargeEditable` / `ReadOnlyStreaming`, skip Tree-sitter/LSP/Git for non-`Full` tiers, render inline removed/added lines when `inline_diff_base` is active, cap line shaping at `config.editor.max_line_highlight_chars`, and guard external provider calls with `std::panic::catch_unwind`.

- [ ] **Step 4: Run tests to verify pass**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-ui editor_caps_minified`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/seef-ui/src/minimap.rs crates/seef-ui/src/editor_view.rs crates/seef-ui/src/lib.rs
git commit -m "feat(seef-ui): add O(viewport) canvas minimap, large-file banner, minified-line cap, and inline diff"
```

---

### Task 9: Multi-View Lazy Explorer, Source Control Sidebar & Right Outline Sidebar (`seef-ui`)

**Files:**
- Create: `crates/seef-ui/src/explorer/mod.rs`
- Create: `crates/seef-ui/src/git_panel.rs`
- Create: `crates/seef-ui/src/outline_panel.rs`
- Modify: `crates/seef-ui/src/lib.rs`

**Interfaces:**
- Consumes: `seef_api::{WorkspaceProvider, GitProvider, GitFileStatus, GitFileStatusKind, SyntaxProvider, DocumentSymbol, DiagnosticSeverity}`, `crate::icons::{IconName, render_icon}`.
- Produces:
  - `ExplorerViewMode` (`ProjectTree`, `CompactFolders`, `ChangedFiles`, `Outline`, `FlatPackage`) + `show_open_editors: bool`, `show_hidden: bool`, `show_ignored: bool`
  - `ExplorerRow { pub path: PathBuf, pub relative_path: PathBuf, pub display_label: String, pub is_dir: bool, pub is_expanded: bool, pub depth: usize, pub git_badge: Option<GitFileStatusKind>, pub has_error: bool, pub has_warning: bool }`
  - `ExplorerState`: strict depth=1 lazy expansion cache (`dir_children: HashMap<PathBuf, Vec<FileEntry>>`, `expanded_dirs: HashSet<PathBuf>`), `load_root(ws)`, `toggle_expand(ws, rel_dir)`, `set_view_mode(mode)`, `loaded_dir_count() -> usize`, `compute_rows(ws, git_statuses, diag_paths) -> Vec<ExplorerRow>` (handling Project Tree, Compact Folders collapsing single-child chains, Changed Files, Flat/Package View, and parent-folder error/warning & Git badge propagation).
  - `ExplorerContextAction` (`NewFile`, `NewFolder`, `Rename`, `Duplicate`, `DeleteToTrash`, `RevealInOs`)
  - `GitPanelState` (`commit_message: String`, `statuses: Vec<GitFileStatus>`, `refresh(git)`, `stage(git, path)`, `unstage(git, path)`, `commit(git) -> anyhow::Result<String>`)
  - `OutlinePanelState` (`symbols: Vec<DocumentSymbol>`, `refresh(syntax, buffer)`)

- [ ] **Step 1: Write failing test in `crates/seef-ui/src/lib.rs`**

```rust
#[test]
fn explorer_lazy_expansion_compact_folders_and_error_propagation() {
    let dir = std::env::temp_dir().join(format!("seef_ui_exp_modes_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src/main/java")).unwrap();
    std::fs::write(dir.join("src/main/java/App.java"), "").unwrap();

    let ws = FsStubWorkspace { root: dir.clone() };
    let mut state = crate::explorer::ExplorerState::new();
    state.load_root(&ws);
    assert_eq!(state.loaded_dir_count(), 1); // only root loaded on open!

    // Compact folders collapses src -> main -> java into one row
    state.set_view_mode(crate::explorer::ExplorerViewMode::CompactFolders);
    let compact_rows = state.compute_rows(&ws, &[], &[(dir.join("src/main/java/App.java"), true, false)]);
    assert!(compact_rows.iter().any(|r| r.display_label == "src/main/java" && r.has_error));

    let _ = std::fs::remove_dir_all(&dir);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-ui explorer_lazy_expansion`
Expected: FAIL (`crate::explorer` does not exist).

- [ ] **Step 3: Implement `crates/seef-ui/src/explorer/mod.rs`, `crates/seef-ui/src/git_panel.rs`, and `crates/seef-ui/src/outline_panel.rs`**

Ensure `ExplorerState::load_root` calls ONLY `ws.list_dir(Path::new(""), show_hidden, show_ignored)` (depth=1!). Implement all 5 tree/list view modes + Open Editors collapsible header section, error/warning dot bubbling up ancestor paths, Git status badge propagation, and clean rendering helpers using `uniform_list` and `render_icon`. Implement `FsStubWorkspace::list_dir` in tests.

- [ ] **Step 4: Run tests to verify pass**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-ui explorer_lazy_expansion`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/seef-ui/src/explorer crates/seef-ui/src/git_panel.rs crates/seef-ui/src/outline_panel.rs crates/seef-ui/src/lib.rs
git commit -m "feat(seef-ui): add multi-view lazy Explorer, Source Control panel, and Outline panel"
```

---

### Task 10: Complete Workbench Shell Assembly, Resizable Docks, Zen Mode, Session Restore & `seef-app` Wiring

**Files:**
- Create: `crates/seef-ui/src/layout/mod.rs`
- Modify: `crates/seef-ui/src/input.rs`
- Modify: `crates/seef-ui/src/workspace_view.rs`
- Modify: `crates/seef-ui/src/lib.rs`
- Modify: `crates/seef-app/src/lib.rs`

**Interfaces:**
- Consumes: `crate::icons`, `crate::tabs::PaneTree`, `crate::explorer::ExplorerState`, `crate::git_panel::GitPanelState`, `crate::outline_panel::OutlinePanelState`, `crate::minimap`, `seef_api::{SessionStore, WorkspaceSessionState, CoreEvent}`.
- Produces:
  - `layout::{DockState, SashTarget, BottomDockTab, LeftSidebarTab, RightSidebarTab}` with clamped sash resize (`left: 160..520 px`, `right: 180..480 px`, `bottom: 120..520 px`, plus maximize toggle) and `zen_mode: bool`.
  - `UiLaunchConfig.session_store: Option<Arc<dyn seef_api::SessionStore>>`
  - Full `WorkspaceView` rendering:
    - **36 px Workbench Top Bar** (File/Edit/View dropdowns, Workspace & Recent-Folder switcher, centered Quick Open pill, Git branch pill, Left/Bottom/Right dock & Zen toggles)
    - **SVG Activity Bar** (`Explorer`, `Search`, `Source Control`, `Run & Debug`, `Extensions`)
    - **Resizable Left Sidebar** (Explorer multi-view + Open Editors + inline Create/Rename/Duplicate/Trash/Reveal, Project Search panel, Source Control panel, Phase C Debug placeholder, Phase B Extensions placeholder)
    - **Recursive Split Editor Area** (`PaneTree` with horizontal/vertical sashes, tab overflow dropdown `▾`, tab context menu, drag-and-drop edge docking, Preview vs Permanent tabs, Dirty Save/Don't Save/Cancel modal, Minimap, Inline Diff)
    - **Collapsible & Resizable Right Sidebar** (`Outline/Symbols` jump-to-symbol & `File Inspector`, slotted for Phase 2 AI Chat)
    - **Resizable & Maximizable Bottom Dock** (`Terminal`, `Problems` clickable diagnostic jump list, `Output`, `Debug Console` slot)
    - **Cancellable Streaming Overlays** (Command Palette / Quick Open / Project Search) + **Toast Notification Stack** + **Rich Status Bar**
    - Optional `afterDelay` Auto-Save loop when `config.editor.auto_save_delay_ms.is_some()`
  - `seef-app` registers new builtin commands (`view.zen_mode`, `view.toggle_right_sidebar`, `view.toggle_bottom_dock`, `view.toggle_minimap`, `explorer.compact_folders`, `git.commit`) and injects `DiskSessionStore` without spawning any startup process.

- [ ] **Step 1: Write failing integration test in `crates/seef-ui/src/lib.rs`**

```rust
#[gpui::test]
fn test_workbench_docks_zen_mode_bottom_tabs_and_right_sidebar(cx: &mut TestAppContext) {
    let (bus, commands, config, theme) = test_harness();
    let buf = TextBuffer::from_str(BufferId(800), "fn main() {}\n", LineEnding::Lf);

    let (view, visual_cx) = cx.add_window_view(|window, cx| {
        WorkspaceView::new(buf, config, theme, bus, commands, None, None, None, None, None, window, cx)
    });

    view.update_in(visual_cx, |ws, window, cx| {
        assert!(!ws.zen_mode());
        assert!(!ws.right_sidebar_visible());
        ws.toggle_right_sidebar(cx);
        assert!(ws.right_sidebar_visible());

        ws.resize_left_sidebar(300.0, cx);
        assert!((ws.left_sidebar_width() - 300.0).abs() < f32::EPSILON);

        ws.toggle_zen_mode(window, cx);
        assert!(ws.zen_mode());
        assert!(!ws.sidebar_visible());
        assert!(!ws.right_sidebar_visible());
        assert!(!ws.terminal_visible());

        ws.toggle_zen_mode(window, cx);
        assert!(!ws.zen_mode());
        assert!(ws.right_sidebar_visible()); // restored!
    });
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-ui test_workbench_docks_zen_mode`
Expected: FAIL (`zen_mode`, `right_sidebar_visible`, `resize_left_sidebar` do not exist).

- [ ] **Step 3: Implement `crates/seef-ui/src/layout/mod.rs`, integrate into `workspace_view.rs` & `input.rs`, and wire `seef-app/src/lib.rs`**

Preserve all existing public methods on `WorkspaceView` (`new`, `active_editor`, `tab_count`, `has_split_pane`, `sidebar_visible`, `terminal_visible`, `overlay_mode`, `theme`, `refresh_sidebar`, `set_theme`, `open_file_tab`, `toggle_split_pane`, `open_overlay`, `set_overlay_query`, `overlay_result_count`, `handle_workspace_action`, `switch_workspace`, `close_tab`) so all 9 existing `seef-ui` tests continue passing unchanged alongside the new tests. Use `gpui::on_mouse_down` / `on_mouse_move` / `on_mouse_up` for smooth dock sash resizing, `on_drag` / `on_drop` for tab edge docking & file tree move, and keep `EditorView::on_key_down` + `cx.stop_propagation()` single-dispatch intact.

- [ ] **Step 4: Run full workspace tests, clippy, release size check, and E2E Tier 1**

Run:
```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run --manifest-path e2e/Cargo.toml -- --root . --tier 1
cargo build -p seef-app
```
Expected:
- `cargo clippy`: 0 warnings, exit 0
- `cargo test --workspace`: all tests pass (0 failed)
- `seef-e2e --tier 1`: **165 passed, 0 failed**, `minimal` release binary `< 50 MiB`
- `cargo build -p seef-app`: exit 0

- [ ] **Step 5: Commit**

```bash
git add crates/seef-ui crates/seef-app
git commit -m "feat(seef-ui,seef-app): assemble Phase A VS Code/JetBrains workbench shell, docks, splits, and session restore"
```

---

## Roadmap Handoff (After Phase A Ships)

- **Phase B Plan (next):** Pluggable Language Packs (`language.toml` manifests under `ProjectDirs/languages/`), lazy `.wasm` Tree-sitter grammar loading via `wasmtime` in `seef-syntax`, zero-click silent background auto-install from `mason-registry` with HTTPS + checksum verification, and live Extensions sidebar UI.
- **Phase C Plan (final):** New `crates/seef-dap` crate + optional `dap` Cargo feature in `seef-app` (excluded from `minimal`), lightweight custom async DAP client (stdio + TCP, Windows `CREATE_NO_WINDOW`), `.seef/launch.json` + `.vscode/launch.json` + zero-config quick-debug, gutter breakpoints, floating Debug Toolbar, virtualized Variables/Watch/Call Stack/Breakpoints panels, Debug Console REPL, and inline hover runtime values.
