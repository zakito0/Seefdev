# Phase B: Pluggable Language Packs, Lazy `.wasm` Grammars & Mason Registry Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver zero-bloat, manifest-driven multi-language support (`language.toml` packs, lazy `.wasm` Tree-sitter grammars, and `mason-org/mason-registry` LSP/tool auto-installation) with zero-click background activation and a live Extensions sidebar in Seef IDE.

**Architecture:** `seef-api` defines the shared `LanguagePackManifest`, `LanguagePackInfo`, `LanguagePackProvider` trait, `LanguagePacksConfig`, `CoreEvent::LanguagePackStatusChanged`, and optional dynamic registration hooks on `SyntaxProvider` and `LspProvider`. A new hexagonal crate `crates/seef-packs` (depending ONLY on `seef-api` and pure-Rust HTTP/archive/hash crates, gated behind `seef-app`'s optional `lang-packs` feature and excluded from `minimal`) handles `language.toml` loading, `mason-registry` parsing, SHA-256-verified downloads, and deduplicated background auto-installs. `seef-app` wires `seef-packs` hot-reload callbacks into `seef-syntax` (lazy `.wasm` grammars via `wasm-grammars` feature) and `seef-lsp` (dynamic server specs + Mason bin dir), and passes `LanguagePackProvider` to `seef-ui` for the live Extensions sidebar and Status Bar progress pill.

**Tech Stack:** Rust 2024, `gpui 0.2`, `tree-sitter 0.27` (with optional `wasm` feature using `wasmtime-c-api-impl 48`), `ureq 3` (`rustls` pure-Rust TLS, zero `openssl-sys`/`curl-sys`), `sha2 0.11`, `zip`, `flate2`, `tar`, `toml 0.8`, `serde`/`serde_json`, `tokio`, `flume`.

**Spec:** [seef_ide_gui_ux_architecture_blueprint.md](file:///c:/Users/zakot/Seefdev/seef_ide_gui_ux_architecture_blueprint.md) (§4 Pluggable Multi-Language Support) & `/grill-me` locked Phase B decisions.

## Global Constraints

- **Hexagonal Isolation (`ARCHITECTURE.md` §1):** Peer crates (`seef-syntax`, `seef-workspace`, `seef-lsp`, `seef-term`, `seef-git`, `seef-plugins`, `seef-ui`, and new `seef-packs`) MUST NEVER import each other — only `seef-api` (and `seef-core` for `seef-ui`); only `seef-app` wires them together.
- **`gpui` Isolation:** `gpui` types and dependencies remain strictly isolated to `crates/seef-ui` and `crates/seef-app`.
- **`seef-core` OS-Agnosticism:** Zero `cfg(windows)`, `cfg(unix)`, or `target_os` in `crates/seef-core`.
- **Pure-Rust Networking & Zero Forbidden C Deps:** Never introduce `openssl-sys`, `curl-sys`, `libgit2-sys`, `git2`, or `libssh2-sys` anywhere in the workspace; use `ureq` with default pure-Rust `rustls`.
- **Zero Startup Side Effects:** `seef-app --smoke-check` and IDE startup MUST spawn zero background processes, perform zero network downloads, and load zero external `.wasm` grammars until a matching file is opened or the user triggers an action in Extensions.
- **No Hardcoded Paths or Platform Shortcuts:** Always derive paths from `seef_api::platform::project_dirs()` (never `~/.local/share/seef`, `~/.config/seef`, `C:\Users\`, `/Users/`); always use `Modifiers::PRIMARY` (never `"ctrl+..."`/`"cmd+..."`).
- **`minimal` Binary Budget & Feature Matrix:** `cargo build --release -p seef-app --no-default-features --features minimal` MUST remain `< 50 MiB` (`< 52,428,800` bytes); `lang-packs` and `seef-syntax/wasm-grammars` MUST be excluded from `minimal`. All 7 single-feature-disable `cargo check` builds and `seef-e2e --tier 1` (`165/165`) MUST pass.
- **No Blocking on UI Thread:** All HTTP downloads, archive extractions, SHA-256 hashing, and registry refreshes MUST run on background threads (`tokio` / `cx.background_executor()`), communicating via `CoreEvent` / bounded channels.
- **Preserve All Baseline Tests:** Keep all 98 existing workspace unit tests passing with their original names, and pass `cargo clippy --workspace --all-targets -- -D warnings`.

## Review Focus

1. **SHA-256 mismatch & corrupt archive rollback:** A tampered or truncated download from a registry URL MUST fail checksum verification, leave zero partial files in the final install directory, preserve any previously installed version, and emit a `Failed` status without crashing — pinned in Task 5 (`installer_rejects_sha256_mismatch_and_rolls_back_cleanly`).
2. **Zip-Slip path traversal in archives:** A malicious `.zip` or `.tar.gz` containing `../../evil.exe` or absolute paths MUST be rejected during extraction before writing outside the staging directory — pinned in Task 5 (`extractor_rejects_zip_slip_path_traversal`).
3. **Concurrent auto-install deduplication:** Opening 5 `.go` files simultaneously MUST trigger exactly ONE background download/install task and notify all listeners upon completion — pinned in Task 5 (`manager_deduplicates_concurrent_auto_installs`).
4. **Offline mode & network failure graceful degradation:** When `config.language_packs.offline_mode == true` or the registry host is unreachable, opening an unregistered file extension MUST keep the editor responsive with plain-text editing, emit zero panics, and never block — pinned in Task 5 (`manager_respects_offline_mode_and_degrades_on_network_error`).
5. **Corrupt `.wasm` grammar or malformed `.scm` highlight query isolation:** Registering a language pack with invalid `.wasm` bytes or a syntax-error `.scm` query MUST be isolated cleanly (returning `Err` or empty highlights without panicking or breaking built-in grammars) — pinned in Task 2 (`dynamic_syntax_isolates_corrupt_wasm_and_invalid_scm_query`).

---

## File Structure

- `crates/seef-api/src/packs.rs` *(create)* — `LanguagePackManifest`, `LanguageMeta`, `SyntaxPackConfig`, `LspPackConfig`, `DapPackConfig`, `PackInstallState`, `LanguagePackInfo`, `DynamicLanguageRegistration`, `DynamicLspRegistration`, `LanguagePackProvider` trait.
- `crates/seef-api/src/config.rs` *(modify)* — Add `LanguagePacksConfig` (`auto_install`, `offline_mode`, `registry_url`, `idle_unload_secs`) to `Config`.
- `crates/seef-api/src/events.rs` *(modify)* — Add `CoreEvent::LanguagePackStatusChanged { pack_id, state, message }`.
- `crates/seef-api/src/subsystems.rs` *(modify)* — Add default-no-op dynamic hooks on `SyntaxProvider` and `LspProvider`.
- `crates/seef-api/src/lib.rs` *(modify)* — Export `packs` module and add Phase B contract roundtrip unit tests.
- `crates/seef-plugins/src/sandbox.rs` & `crates/seef-ui/src/editor_view.rs` *(modify)* — Handle new `CoreEvent::LanguagePackStatusChanged` arm in exhaustive matches.
- `crates/seef-syntax/Cargo.toml` *(modify)* — Add optional `wasm-grammars = ["tree-sitter/wasm"]` feature (off by default).
- `crates/seef-syntax/src/dynamic.rs` *(create)* — `DynamicLanguageRegistry`, lazy `.wasm` `WasmStore` loading (under `#[cfg(feature = "wasm-grammars")]`), custom `.scm` query compilation, idle grammar eviction.
- `crates/seef-syntax/src/parser.rs`, `highlight.rs`, `folding.rs`, `outline.rs`, `lib.rs` *(modify)* — Route both built-in `LanguageId` and dynamic registered packs cleanly through `SyntaxEngine`.
- `crates/seef-lsp/src/spawn.rs` & `manager.rs` *(modify)* — Support dynamic `LspServerSpec` registration by extension/language ID, extra executable search directories (local `PATH` checked first, then Mason `bin/`), and per-pack `idle_timeout_secs`.
- `crates/seef-packs/` *(create new workspace crate)*:
  - `Cargo.toml` — Dependencies: `seef-api`, `ureq`, `sha2`, `zip`, `flate2`, `tar`, `toml`, `serde`, `serde_json`, `tokio`, `anyhow`, `thiserror`, `tracing`.
  - `src/manifest.rs` — `language.toml` loader/saver/validator & `ProjectDirs/data/languages/` scanner.
  - `src/builtins.rs` — Curated built-in starter pack definitions (Rust, TypeScript, Python, C/C++, Go, JSON, TOML, Markdown, YAML, Bash).
  - `src/mason.rs` — `mason-org/mason-registry` (`registry.json.zip`) parser, local cache, and cross-platform asset URL/checksum resolver.
  - `src/installer.rs` — `HttpFetcher` trait + `UreqFetcher`, SHA-256 verification, safe Zip/TarGz extractor (Zip-Slip guarded), atomic staging swap + rollback, local `PATH` pre-check.
  - `src/manager.rs` — `LanguagePackManager` implementing `LanguagePackProvider` with in-flight deduplication, zero-click background auto-install, and hot-reload callbacks.
  - `src/lib.rs` — Public re-exports and crate-level helpers.
- `crates/seef-ui/src/extensions_panel.rs` *(create)* — Live Extensions sidebar state & GPUI renderer (`All` / `Installed` / `Available` filter tabs, search box, status badges, `Install` / `Update` / `Uninstall` / `Refresh` buttons).
- `crates/seef-ui/src/lib.rs` & `crates/seef-ui/src/workspace_view.rs` *(modify)* — Wire `Option<Arc<dyn LanguagePackProvider>>`, replace Extensions placeholder, trigger silent background `ensure_pack_for_path` on file open, show subtle Status Bar install pill, refresh active editor highlights/LSP on `LanguagePackStatusChanged`.
- `crates/seef-app/Cargo.toml` & `crates/seef-app/src/lib.rs` *(modify)* — Add `lang-packs` optional feature (in `default`, excluded from `minimal`), lazy-init `LanguagePackManager`, wire hot-reload callbacks into `SyntaxEngine` + `LspManager`, register Extensions commands.

---

### Task 1: `seef-api` Language Pack Contracts, Events, Config & Provider Hooks

**Files:**
- Create: `crates/seef-api/src/packs.rs`
- Modify: `crates/seef-api/src/config.rs:120-158`
- Modify: `crates/seef-api/src/events.rs:22-36`
- Modify: `crates/seef-api/src/subsystems.rs:78-176`
- Modify: `crates/seef-api/src/lib.rs:1-25` and tests at end
- Modify: `crates/seef-plugins/src/sandbox.rs` (add `CoreEvent::LanguagePackStatusChanged` match arm)
- Modify: `crates/seef-ui/src/editor_view.rs` (add `CoreEvent::LanguagePackStatusChanged` match arm)

**Interfaces:**
- Consumes: Existing `seef_api::{Config, CoreEvent, SyntaxProvider, LspProvider}`
- Produces:
  - `seef_api::packs::{LanguagePackManifest, LanguageMeta, SyntaxPackConfig, LspPackConfig, DapPackConfig, PackInstallState, LanguagePackInfo, DynamicLanguageRegistration, DynamicLspRegistration, LanguagePackProvider}`
  - `seef_api::config::LanguagePacksConfig` field `pub language_packs: LanguagePacksConfig` on `Config`
  - `CoreEvent::LanguagePackStatusChanged { pack_id: String, state: PackInstallState, message: Option<String> }`
  - Default-no-op trait methods:
    - `SyntaxProvider::register_dynamic_language(&self, _reg: DynamicLanguageRegistration) -> anyhow::Result<()> { Ok(()) }`
    - `SyntaxProvider::unregister_dynamic_language(&self, _language_id: &str) {}`
    - `LspProvider::register_server_spec(&self, _spec: DynamicLspRegistration) {}`
    - `LspProvider::unregister_server_spec(&self, _language_id: &str) {}`
    - `LspProvider::add_executable_search_dir(&self, _dir: PathBuf) {}`

- [ ] **Step 1: Write the failing test in `crates/seef-api/src/lib.rs`**

Add `phase_b_language_pack_contracts_and_config_roundtrip` verifying:
- `Config::default().language_packs` has `auto_install == true`, `offline_mode == false`, `idle_unload_secs == 300`, and `registry_url` pointing to `mason-org/mason-registry` `registry.json.zip`.
- Partial JSON deserialization `{"language_packs": {"offline_mode": true}}` preserves `auto_install == true` and `idle_unload_secs == 300`.
- `LanguagePackManifest` serializes/deserializes cleanly via `serde_json` with `[language]` (`id`, `name`, `extensions`, `comment_line`), `[syntax]` (`grammar_source`, `grammar_wasm_url`, `grammar_sha256`, `highlights_query`), `[lsp]` (`mason_package`, `command`, `args`, `idle_timeout_secs`), and `[dap]` (`mason_package`, `adapter_type`).
- `CoreEvent::LanguagePackStatusChanged` broadcasts through `FlumeEventBus`.

- [ ] **Step 2: Run test to verify it fails**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-api phase_b_language_pack_contracts_and_config_roundtrip`
Expected: FAIL (missing `packs` module, `LanguagePacksConfig`, and `LanguagePackStatusChanged`).

- [ ] **Step 3: Implement `crates/seef-api/src/packs.rs` and update `config.rs`, `events.rs`, `subsystems.rs`, `lib.rs`, `sandbox.rs`, `editor_view.rs`**

Create `crates/seef-api/src/packs.rs` with:
- `LanguageMeta { pub id: String, pub name: String, pub extensions: Vec<String>, pub comment_line: Option<String> }`
- `SyntaxPackConfig { pub grammar_source: Option<String>, pub grammar_wasm_url: Option<String>, pub grammar_sha256: Option<String>, pub highlights_query: Option<String> }`
- `LspPackConfig { pub mason_package: Option<String>, pub command: String, #[serde(default)] pub args: Vec<String>, #[serde(default = "default_lsp_idle")] pub idle_timeout_secs: u64 }`
- `DapPackConfig { pub mason_package: Option<String>, pub adapter_type: String }`
- `LanguagePackManifest { pub language: LanguageMeta, pub syntax: Option<SyntaxPackConfig>, pub lsp: Option<LspPackConfig>, pub dap: Option<DapPackConfig> }`
- `PackInstallState`: `enum { Builtin, Available, Installing, Installed, UpdateAvailable, Failed }`
- `LanguagePackInfo { pub id: String, pub name: String, pub description: String, pub version: Option<String>, pub extensions: Vec<String>, pub state: PackInstallState, pub has_syntax_grammar: bool, pub has_lsp: bool, pub mason_package: Option<String>, pub status_message: Option<String> }`
- `DynamicLanguageRegistration { pub language_id: String, pub extensions: Vec<String>, pub wasm_bytes: Option<Vec<u8>>, pub highlights_scm: Option<String> }`
- `DynamicLspRegistration { pub language_id: String, pub extensions: Vec<String>, pub program: String, pub args: Vec<String>, pub idle_timeout_secs: u64 }`
- `pub trait LanguagePackProvider: Send + Sync` with methods:
  - `fn list_packs(&self) -> Vec<LanguagePackInfo>;`
  - `fn pack_for_path(&self, path: &Path) -> Option<LanguagePackInfo>;`
  - `fn ensure_pack_for_path(&self, path: &Path) -> anyhow::Result<bool>;` (returns `true` if a background install was triggered, `false` if already installed/builtin/in-flight/offline/unknown)
  - `fn install_pack(&self, pack_id: &str) -> anyhow::Result<LanguagePackInfo>;`
  - `fn update_pack(&self, pack_id: &str) -> anyhow::Result<LanguagePackInfo>;`
  - `fn uninstall_pack(&self, pack_id: &str) -> anyhow::Result<()>;`
  - `fn refresh_registry(&self) -> anyhow::Result<usize>;`
  - `fn is_offline_mode(&self) -> bool;`

Add `LanguagePacksConfig` to `crates/seef-api/src/config.rs` with `#[serde(default)]` and defaults:
- `auto_install: true`
- `offline_mode: false`
- `registry_url: "https://github.com/mason-org/mason-registry/releases/latest/download/registry.json.zip"`
- `idle_unload_secs: 300`

Update `crates/seef-plugins/src/sandbox.rs` and `crates/seef-ui/src/editor_view.rs` to handle `CoreEvent::LanguagePackStatusChanged { .. }` cleanly.

- [ ] **Step 4: Run tests and workspace check**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-api; cargo check --workspace --all-targets`
Expected: PASS (7 tests in `seef-api`, zero errors across workspace).

- [ ] **Step 5: Commit**

```powershell
git add crates/seef-api crates/seef-plugins/src/sandbox.rs crates/seef-ui/src/editor_view.rs
git commit -m "feat(api): add Phase B language pack contracts, config, events, and dynamic provider hooks"
```

---

### Task 2: `seef-syntax` Dynamic Language Registry, Lazy `.wasm` Grammars & Idle Eviction

**Files:**
- Modify: `Cargo.toml` (upgrade `tree-sitter = "0.27"` if built-in grammars compile cleanly, otherwise verify compatible `tree-sitter` version for `wasm` feature on Windows MSVC)
- Modify: `crates/seef-syntax/Cargo.toml`
- Create: `crates/seef-syntax/src/dynamic.rs`
- Modify: `crates/seef-syntax/src/parser.rs`
- Modify: `crates/seef-syntax/src/highlight.rs`
- Modify: `crates/seef-syntax/src/folding.rs`
- Modify: `crates/seef-syntax/src/outline.rs`
- Modify: `crates/seef-syntax/src/lib.rs`

**Interfaces:**
- Consumes: `seef_api::{DynamicLanguageRegistration, SyntaxProvider, HighlightSpan, FoldRange, DocumentSymbol}`
- Produces:
  - `crates/seef-syntax/Cargo.toml` feature `wasm-grammars = ["tree-sitter/wasm"]` (NOT in `default`, so `minimal` stays `< 50 MiB`)
  - `SyntaxEngine::register_dynamic_language(&self, reg: DynamicLanguageRegistration) -> anyhow::Result<()>`
  - `SyntaxEngine::unregister_dynamic_language(&self, language_id: &str)`
  - `SyntaxEngine::evict_idle_grammars(&self, idle_timeout: Duration) -> usize`
  - `SyntaxEngine::dynamic_language_count(&self) -> usize`

- [ ] **Step 1: Write failing tests in `crates/seef-syntax/src/lib.rs`**

Add three tests:
1. `dynamic_language_registers_extensions_highlights_and_unregisters`: registers a dynamic language (using an existing compiled `Language` or query override / `.wasm` bytes when `wasm-grammars` is enabled) for extension `"seeflang"`, asserts `language_for_path(Path::new("demo.seeflang")) == Some("seeflang".into())`, verifies highlights & folds work, then calls `unregister_dynamic_language("seeflang")` and asserts `language_for_path` returns `None`.
2. `dynamic_syntax_isolates_corrupt_wasm_and_invalid_scm_query` *(Review Focus #5)*: registers a pack with bogus `.wasm` bytes (`b"not valid wasm"`) and/or invalid `.scm` query (`"(unclosed_node @keyword"`), asserts `register_dynamic_language` returns `Err(...)` (no panic!) and built-in Rust highlighting still succeeds cleanly afterward.
3. `evict_idle_grammars_unloads_unused_dynamic_grammars`: registers a dynamic language, parses a buffer, clears the buffer, calls `evict_idle_grammars(Duration::ZERO)`, and asserts the cached WASM/query runtime state is unloaded while the language registration remains available for lazy reload on next open.

- [ ] **Step 2: Run tests to verify they fail**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-syntax dynamic_`
Expected: FAIL (missing `dynamic` module and methods).

- [ ] **Step 3: Implement `crates/seef-syntax/src/dynamic.rs` and wire into `SyntaxEngine`**

- In `crates/seef-syntax/Cargo.toml`, add:
  ```toml
  [features]
  default = []
  wasm-grammars = ["tree-sitter/wasm"]
  ```
- In `Cargo.toml` (workspace), verify `tree-sitter = "0.27"` compiles with `tree-sitter-rust`, `tree-sitter-typescript`, `tree-sitter-python`, `tree-sitter-c` AND with `--features seef-syntax/wasm-grammars` on Windows MSVC. (If `tree-sitter-0.23` grammar crates require `tree-sitter-rust = "0.24"` / `"0.23"` ABI check, bump grammar crates to their compatible minor version as needed.)
- In `crates/seef-syntax/src/dynamic.rs`:
  - Define `ResolvedLanguage`: `enum { Builtin(LanguageId), Dynamic(String) }`.
  - Store registered `DynamicLanguageEntry { language_id, extensions, wasm_bytes: Option<Vec<u8>>, highlights_scm: Option<String>, last_used: Instant, loaded: Option<LoadedDynamicGrammar> }` inside `DynamicLanguageRegistry`.
  - Under `#[cfg(feature = "wasm-grammars")]`, lazily instantiate `tree_sitter::WasmStore::new(&engine)` and `store.load_language(&language_id, &wasm_bytes)` on first parse (never at registration/startup), validating `.wasm` magic header (`\0asm`) eagerly on registration so corrupt `.wasm` is rejected immediately with `Err`.
  - Under `#[cfg(not(feature = "wasm-grammars"))]`, if `wasm_bytes` is `Some(...)`, reject invalid magic bytes with `Err` and gracefully fall back to plain text if valid WASM is provided without the `wasm-grammars` feature compiled in.
  - Validate `highlights_scm` syntax with `tree_sitter::Query::new(&language, scm)` wrapped in `run_isolated` so malformed `.scm` queries never panic.
  - Add generic fallback fold node kinds in `folding.rs` and generic fallback symbol node kinds in `outline.rs` for `ResolvedLanguage::Dynamic`.
  - Wire `SyntaxProvider::register_dynamic_language` and `unregister_dynamic_language` on `SyntaxEngine`.

- [ ] **Step 4: Run tests with both default and `wasm-grammars` features**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-syntax; cargo test -p seef-syntax --features wasm-grammars`
Expected: PASS on both runs (all 8 baseline + 3 new tests).

- [ ] **Step 5: Commit**

```powershell
git add Cargo.toml Cargo.lock crates/seef-syntax
git commit -m "feat(syntax): add dynamic language registry, lazy wasm-grammars feature, and idle eviction"
```

---

### Task 3: `seef-lsp` Dynamic Language Server Specs & Mason Binary Path Resolution

**Files:**
- Modify: `crates/seef-lsp/src/spawn.rs`
- Modify: `crates/seef-lsp/src/manager.rs`
- Modify: `crates/seef-lsp/src/lib.rs`

**Interfaces:**
- Consumes: `seef_api::{DynamicLspRegistration, LspProvider, platform::find_executable_in_paths}`
- Produces:
  - `spawn::resolve_server_executable_with_dirs(program: &str, extra_dirs: &[PathBuf]) -> Option<PathBuf>` (checks system `PATH` FIRST, then `extra_dirs` in order)
  - `LspManager::register_server_spec(&self, spec: DynamicLspRegistration)` (and via `LspProvider`)
  - `LspManager::unregister_server_spec(&self, language_id: &str)` (and via `LspProvider`)
  - `LspManager::add_executable_search_dir(&self, dir: PathBuf)` (and via `LspProvider`)

- [ ] **Step 1: Write failing tests in `crates/seef-lsp/src/lib.rs`**

Add two tests:
1. `resolve_executable_checks_system_path_before_extra_dirs`: creates two temp dirs (`path_dir` and `mason_dir`) with mock executables of the same name (`mock_gopls`), verifies `resolve_server_executable_in_env` returns `path_dir`'s binary when both exist, and falls back to `mason_dir`'s binary when only `mason_dir` has it.
2. `dynamic_server_spec_routes_new_extension_and_unregisters`: creates an `LspManager`, registers a `DynamicLspRegistration` for `"go"` with extension `["go"]` and an in-process mock transport, opens `main.go`, verifies `active_servers()` contains `"go"`, then calls `unregister_server_spec("go")` and verifies the server is shut down and removed.

- [ ] **Step 2: Run tests to verify they fail**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-lsp dynamic_server_spec`
Expected: FAIL (missing dynamic spec methods and extra search dir resolution).

- [ ] **Step 3: Implement dynamic spec routing and Mason bin fallback in `spawn.rs` and `manager.rs`**

- In `crates/seef-lsp/src/spawn.rs`:
  - Add `pub idle_timeout_secs: Option<u64>` (or keep `LspServerSpec` backward-compatible with a helper constructor) and `resolve_server_executable_with_dirs(program: &str, extra_dirs: &[PathBuf]) -> Option<PathBuf>` which calls `platform::find_executable(program)` first, and only if `None`, joins `extra_dirs` with `std::env::join_paths` and calls `platform::find_executable_in_paths(program, Some(&joined))`.
  - Update `spawn_silent_lsp_process_with_dirs(spec, extra_dirs)` (keeping `spawn_silent_lsp_process(spec)` delegating to `&[]`).
- In `crates/seef-lsp/src/manager.rs`:
  - Store `dynamic_specs: HashMap<String, LspServerSpec>` (keyed by lowercase extension), `dynamic_timeouts: HashMap<String, Duration>` (keyed by `language_id`), and `extra_search_dirs: Vec<PathBuf>` in `LspManagerState`.
  - In `ensure_server_for_path`, check `dynamic_specs` first by extension, falling back to `default_server_spec_for_path(path)`.
  - In `hibernate_idle`, respect per-language `dynamic_timeouts.get(lang)` if set, falling back to `self.idle_timeout`.
  - Implement `LspProvider::{register_server_spec, unregister_server_spec, add_executable_search_dir}` on `LspManager`.

- [ ] **Step 4: Run tests**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-lsp`
Expected: PASS (all 4 baseline + 2 new tests).

- [ ] **Step 5: Commit**

```powershell
git add crates/seef-lsp
git commit -m "feat(lsp): support dynamic language server specs and Mason bin directory fallback"
```

---

### Task 4: `crates/seef-packs` — Manifest Loader, Curated Starter Packs & `mason-registry` Parser

**Files:**
- Modify: `Cargo.toml` (add `"crates/seef-packs"` to `[workspace].members`, add workspace deps `seef-packs`, `ureq`, `sha2`, `zip`, `flate2`, `tar`)
- Create: `crates/seef-packs/Cargo.toml`
- Create: `crates/seef-packs/src/lib.rs`
- Create: `crates/seef-packs/src/manifest.rs`
- Create: `crates/seef-packs/src/builtins.rs`
- Create: `crates/seef-packs/src/mason.rs`

**Interfaces:**
- Consumes: `seef_api::packs::{LanguagePackManifest, LanguageMeta, SyntaxPackConfig, LspPackConfig, DapPackConfig}`
- Produces:
  - `manifest::{parse_manifest_toml, serialize_manifest_toml, load_manifests_from_dir, save_manifest_to_dir}`
  - `builtins::curated_starter_packs() -> Vec<StarterPackDefinition>` (10 packs: `rust`, `typescript`, `python`, `c`, `go`, `json`, `toml`, `markdown`, `yaml`, `bash`)
  - `mason::{MasonPackageSpec, MasonRegistryIndex, MasonTargetPlatform, parse_registry_zip_bytes, resolve_github_asset_url}`

- [ ] **Step 1: Scaffold `crates/seef-packs` and write failing unit tests**

Create `crates/seef-packs/Cargo.toml` depending ONLY on `seef-api`, `ureq` (`default-features = true` = `rustls + gzip`), `sha2`, `zip` (`default-features = false, features = ["deflate"]`), `flate2`, `tar`, `toml`, `serde`, `serde_json`, `tokio`, `anyhow`, `thiserror`, `tracing`. (Zero `openssl-sys`, zero `curl-sys`, zero peer crate imports!)

Write tests in `crates/seef-packs/src/lib.rs`:
1. `manifest_toml_roundtrip_and_dir_discovery`: parses a `language.toml` matching the blueprint format (`[language]`, `[syntax]`, `[lsp]`, `[dap]`), saves it into a temp dir under `<dir>/go/language.toml`, reloads via `load_manifests_from_dir`, and verifies fields & rejection of empty `id`/`extensions`.
2. `curated_starter_packs_cover_builtin_and_pluggable_languages`: asserts `curated_starter_packs()` contains `rust`, `typescript`, `python`, `c` (marked `is_builtin_syntax = true`) and `go`, `json`, `toml`, `markdown`, `yaml`, `bash` (pluggable, with Mason package names).
3. `mason_registry_zip_parser_extracts_packages_and_resolves_platform_target`: constructs an in-memory `.zip` containing `registry.json` with sample Mason entries (`gopls`, `rust-analyzer`, `taplo`), parses via `parse_registry_zip_bytes`, verifies lookup by package name, and verifies `MasonTargetPlatform::current()` / explicit target matching for `win_x64`, `linux_x64`, `darwin_arm64`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-packs`
Expected: FAIL (unimplemented functions).

- [ ] **Step 3: Implement `manifest.rs`, `builtins.rs`, and `mason.rs`**

- `manifest.rs`: TOML parse/serialize with validation (non-empty lowercase `id` containing only `[a-z0-9_-]` to prevent directory traversal, non-empty `extensions` normalized lowercase without leading `.`).
- `builtins.rs`: 10 curated starter packs with accurate extensions, comment prefixes, Mason package names (`rust-analyzer`, `typescript-language-server`, `pyright`, `clangd`, `gopls`, `json-lsp`, `taplo`, `marksman`, `yaml-language-server`, `bash-language-server`), and default commands/args.
- `mason.rs`: parses `registry.json` inside `registry.json.zip` (array of Mason v1/v2 package objects with `name`, `description`, `homepage`, `licenses`, `languages`, `categories`, `source` containing `id` PURL + optional `asset` list with `target`, `file`, `bin`), supports caching the parsed index to `ProjectDirs/cache/mason/registry.json`, and resolves GitHub release download URLs (`pkg:github/<owner>/<repo>@<version>` + matched target `file`).

- [ ] **Step 4: Run tests and check hexagonal isolation**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-packs; cargo tree -p seef-packs | Select-String "openssl|curl|libgit2|gpui"`
Expected: PASS (3 tests in `seef-packs`), zero matches for `openssl`/`curl`/`libgit2`/`gpui`.

- [ ] **Step 5: Commit**

```powershell
git add Cargo.toml Cargo.lock crates/seef-packs
git commit -m "feat(packs): add seef-packs crate with language.toml loader, starter packs, and mason-registry parser"
```

---

### Task 5: `crates/seef-packs` — Verified HTTPS Downloader, Safe Extractor & `LanguagePackManager`

**Files:**
- Create: `crates/seef-packs/src/installer.rs`
- Create: `crates/seef-packs/src/manager.rs`
- Modify: `crates/seef-packs/src/lib.rs`

**Interfaces:**
- Consumes: `manifest.rs`, `builtins.rs`, `mason.rs`, `seef_api::{CoreEvent, EventBus, LanguagePackInfo, LanguagePackProvider, LanguagePacksConfig, PackInstallState, DynamicLanguageRegistration, DynamicLspRegistration, ToastLevel, platform}`
- Produces:
  - `installer::{HttpFetcher, UreqFetcher, sha256_hex, download_verified, extract_zip_safe, extract_tar_gz_safe}`
  - `manager::{PackActivatedCallback, PackRemovedCallback, LanguagePackManager}` implementing `seef_api::LanguagePackProvider`

- [ ] **Step 1: Write failing tests covering all 4 Review Focus items (#1, #2, #3, #4)**

Add tests in `crates/seef-packs/src/lib.rs` using an in-memory `MockFetcher` (zero real network access in unit tests!):
1. `installer_rejects_sha256_mismatch_and_rolls_back_cleanly` *(Review Focus #1)*: serves bytes whose SHA-256 does not match `expected_sha256`, asserts `download_verified` / `install_pack` returns `Err`, final target directory has zero partial files (and any pre-existing file is untouched), and `CoreEvent::LanguagePackStatusChanged { state: Failed, .. }` is emitted.
2. `extractor_rejects_zip_slip_path_traversal` *(Review Focus #2)*: builds an in-memory `.zip` containing an entry named `../../escape.txt`, passes it to `extract_zip_safe`, asserts `Err` mentioning traversal, and asserts `escape.txt` was NOT created outside the destination directory.
3. `manager_deduplicates_concurrent_auto_installs` *(Review Focus #3)*: configures `MockFetcher` with a small delay and an atomic call counter; calls `ensure_pack_for_path(Path::new("a.go"))` through `e.go` concurrently from 5 threads, asserts only ONE `ensure_pack_for_path` returns `Ok(true)` (the other 4 return `Ok(false)` as already in-flight), the fetcher is called at most once for the pack, and the `PackActivatedCallback` fires once upon completion.
4. `manager_respects_offline_mode_and_degrades_on_network_error` *(Review Focus #4)*:
   - With `offline_mode = true`, `ensure_pack_for_path(Path::new("main.go"))` returns `Ok(false)` with zero fetcher calls.
   - With `offline_mode = false` and a failing `MockFetcher`, `install_pack("go")` returns `Err` cleanly without panicking and updates pack state to `PackInstallState::Failed`.
5. `manager_skips_lsp_download_when_executable_already_on_path`: creates a temp dir with a mock `gopls` executable on a custom PATH override, runs `install_pack("go")`, asserts the pack installs cleanly and skips downloading the Mason LSP archive because the local executable was found first.

- [ ] **Step 2: Run tests to verify they fail**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-packs`
Expected: FAIL (missing `installer` and `manager` modules).

- [ ] **Step 3: Implement `installer.rs` and `manager.rs`**

- `installer.rs`:
  - `pub trait HttpFetcher: Send + Sync { fn get_bytes(&self, url: &str) -> anyhow::Result<Vec<u8>>; }`
  - `UreqFetcher` enforcing HTTPS-only URLs (`url.starts_with("https://")`), 30 s timeout, and max payload size cap (e.g. 256 MiB) so a runaway response cannot OOM.
  - `sha256_hex(bytes: &[u8]) -> String` using `sha2::Sha256`.
  - `download_verified(fetcher, url, expected_sha256: Option<&str>) -> anyhow::Result<Vec<u8>>`: verifies lowercase hex SHA-256 whenever `expected_sha256` is `Some` (and rejects mismatch before touching disk).
  - `extract_zip_safe(bytes: &[u8], dest_dir: &Path)` and `extract_tar_gz_safe(bytes: &[u8], dest_dir: &Path)`: canonicalize/normalize every archive entry path, reject any `Component::ParentDir`, `Component::RootDir`, or `Component::Prefix` (Zip-Slip protection), extract into a unique staging directory (`dest_dir.with_extension("staging.<id>")`), and atomically swap into `dest_dir` (cleaning up staging on any error).
- `manager.rs`:
  - `LanguagePackManager`: holds `data_dir` (`ProjectDirs/data/languages`), `mason_bin_dir` (`ProjectDirs/data/mason/bin`), `cache_dir` (`ProjectDirs/cache/mason`), `config: LanguagePacksConfig`, `runtime: tokio::runtime::Handle`, `event_bus: Arc<dyn EventBus>`, `fetcher: Arc<dyn HttpFetcher>`, `in_flight: Mutex<HashSet<String>>`, `packs: RwLock<HashMap<String, PackRecord>>`, and optional callbacks `on_activated: PackActivatedCallback` + `on_removed: PackRemovedCallback`.
  - `new_lazy(...)`: loads curated starter metadata and scans existing installed `language.toml` manifests on disk ONLY — **ZERO network calls and ZERO background tasks spawned at startup**.
  - `ensure_pack_for_path(path)`: checks `config.auto_install && !config.offline_mode`, resolves matching pack by extension, returns `Ok(false)` if built-in/installed/already in-flight, otherwise inserts `pack_id` into `in_flight`, publishes `CoreEvent::LanguagePackStatusChanged { state: Installing }`, and spawns background install on `self.runtime`.
  - `install_pack` / `update_pack` / `uninstall_pack` / `refresh_registry`: full lifecycle with local `PATH` check first before Mason download, atomic manifest persistence, hot-reload callback invocation, and `CoreEvent::LanguagePackStatusChanged` + `CoreEvent::NotificationToast` updates.

- [ ] **Step 4: Run tests**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-packs`
Expected: PASS (all 8 tests in `seef-packs`).

- [ ] **Step 5: Commit**

```powershell
git add crates/seef-packs
git commit -m "feat(packs): implement SHA-256 verified installer, Zip-Slip safe extractor, and LanguagePackManager"
```

---

### Task 6: `seef-ui` — Live Extensions Sidebar View & Status Bar Auto-Install Progress

**Files:**
- Create: `crates/seef-ui/src/extensions_panel.rs`
- Modify: `crates/seef-ui/src/lib.rs` (export `extensions_panel`, add `pub language_packs: Option<Arc<dyn LanguagePackProvider>>` to `UiLaunchConfig`)
- Modify: `crates/seef-ui/src/workspace_view.rs` (wire `language_packs`, replace `LeftSidebarTab::Extensions` placeholder, trigger background `ensure_pack_for_path` on file open, render Status Bar progress pill, refresh syntax/LSP on `CoreEvent::LanguagePackStatusChanged`)

**Interfaces:**
- Consumes: `seef_api::{LanguagePackProvider, LanguagePackInfo, PackInstallState, CoreEvent}`
- Produces:
  - `seef_ui::extensions_panel::{ExtensionsFilterTab, ExtensionsPanelState, render_extension_row}`
  - `UiLaunchConfig::language_packs: Option<Arc<dyn LanguagePackProvider>>`
  - `WorkspaceView::attach_language_packs(&mut self, provider: Arc<dyn LanguagePackProvider>)`

- [ ] **Step 1: Write failing unit tests in `crates/seef-ui/src/extensions_panel.rs`**

Add tests for `ExtensionsPanelState`:
1. `extensions_panel_filters_by_tab_and_query`: loads sample packs (`Builtin`, `Installed`, `Available`, `Installing`), verifies `All` returns all 4, `Installed` returns `Builtin` + `Installed`, `Available` returns `Available` + `Installing`, and query `"go"` matches by `id`, `name`, or extension `".go"`.
2. `extensions_panel_tracks_active_installs_for_status_bar`: verifies `active_install_label()` returns `None` when idle, `Some("Installing Go...")` when 1 pack is `Installing`, and `Some("Installing 2 language packs...")` when 2 are `Installing`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-ui extensions_panel`
Expected: FAIL (missing `extensions_panel` module).

- [ ] **Step 3: Implement `crates/seef-ui/src/extensions_panel.rs` and wire into `lib.rs` & `workspace_view.rs`**

- `extensions_panel.rs`:
  - `ExtensionsFilterTab`: `All | Installed | Available`.
  - `ExtensionsPanelState`: holds `packs: Vec<LanguagePackInfo>`, `filter_tab`, `search_query: String`, `refreshing: bool`, `offline_mode: bool`, with `filtered_packs()`, `apply_status_update(pack_id, state, message)`, and `active_install_label() -> Option<String>`.
  - `render_extension_row(...)`: compact VS Code-style card showing pack name, extensions pills (`.go`, `.toml`), status badge (`Built-in`, `Installed`, `Installing...`, `Update`, `Failed`), and clickable `Install` / `Update` / `Uninstall` button (disabled when `offline_mode` or `Installing`).
- `workspace_view.rs`:
  - Replace the Phase B placeholder at `LeftSidebarTab::Extensions` with `render_extensions_sidebar()`, featuring header (`EXTENSIONS` + Refresh button + offline badge when offline), search filter input, `All` / `Installed` / `Available` tab pills, and `gpui::uniform_list` virtualized pack list.
  - Dispatch `Install` / `Update` / `Uninstall` / `Refresh Registry` on `cx.background_executor()` so the UI thread never blocks.
  - When opening a file in `open_file_in_pane` / `open_path`, if `self.language_packs` is `Some` and the file's `LargeFileTier::Full`, spawn a non-blocking background call `provider.ensure_pack_for_path(&path)` (respecting `auto_install` & `offline_mode`).
  - Handle `CoreEvent::LanguagePackStatusChanged { pack_id, state, message }` in the workspace event loop: update `ExtensionsPanelState`, refresh the Status Bar progress pill, and when `state == PackInstallState::Installed`, re-trigger syntax highlighting and LSP `notify_buffer_opened` for any open buffers matching the newly installed pack's extensions!
  - In `render_status_bar`, render a subtle progress pill (`Installing Go...`) whenever `extensions_panel.active_install_label()` is `Some`.

- [ ] **Step 4: Run tests and clippy**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-ui; cargo clippy -p seef-ui --all-targets -- -D warnings`
Expected: PASS (all 31 baseline + 2 new tests, zero clippy warnings).

- [ ] **Step 5: Commit**

```powershell
git add crates/seef-ui
git commit -m "feat(ui): add live Extensions sidebar panel and Status Bar auto-install progress"
```

---

### Task 7: `seef-app` Wiring, Feature-Gating & Full Verification

**Files:**
- Modify: `crates/seef-app/Cargo.toml`
- Modify: `crates/seef-app/src/lib.rs`

**Interfaces:**
- Consumes: `seef_packs::LanguagePackManager`, `seef_syntax::SyntaxEngine`, `seef_lsp::LspManager`, `seef_ui::UiLaunchConfig`
- Produces:
  - `seef-app` feature `lang-packs = ["dep:seef-packs", "seef-syntax?/wasm-grammars"]` (included in `default`, **excluded from `minimal`**)
  - `AppContextBundle::language_packs: Option<Arc<dyn LanguagePackProvider>>`
  - Builtin commands: `"extensions.open"`, `"extensions.refresh_registry"`, `"extensions.install_pack"`

- [ ] **Step 1: Write failing test in `crates/seef-app/src/lib.rs`**

Add `smoke_check_initializes_language_packs_lazily_without_network`: builds `AppContextBundle` via `build_app_context(CliArgs::default())`, asserts `commands.list_commands()` contains `"extensions.open"` and `"extensions.refresh_registry"`, and under `#[cfg(feature = "lang-packs")]` asserts `bundle.language_packs.is_some()` and `list_packs()` returns the curated starter packs synchronously with zero network calls or spawned processes.

- [ ] **Step 2: Run test to verify it fails**

Run: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test -p seef-app smoke_check_initializes_language_packs_lazily_without_network`
Expected: FAIL (missing `lang-packs` feature and `language_packs` field).

- [ ] **Step 3: Wire `seef-packs` into `crates/seef-app/Cargo.toml` and `crates/seef-app/src/lib.rs`**

- In `crates/seef-app/Cargo.toml`:
  - Update `default = ["gui-gpui", "syntax", "workspace", "lsp", "terminal", "git", "plugins", "lang-packs"]`
  - Keep `minimal = ["gui-gpui", "syntax", "workspace"]` (unchanged!)
  - Add `lang-packs = ["dep:seef-packs", "seef-syntax?/wasm-grammars"]`
  - Add `seef-packs = { workspace = true, optional = true }` under `[dependencies]`.
- In `crates/seef-app/src/lib.rs`:
  - Register `"extensions.open"`, `"extensions.refresh_registry"`, `"extensions.install_pack"` commands.
  - Under `#[cfg(feature = "lang-packs")]`, construct `seef_packs::LanguagePackManager::new_lazy(...)` using `platform::project_dirs()` data/cache paths, `config.language_packs.clone()`, `runtime.io_runtime.handle().clone()`, and `Arc::clone(&event_bus)`.
  - Wire `on_activated` callback: if `syntax` is `Some`, call `syntax.register_dynamic_language(...)`; if `lsp` is `Some`, call `lsp.add_executable_search_dir(mason_bin_dir)` and `lsp.register_server_spec(...)`.
  - Wire `on_removed` callback: unregister from `syntax` and `lsp`.
  - Pass `language_packs` into `UiLaunchConfig`.

- [ ] **Step 4: Run full verification suite**

Run:
1. `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo clippy --workspace --all-targets -- -D warnings` — Expected: 0 warnings, exit 0.
2. `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo test --workspace` — Expected: all 98 baseline + all Phase B tests PASS.
3. `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"; cargo run --manifest-path e2e/Cargo.toml -- --root . --tier 1` — Expected: **165/165 PASS** (including all 7 single-feature-disable checks, hexagonal isolation, zero startup processes, and `minimal` release binary `< 50 MiB`).

- [ ] **Step 5: Commit**

```powershell
git add crates/seef-app
git commit -m "feat(app): wire pluggable language packs and mason-registry under optional lang-packs feature"
```
