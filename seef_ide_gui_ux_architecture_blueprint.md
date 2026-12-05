# Seef IDE — GUI & UX Architecture Blueprint

**Target Crate:** `crates/seef-ui` (with supporting contracts in `seef-api` and `seef-dap`)  
**Rendering Engine:** `gpui` (120 FPS, GPU-accelerated, damage-driven redraws)  
**Design Goal:** Match the depth and ergonomics of **VS Code** and **JetBrains** while maintaining a `< 2ms` frame budget, near-zero idle CPU, and **zero crashes or UI freezes** when opening massive repositories (e.g., 500,000+ file monorepos, `node_modules`, or multi-gigabyte logs).

---

## 1. Workbench Shell & Layout System

Seef uses a **dockable, recursive pane layout** modeled after VS Code and JetBrains, built entirely on `gpui` flex/grid primitives.

```text
┌─────────────────────────────────────────────────────────────────────────┐
│ Title Bar / Menu Bar / Quick Actions / Branch & Workspace Switcher      │
├────┬──────────────────┬───────────────────────────────────┬─────────────┤
│    │                  │ [Tab 1] [Tab 2 *] [Tab 3]     [+] │             │
│ A  │  Left Sidebar    ├───────────────────────────────────┤   Right     │
│ c  │  (Resizable)     │ Breadcrumbs: src > core > lib.rs  │   Sidebar   │
│ t  │                  ├───────────────────────────────────┤  (Optional: │
│ i  │  - Explorer      │                                   │   Outline / │
│ v  │  - Search        │         Editor Pane Group         │   Future AI │
│ i  │  - Git           │   (Recursive Horizontal/Vertical  │   Agent     │
│ t  │  - Debug         │    Split Tree + Minimap + Gutter) │   Panel)    │
│ y  │  - Extensions    │                                   │             │
│    │                  ├───────────────────────────────────┤             │
│ B  │                  │ Bottom Dock (Resizable/Maximizable)             │
│ a  │                  │ [Terminal] [Problems] [Output] [Debug Console]  │
│ r  │                  │                                                 │
├────┴──────────────────┴───────────────────────────────────┴─────────────┤
│ Status Bar: Git Branch | Errors/Warnings | Ln:Col | Encoding | LSP | OS │
└─────────────────────────────────────────────────────────────────────────┘
```

### Core Layout Primitives (`seef-ui/src/layout/`)
* **Activity Bar (Far Left):** Toggleable icon rail for switching sidebar views (`Explorer`, `Search`, `Source Control`, `Run & Debug`, `Extensions`).
* **Resizable Docks:** Left Sidebar, Right Sidebar (reserved for Outline/Inspector now, and **Phase 2 AI Chat/Agent Panel** later), and Bottom Panel. All sash drags update layout percentages directly without re-laying out off-screen text.
* **Command Palette (`Primary+Shift+P`) & Quick Open (`Primary+P`):** Floating modal overlay using fuzzy matching (`nucleo` or `fuzzy-matcher`) over the `CommandRegistry` and workspace file index.
* **Zen / Focus Mode:** Single keybinding hides Activity Bar, Sidebars, Bottom Dock, and Status Bar for distraction-free coding.

---

## 2. Folder Tree & Multi-View Project Explorer

To match JetBrains' Project Tool Window and VS Code's Explorer, the left sidebar supports **multiple switchable views** backed by a single virtualized tree model.

### Supported Explorer Views
1. **Project Tree (Default):** Standard hierarchical directory view respecting `.gitignore` (with a toggle to show/hide ignored and hidden files).
2. **Compact Folders (JetBrains / VS Code style):** Automatically collapses single-child directory chains into one row (e.g., `src/main/java/com/seef` renders as one expandable node).
3. **Open Editors View:** Dedicated collapsible section at the top showing all open tabs grouped by split pane, with dirty (`●`) indicators and quick-close buttons.
4. **Changed Files (Git View):** Filters the tree to show only modified, staged, or untracked files with status badges (`M`, `A`, `D`, `U`).
5. **Outline / Symbols View:** Displays the Tree-sitter / LSP AST hierarchy (structs, functions, classes, methods) of the active file with instant jump-to-symbol.
6. **Flat / Package View:** Groups files by module or flattens nested source directories for rapid scanning.

### File Tree Interactions
* Inline file/folder creation, rename, duplicate, delete (move to OS trash via `trash` crate), drag-and-drop move, and OS context menu ("Reveal in File Explorer / Finder").
* Git status color coding and error/warning dot propagation up parent folders.

---

## 3. Tab Bar & Recursive Split-Pane System

### Tab Management (`seef-ui/src/tabs/`)
* **Preview Tabs (Single-Click) vs. Pinned/Permanent Tabs (Double-Click or Edit):** Single-clicking a file in the Explorer opens it in an italicized *preview tab* so browsing doesn't spam 30 tabs. Editing or double-clicking promotes it to a permanent tab.
* **Dirty Indicators & Auto-Save:** Unsaved buffers display a dot (`●`); closing prompts a non-blocking save modal.
* **Tab Overflow:** Horizontal scrollable tab strip with a dropdown menu (`▾`) listing all open tabs in the pane.
* **Drag-and-Drop Docking:** Dragging a tab onto the top, bottom, left, or right edge of any editor pane dynamically splits the pane tree and moves the tab into the new leaf node.
* **Tab Context Actions:** Close Others, Close to the Right, Close Saved, Pin Tab, Copy Path, Copy Relative Path.

### Recursive Pane Tree
Represent the editor area as an enum:
```rust
pub enum PaneNode {
    Leaf(PaneId), // Holds a TabBar + active EditorView
    Split {
        axis: SplitAxis, // Horizontal | Vertical
        ratios: Vec<f32>,
        children: Vec<PaneNode>,
    },
}
```
When the last tab in a `Leaf` is closed (and it's not the root), the node collapses automatically.

---

## 4. Pluggable Multi-Language Support (Zero-Bloat Architecture)

Never bundle 100 language servers or grammars into the Seef binary. Instead, use a **manifest-driven Language Pack system** that downloads and activates language tooling **on demand** when the user opens a matching file extension (or installs it from the Extensions view).

### Recommended Open-Source GitHub Repositories to Integrate

| Capability | GitHub Repository | How Seef Uses It |
| :--- | :--- | :--- |
| **Syntax Highlighting & AST (100+ Languages)** | **[tree-sitter-grammars](https://github.com/tree-sitter-grammars)** & **[Tree-sitter Parser List](https://github.com/tree-sitter/tree-sitter/wiki/List-of-parsers)** | Compile grammars to `.wasm` (or dynamic libraries `.so`/`.dll`/`.dylib`) and load them lazily into `seef-syntax` when a file of that language is opened. |
| **LSP, DAP, Linters & Formatters Registry** | **[mason-org/mason-registry](https://github.com/mason-org/mason-registry)** *(Apache-2.0)* | Consume Mason's open-source JSON/YAML package registry (`registry.json.zip`) to automatically discover, download, and update LSP servers (`rust-analyzer`, `pyright`, `tsserver`), DAP adapters (`codelldb`, `debugpy`, `delve`), and formatters across Windows, Linux, and macOS. |

### Pluggable Language Pack Manifest (`language.toml`)
Each language plugin (built-in or community-installed in `~/.local/share/seef/languages/`) is defined by a lightweight manifest:

```toml
[language]
name = "Rust"
extensions = ["rs"]
comment_line = "//"

[syntax]
grammar_source = "https://github.com/tree-sitter/tree-sitter-rust"
highlights_query = "queries/highlights.scm"

[lsp]
mason_package = "rust-analyzer"
command = "rust-analyzer"
idle_timeout_secs = 300 # Hibernate if no .rs files are open for 5 min

[dap]
mason_package = "codelldb"
adapter_type = "lldb"
```

---

## 5. Debugging Tools Architecture (`seef-dap`)

You do **not** need to build a custom debugger for every language. Like VS Code and JetBrains Fleet, Seef implements the **Debug Adapter Protocol (DAP)**—the exact equivalent of LSP, but for debugging.

### How DAP Works in Seef
1. **New Crate:** Add `crates/seef-dap` (depends ONLY on `seef-api`, `tokio`, `serde_json`, and the Rust `dap` crate from **[sztomi/dap-rs](https://github.com/sztomi/dap-rs)** or a lightweight custom JSON-RPC client following the **[Microsoft DAP Spec](https://github.com/microsoft/debug-adapter-protocol)**).
2. **Transport:** `seef-dap` spawns a language-specific Debug Adapter (installed via `mason-registry`, e.g., `codelldb` for Rust/C++, `debugpy` for Python, `delve` for Go, `js-debug` for JS/TS) over `stdin`/`stdout` or local TCP.
3. **Lifecycle:**
   * User clicks the gutter to set a breakpoint → `seef-ui` emits `CoreEvent::BreakpointToggled`.
   * User hits `F5` (Start Debugging) → `seef-dap` reads `.seef/launch.json`, sends `initialize` → `launch`/`attach` → `setBreakpoints` → `configurationDone`.
   * When the program hits a breakpoint, the adapter emits a `stopped` event → `seef-dap` requests `stackTrace`, `scopes`, and `variables`, then publishes `CoreEvent::DebugPaused` to `seef-ui`.

### Debugging GUI Components (`seef-ui/src/debug/`)
* **Editor Gutter:** Red circles for active breakpoints, hollow circles for unverified breakpoints, amber diamonds for conditional/logpoint breakpoints, and a yellow arrow highlighting the current execution line.
* **Floating Debug Toolbar:** `Continue (F5)`, `Step Over (F10)`, `Step Into (F11)`, `Step Out (Shift+F11)`, `Restart`, `Stop`.
* **Debug Sidebar Panels (Virtualized Trees):**
  * **Variables:** Expandable tree of `Locals`, `Globals`, and `Registers` (lazy-loaded on expand so massive arrays/objects never freeze the UI).
  * **Watch:** User-defined expressions re-evaluated on every step via DAP `evaluate`.
  * **Call Stack:** Clickable stack frames per thread; clicking a frame opens the file and jumps to the line.
  * **Breakpoints:** Centralized list to toggle, edit conditions, or clear all breakpoints.
* **Debug Console (Bottom Dock):** Interactive REPL that evaluates expressions in the currently paused stack frame.
* **Inline Hover Values:** Hovering over a variable in the editor while paused shows its live runtime value in a tooltip.

---

## 6. Crash-Proof & Anti-Overflow Engineering (Massive Folders & Files)

Opening a 500,000-file monorepo, a `node_modules` directory, or a 2GB log file must **never** cause a stack overflow, Out-Of-Memory (OOM) crash, or UI freeze. Enforce these 7 hard safeguards across `seef-workspace`, `seef-core`, and `seef-ui`:

### 1. Strict Lazy Directory Expansion (Never Walk the Whole Disk)
* When opening a folder, **only read depth = 1** (`std::fs::read_dir` on the root folder).
* Child directories are **only read when the user clicks to expand them**.
* Background indexing (for `Ctrl+P` fuzzy finder) runs on a low-priority `rayon`/`tokio` worker using the `ignore` crate (which automatically skips `.git`, `target/`, `node_modules/`, and `.gitignore` rules) and streams results in batches.

### 2. Virtualized UI Rendering Everywhere
* Every scrollable list (Editor lines, File Explorer tree, Search results, Variables tree, Autocomplete dropdown) **MUST** use `gpui::uniform_list` (or virtualized viewport windowing).
* If a directory has 100,000 files, `gpui` only allocates and paints the ~40 rows currently visible on screen. Memory usage stays $O(\text{viewport height})$, not $O(N)$.

### 3. Symlink Cycle & Depth Protection
* Track `(dev, ino)` (Unix) or canonicalized paths (Windows) during background scans to **detect and break infinite symlink loops** immediately.
* Enforce a hard `MAX_TREE_DEPTH = 64` and `MAX_INDEXED_FILES = 250_000` (configurable) so a pathological filesystem cannot exhaust RAM or stack space.

### 4. Bounded Channels & Backpressure
* All `flume` channels between background workers (file watcher, ripgrep search, LSP, DAP) and `seef-ui` MUST be **bounded** (e.g., `flume::bounded(256)`).
* **Debounce File Watcher Events:** If `git checkout` or `npm install` modifies 10,000 files in 1 second, coalesce `notify` events in a 100ms window into a single `WorkspaceBatchChanged` event instead of flooding the UI with 10,000 redraws.
* **Cancellation Tokens:** Every search query or fuzzy-find keystroke cancels the previous in-flight background task via `tokio_util::sync::CancellationToken`.

### 5. Large File & Long Line Circuit Breakers
* **File Size Tiers:**
  * `< 5 MB`: Full features (Tree-sitter, LSP, Git diff, word wrap).
  * `5 MB – 50 MB`: Disable LSP and Tree-sitter automatically; keep Rope editing + plain-text rendering.
  * `> 50 MB`: Open in **Read-Only / Memory-Mapped Streaming Mode** (or prompt user) so a 4GB `.sql` dump never allocates 4GB of heap RAM.
* **Minified / Single-Line Files:** Cap syntax highlighting and text-shaping per line (e.g., first 10,000 characters) so opening a minified `.js` bundle never stalls `cosmic-text` / `gpui` glyph shaping.

### 6. Panic Isolation
* Wrap plugin host calls (`seef-plugins`) and background worker tasks in `std::panic::catch_unwind` (or isolated `tokio::spawn` tasks). A crashing LSP parser, malformed Tree-sitter query, or buggy WASM extension logs an error toast in the Status Bar and **never brings down the IDE window**.

---

## 7. Readiness Checklist for Phase 2 (AI Infrastructure)

Once the GUI above is implemented, `seef-ui` is structurally ready for Phase 2 (`seef-ai`) with zero breaking changes:
* **Right Sidebar Slot:** Already exists as a collapsible dock ready to host the AI Chat / Agent Timeline panel.
* **Inline Diff & Ghost Text Layer:** The editor canvas supports overlay decorations (used by LSP diagnostics and Git gutter), which directly enables inline AI autocomplete ghost-text and accept/reject diff hunks.
* **Headless Core & DAP/LSP Access:** Future AI agents can read `BufferSnapshot`, inspect `seef-lsp` diagnostics, run commands via `seef-term`, and even inspect `seef-dap` stack traces through `seef-api` without touching `seef-ui`.