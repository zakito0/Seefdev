# Seef IDE — Master Architecture Blueprint

**Project:** Seef (`seef`)  
**Description:** Next-gen, ultra-fluid, open-source IDE built in Rust. Engineered for native 120 FPS performance, minimal RAM/CPU footprint, and fork-friendly modularity.  
**Scope:** Phase 1 builds the complete, VS Code-parity core IDE. Phase 2 (future) will attach AI/agentic infrastructure cleanly onto `seef-api` without modifying core or UI internals.



## 1. Non-Negotiable Architectural Guardrails

Every agent and contributor MUST enforce these rules:

1. **Strict UI Isolation:** `gpui` types (`App`, `Entity`, `Context`, `Window`, `View`) are **strictly forbidden** outside `crates/seef-ui` and `crates/seef-app`. The core must remain 100% UI-agnostic pure Rust.
2. **Hexagonal Dependency Rule:** Feature crates (`seef-syntax`, `seef-lsp`, `seef-git`, `seef-term`, `seef-workspace`, `seef-plugins`, `seef-ui`) **MUST NEVER import each other**. They may only depend on `seef-api` (and `seef-core` where explicitly noted). Only `seef-app` wires them together.
3. **2ms Main Thread Budget:** The UI thread must NEVER perform disk I/O, syntax parsing, Git operations, file searching, or blocking network/LSP calls.
4. **Zero-Copy Concurrency:** Background workers never lock or mutate live buffers. They read $O(1)$ Copy-on-Write (`BufferSnapshot`) clones backed by `ropey::Rope` and `Arc`.
5. **Lazy-First Resource Policy:** Zero background processes at startup. LSPs, Tree-sitter grammars, and WASM plugins load on demand when a matching file type is opened and hibernate/unload after configurable idle timeouts.
6. **Forkability:** Deleting any optional feature crate (e.g., `seef-git` or `seef-term`) and disabling its Cargo feature flag in `seef-app` must still compile cleanly.

---

## 2. Cargo Workspace & Dependency Topology

```text
                      ┌──────────────────┐
                      │     seef-app     │  (Binary, CLI `seef .`, Feature Wiring)
                      └────────┬─────────┘
                               │
    ┌──────────┬──────────┬────┴─────┬──────────┬──────────┬──────────┐
    ▼          ▼          ▼          ▼          ▼          ▼          ▼
seef-ui   seef-core  seef-syntax  seef-lsp  seef-git   seef-term  seef-plugins
    │          │          │          │          │          │          │
    └──────────┴──────────┴────┬─────┴──────────┴──────────┴──────────┘
                               ▼
                      ┌──────────────────┐
                      │     seef-api     │  (Traits, IDs, Events, Commands, Config)
                      └──────────────────┘

```

### Directory Structure

```text
seef/
├── Cargo.toml                  # Workspace root, shared deps, release profile
├── ARCHITECTURE.md             # This blueprint
└── crates/
    ├── seef-api/               # Pure Rust contracts, traits, CoreEvent, Command registry
    ├── seef-core/              # Ropey text buffers, CoW snapshots, cursors, undo/redo tree
    ├── seef-syntax/            # Tree-sitter incremental parsing, highlighting, folding
    ├── seef-workspace/         # Project tree, ripgrep search, file watcher, settings
    ├── seef-lsp/               # Async JSON-RPC LSP client, diagnostics, hibernation manager
    ├── seef-term/              # Embedded cross-platform PTY & terminal grid state
    ├── seef-git/               # Pure-Rust Git status, inline gutter diffs, staging
    ├── seef-plugins/           # Sandboxed Wasmtime host with memory/fuel caps
    ├── seef-ui/                # gpui views, layout engine, tabs, splits, command palette
    └── seef-app/               # Entry point, CLI arg parsing, dependency injection

```

### Root `Cargo.toml` Configuration

```toml
[workspace]
resolver = "2"
members = [
    "crates/seef-api",
    "crates/seef-core",
    "crates/seef-syntax",
    "crates/seef-workspace",
    "crates/seef-lsp",
    "crates/seef-term",
    "crates/seef-git",
    "crates/seef-plugins",
    "crates/seef-ui",
    "crates/seef-app",
]

[workspace.package]
version = "0.1.0"
edition = "2024"
license = "Apache-2.0"

[workspace.dependencies]
gpui = "0.2"
ropey = "1.6"
flume = "0.11"
tokio = { version = "1", features = ["rt-multi-thread", "fs", "io-util", "process", "sync", "time"] }
rayon = "1.10"
tree-sitter = "0.24"
lsp-types = "0.97"
ignore = "0.4"
grep-searcher = "0.1"
notify = "7"
portable-pty = "0.8"
alacritty_terminal = "0.24"
gix = "0.68"
wasmtime = "27"
lasso = { version = "0.7", features = ["multi-threaded"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
toml = "0.8"
anyhow = "1"
thiserror = "2"
tracing = "0.1"

[profile.release]
lto = "thin"
codegen-units = 1
strip = true
opt-level = 3

```

### Cargo Feature Flags (`crates/seef-app/Cargo.toml`)

```toml
[features]
default = ["gui-gpui", "syntax", "workspace", "lsp", "terminal", "git", "plugins"]
minimal = ["gui-gpui", "syntax", "workspace"] # Sub-50MB ultra-light editor build
gui-gpui = ["dep:seef-ui"]
syntax = ["dep:seef-syntax"]
workspace = ["dep:seef-workspace"]
lsp = ["dep:seef-lsp"]
terminal = ["dep:seef-term"]
git = ["dep:seef-git"]
plugins = ["dep:seef-plugins"]

```

---

## 3. Core Contracts (`crates/seef-api`)

`seef-api` is the single source of truth for inter-crate communication. It has zero heavy dependencies.

```rust
use std::path::PathBuf;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BufferId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Revision(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub line: usize,
    pub col: usize, // UTF-8 byte offset or char index (standardized as char index in API)
}

#[derive(Debug, Clone)]
pub struct TextEdit {
    pub range: Range<usize>, // Byte range in buffer
    pub new_text: String,
}

#[derive(Debug, Clone)]
pub enum CoreEvent {
    BufferOpened { id: BufferId, path: Option<PathBuf> },
    BufferEdited { id: BufferId, revision: Revision, edits: Vec<TextEdit> },
    BufferSaved { id: BufferId, path: PathBuf },
    BufferClosed { id: BufferId },
    SyntaxUpdated { id: BufferId, revision: Revision },
    DiagnosticsUpdated { id: BufferId },
    GitStatusChanged { root: PathBuf },
    WorkspaceFileChanged { path: PathBuf },
    CommandDispatched { name: String, args: serde_json::Value },
}

pub trait EventBus: Send + Sync {
    fn publish(&self, event: CoreEvent);
    fn subscribe(&self) -> flume::Receiver<CoreEvent>;
}

pub trait CommandHandler: Send + Sync {
    fn id(&self) -> &'static str; // e.g. "editor.save", "git.stage", "lsp.goto_definition"
    fn execute(&self, args: serde_json::Value) -> anyhow::Result<()>;
}

```

---

## 4. Crate-by-Crate Specifications

| Crate | Primary Responsibilities | Key Crates |
| --- | --- | --- |
| **`seef-api`** | Core IDs, `CoreEvent`, `EventBus`, `CommandRegistry`, `Theme`, `Config`, and subsystem traits (`Renderer`, `LspProvider`, `PluginHost`). | `flume`, `serde`, `anyhow` |
| **`seef-core`** | `TextBuffer` (backed by `ropey::Rope`), $O(1)$ `BufferSnapshot`, multi-cursor/selection engine, tree-based undo/redo history, atomic transaction edits (essential for future AI multi-file edits). | `ropey`, `lasso` |
| **`seef-syntax`** | Dynamic `tree-sitter` language registry, incremental re-parsing on `BufferEdited`, syntax highlight span queries, code folding ranges. | `tree-sitter` |
| **`seef-workspace`** | Virtualized file tree, fuzzy file finder, `ripgrep`-powered project search, OS file watcher, TOML/JSON settings loader. | `ignore`, `grep-searcher`, `notify`, `toml` |
| **`seef-lsp`** | Async JSON-RPC 2.0 client, multi-server router per language, autocomplete/hover/definition/diagnostics, **LSP Hibernation Manager** (suspends idle servers). | `lsp-types`, `tokio`, `serde_json` |
| **`seef-term`** | Cross-platform PTY spawning (`portable-pty`) and VT100/ANSI grid state (`alacritty_terminal`) exposed as renderable cell rows. | `portable-pty`, `alacritty_terminal` |
| **`seef-git`** | Background Git repo inspection, line-by-line gutter diff calculation, branch status, stage/unstage/commit commands. | `gix` |
| **`seef-plugins`** | Sandboxed WASM runtime (`wasmtime`) with strict memory limits (e.g., 64MB/plugin) and CPU fuel budgets to prevent freezes or leaks. | `wasmtime` |
| **`seef-ui`** | `gpui` application shell. Wraps core state in `gpui::Entity`. Implements damage-driven editor canvas, virtualized lists, tabs, split panes, Command Palette, status bar, and keymap dispatcher. | `gpui` |
| **`seef-app`** | CLI parser (`seef .`, `seef file.rs:42`), initializes `EventBus`, registers enabled feature crates, launches `seef-ui`. | `clap` (or lightweight custom parser) |

---

## 5. Concurrency & Efficiency Model

1. **Thread Pools:**
* **UI Thread (`gpui` Foreground):** Input handling, layout of visible viewport only, GPU draw calls.
* **Async I/O Pool (`tokio`):** File read/write, LSP stdio/TCP streams, PTY I/O, file watcher.
* **CPU Compute Pool (`rayon`):** Tree-sitter parsing, project-wide regex search, Git diffing.


2. **Event-Driven Redraws:** `seef-ui` spawns a lightweight `gpui` background task listening to `EventBus::subscribe()`. When an event arrives, it maps `BufferId` to the corresponding `gpui::Entity<EditorView>` and calls `cx.notify()`. Idle CPU usage = **0%**.
3. **Memory Optimization:**
* **String Interning:** Use `lasso::ThreadedRodeo` for file paths, syntax token types, and symbol names.
* **Viewport Virtualization:** Editor lines, file explorer nodes, search results, and autocomplete lists ONLY allocate layout/UI elements for visible rows + small overscan buffer.


4. **Phase 2 AI Readiness (Built-In Hooks):**
* Because `seef-core` supports atomic `TextEdit` batches, `BufferSnapshot` reads, and `CommandRegistry` execution, a future `seef-ai` crate will plug into `seef-api` as just another peer crate—reading buffers, inspecting `seef-lsp` diagnostics, and proposing diff previews with zero refactoring of the editor.



---

## 6. Phased Execution Plan (For Antigravity)

Execute strictly in order. Do not advance to the next milestone until all verification checks pass (`cargo test --workspace` and `cargo clippy --workspace`).

### Milestone 1: Barebones Native Editor

* **Tasks:**
1. Initialize Cargo workspace and all 4 base crates (`seef-api`, `seef-core`, `seef-ui`, `seef-app`).
2. Implement `seef-api` (`BufferId`, `Revision`, `TextEdit`, `CoreEvent`, `EventBus`).
3. Implement `seef-core` (`TextBuffer` with `ropey`, `BufferSnapshot`, cursor/selection math, undo/redo stack, file load/save).
4. Implement `seef-ui` + `seef-app`: open a native `gpui` window, render visible lines of a `TextBuffer` with line numbers, handle keyboard typing, arrow navigation, backspace, and `Ctrl+S` save.


* **Definition of Done:** `cargo run -- README.md` opens a 120 FPS window, edits and saves a 10MB file with zero perceptible lag, and `seef-core` has unit tests covering multi-cursor edits and undo/redo.

### Milestone 2: Navigation, Multi-Language Syntax & Workspace

* **Tasks:**
1. Add `seef-syntax` with `tree-sitter` incremental parsing and a theme token mapper.
2. Add `seef-workspace` with virtualized file tree, fuzzy file finder (`Ctrl+P`), and `ripgrep` project search (`Ctrl+Shift+F`).
3. Expand `seef-ui` with sidebar, tab bar, split panes, and Command Palette (`Ctrl+Shift+P`).


* **Definition of Done:** Instant syntax highlighting for Rust, TypeScript, Python, and C; project-wide search completes in <50ms on a 10,000-file repo.

### Milestone 3: Full IDE Capabilities (LSP, Terminal, Git)

* **Tasks:**
1. Add `seef-lsp`: spawn language servers lazily (e.g., `rust-analyzer`, `typescript-language-server`), render inline diagnostic squiggles, hover popups, go-to-definition, and autocomplete dropdown. Implement idle server hibernation.
2. Add `seef-term`: dockable bottom panel running the user's native shell via `portable-pty` + `alacritty_terminal`.
3. Add `seef-git`: gutter diff indicators (added/modified/deleted lines) and branch status in the status bar.


* **Definition of Done:** Seef can be used to develop Seef itself (self-hosting) with full `rust-analyzer` completions, integrated terminal, and Git diffs.

### Milestone 4: Extensibility, Config & Polish

* **Tasks:**
1. Add user configuration (`~/.config/seef/config.toml`), custom keymaps, and theme hot-reloading.
2. Add `seef-plugins` (`wasmtime` host) with a minimal guest SDK allowing extensions to register commands and listen to `CoreEvent`.
3. Verify `cargo build --release --no-default-features --features minimal` produces a lean standalone editor binary.


* **Definition of Done:** Full feature parity with core VS Code workflows, verified memory/CPU benchmarks, and stable `seef-api` ready for Phase 2 (`seef-ai`).

---

## 7. Cross-Platform Architecture (Windows, Linux, macOS)

All OS-specific logic MUST be isolated behind helper modules in `seef-api::platform` or gated with `#[cfg(target_os = "...")]` inside the relevant leaf crate (`seef-ui`, `seef-term`, `seef-lsp`, `seef-workspace`). Core logic in `seef-core` must remain 100% OS-agnostic.

### Platform Support Matrix

| Subsystem | Windows | Linux | macOS |
| :--- | :--- | :--- | :--- |
| **GPU / Windowing (`seef-ui`)** | Win32 + DirectX + DirectWrite | Vulkan + Wayland / X11 | Metal + `font-kit` |
| **Config & Cache (`seef-workspace`)** | `%APPDATA%\seef` | `$XDG_CONFIG_HOME/seef` | `~/Library/Application Support/seef` |
| **Terminal PTY (`seef-term`)** | ConPTY (`pwsh.exe` / `cmd.exe`) | Unix PTY (`$SHELL`) | Unix PTY (`$SHELL` / `zsh`) |
| **Primary Modifier Key** | `Ctrl` | `Ctrl` | `Cmd` (`Super`) |
| **Line Endings (`seef-core`)** | Auto-detect & preserve `CRLF` / `LF` | Default `LF` | Default `LF` |

### Mandatory Cross-Platform Rules for Antigravity

1. **Never Hardcode Paths:**
   * Always use `std::path::PathBuf` and `directories::ProjectDirs::from("dev", "seef", "seef")` for settings, themes, logs, and plugin caches. Never hardcode `~/.config/seef` or `/` separators.
2. **Abstract Modifier Keys (`Primary`):**
   * Define keymaps in `seef-api` using a logical `Modifiers::PRIMARY` flag (resolves to `Cmd` on macOS, `Ctrl` on Windows/Linux). Never hardcode `Ctrl+S` in UI code.
3. **Line-Ending Preservation (`seef-core`):**
   * Store a `LineEnding` enum (`Lf` | `CrLf`) per `TextBuffer`. Normalize internally if needed, or preserve the file's original line endings on save so Windows/Linux Git diffs stay clean.
4. **Silent Background Processes on Windows (`seef-lsp` & `seef-git`):**
   * When spawning LSP servers or external tools via `tokio::process::Command` on Windows, ALWAYS set `.creation_flags(0x08000000)` (`CREATE_NO_WINDOW`) so background processes never flash empty terminal windows.
   * Resolve executables cleanly across `.exe`, `.cmd`, and `.bat` shims on Windows (e.g., `typescript-language-server.cmd`).
5. **LSP File URI Normalization (`seef-lsp`):**
   * Always convert `PathBuf` ↔ `lsp_types::Uri` using a dedicated cross-platform helper (handling Windows drive letters like `file:///C:/path` vs Unix `file:///path`)—never string-concatenate `"file://"`.
6. **Build Prerequisites & CI Matrix:**
   * **Linux dev headers:** `libx11-dev`, `libwayland-dev`, `libvulkan-dev` (Ubuntu/Debian) or `libX11-devel`, `wayland-devel`, `vulkan-loader-devel` (Fedora).
   * **macOS:** Xcode Command Line Tools + Metal support (macOS 12+).
   * **Windows:** MSVC toolchain (`x86_64-pc-windows-msvc`).
   * **CI Verification:** Maintain a GitHub Actions matrix running `cargo check --workspace` and `cargo test --workspace` on `windows-latest`, `ubuntu-latest`, and `macos-latest` for every milestone.
