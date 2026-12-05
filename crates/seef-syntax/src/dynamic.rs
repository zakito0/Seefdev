use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

#[cfg(feature = "wasm-grammars")]
use std::sync::{Mutex, OnceLock};

use seef_api::DynamicLanguageRegistration;
use tree_sitter::{Language, Parser, Query, Tree};

use crate::language::LanguageId;
use crate::parser::run_isolated;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResolvedLanguage {
    Builtin(LanguageId),
    Dynamic(String),
}

impl ResolvedLanguage {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Builtin(id) => id.as_str(),
            Self::Dynamic(id) => id.as_str(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct LoadedDynamicGrammar {
    pub(crate) language: Language,
    pub(crate) query: Option<Arc<Query>>,
    pub(crate) is_wasm: bool,
}

struct DynamicLanguageEntry {
    extensions: Vec<String>,
    wasm_bytes: Option<Vec<u8>>,
    highlights_scm: Option<String>,
    #[cfg(test)]
    native_language: Option<Language>,
    last_used: Instant,
    loaded: Option<LoadedDynamicGrammar>,
    load_failed: bool,
}

#[derive(Default)]
struct DynamicRegistryState {
    entries: HashMap<String, DynamicLanguageEntry>,
    ext_to_id: HashMap<String, String>,
}

#[derive(Default)]
pub(crate) struct DynamicLanguageRegistry {
    state: RwLock<DynamicRegistryState>,
    #[cfg(feature = "wasm-grammars")]
    engine: OnceLock<tree_sitter::wasmtime::Engine>,
    #[cfg(feature = "wasm-grammars")]
    wasm_store: Mutex<Option<tree_sitter::WasmStore>>,
}

impl std::fmt::Debug for DynamicLanguageRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self
            .state
            .read()
            .map(|s| s.entries.len())
            .unwrap_or_default();
        f.debug_struct("DynamicLanguageRegistry")
            .field("registered_count", &count)
            .finish()
    }
}

#[cfg(feature = "wasm-grammars")]
struct WasmStoreGuard<'a> {
    parser: Parser,
    slot: &'a mut Option<tree_sitter::WasmStore>,
}

#[cfg(feature = "wasm-grammars")]
impl Drop for WasmStoreGuard<'_> {
    fn drop(&mut self) {
        if let Some(store) = self.parser.take_wasm_store() {
            *self.slot = Some(store);
        }
    }
}

fn normalize_extensions(extensions: Vec<String>) -> Vec<String> {
    let mut normalized = Vec::with_capacity(extensions.len());
    for ext in extensions {
        let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        if !clean.is_empty() && !normalized.contains(&clean) {
            normalized.push(clean);
        }
    }
    normalized
}

fn validate_wasm_header(bytes: &[u8]) -> anyhow::Result<()> {
    if bytes.len() < 8 || &bytes[0..4] != b"\0asm" || bytes[4..8] != [1, 0, 0, 0] {
        anyhow::bail!("invalid WASM binary header: expected \\0asm version 1");
    }
    Ok(())
}

fn validate_scm_syntax(scm: &str) -> anyhow::Result<()> {
    let mut stack: Vec<char> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    let mut in_comment = false;
    let mut has_token = false;

    for ch in scm.chars() {
        if in_comment {
            if ch == '\n' {
                in_comment = false;
            }
            continue;
        }

        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }

        match ch {
            ';' => {
                in_comment = true;
            }
            '"' => {
                has_token = true;
                in_string = true;
            }
            '(' => {
                has_token = true;
                stack.push(')');
            }
            '[' => {
                has_token = true;
                stack.push(']');
            }
            ')' | ']' => {
                let expected = stack.pop().ok_or_else(|| {
                    anyhow::anyhow!("malformed .scm query: stray closing '{ch}'")
                })?;
                if expected != ch {
                    anyhow::bail!(
                        "malformed .scm query: expected '{expected}' before '{ch}'"
                    );
                }
            }
            c if c.is_whitespace() => {}
            _ => {
                has_token = true;
            }
        }
    }

    if in_string {
        anyhow::bail!("malformed .scm query: unterminated string literal");
    }
    if let Some(expected) = stack.pop() {
        anyhow::bail!("malformed .scm query: unclosed delimiter (expected '{expected}')");
    }
    if !has_token {
        anyhow::bail!("malformed .scm query: query is empty");
    }

    Ok(())
}

fn compile_query_isolated(language_id: &str, language: &Language, scm: &str) -> Option<Arc<Query>> {
    match std::panic::catch_unwind(AssertUnwindSafe(|| Query::new(language, scm))) {
        Ok(Ok(query)) => Some(Arc::new(query)),
        Ok(Err(err)) => {
            tracing::warn!(
                language_id,
                error = %err,
                "failed to compile dynamic highlight query; falling back to unhighlighted AST"
            );
            None
        }
        Err(_) => {
            tracing::warn!(
                language_id,
                "isolated panic while compiling dynamic highlight query"
            );
            None
        }
    }
}

impl DynamicLanguageRegistry {
    pub(crate) fn register(&self, reg: DynamicLanguageRegistration) -> anyhow::Result<()> {
        let language_id = reg.language_id.trim().to_string();
        if language_id.is_empty() {
            anyhow::bail!("dynamic language_id must not be empty");
        }

        if let Some(ref wasm_bytes) = reg.wasm_bytes {
            validate_wasm_header(wasm_bytes)?;
        }
        if let Some(ref scm) = reg.highlights_scm {
            validate_scm_syntax(scm)?;
        }

        let extensions = normalize_extensions(reg.extensions);
        let mut guard = self.state.write().expect("dynamic syntax lock poisoned");
        Self::insert_entry(
            &mut guard,
            language_id,
            DynamicLanguageEntry {
                extensions,
                wasm_bytes: reg.wasm_bytes,
                highlights_scm: reg.highlights_scm,
                #[cfg(test)]
                native_language: None,
                last_used: Instant::now(),
                loaded: None,
                load_failed: false,
            },
        );
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn register_native(
        &self,
        language_id: &str,
        extensions: Vec<String>,
        language: Language,
        highlights_scm: Option<String>,
    ) -> anyhow::Result<()> {
        let language_id = language_id.trim().to_string();
        if language_id.is_empty() {
            anyhow::bail!("dynamic language_id must not be empty");
        }
        if let Some(ref scm) = highlights_scm {
            validate_scm_syntax(scm)?;
            match std::panic::catch_unwind(AssertUnwindSafe(|| Query::new(&language, scm))) {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    anyhow::bail!("invalid highlight query for '{language_id}': {err}");
                }
                Err(_) => {
                    anyhow::bail!("panic while validating highlight query for '{language_id}'");
                }
            }
        }

        let extensions = normalize_extensions(extensions);
        let mut guard = self.state.write().expect("dynamic syntax lock poisoned");
        Self::insert_entry(
            &mut guard,
            language_id,
            DynamicLanguageEntry {
                extensions,
                wasm_bytes: None,
                highlights_scm,
                native_language: Some(language),
                last_used: Instant::now(),
                loaded: None,
                load_failed: false,
            },
        );
        Ok(())
    }

    fn insert_entry(
        state: &mut DynamicRegistryState,
        language_id: String,
        entry: DynamicLanguageEntry,
    ) {
        if let Some(old) = state.entries.remove(&language_id) {
            for ext in old.extensions {
                if state.ext_to_id.get(&ext).is_some_and(|id| id == &language_id) {
                    state.ext_to_id.remove(&ext);
                }
            }
        }
        for ext in &entry.extensions {
            state.ext_to_id.insert(ext.clone(), language_id.clone());
        }
        state.entries.insert(language_id, entry);
    }

    pub(crate) fn unregister(&self, language_id: &str) {
        let any_loaded = {
            let mut guard = self.state.write().expect("dynamic syntax lock poisoned");
            guard.entries.remove(language_id);
            guard.ext_to_id.retain(|_, id| id != language_id);
            guard.entries.values().any(|e| e.loaded.is_some())
        };
        if !any_loaded {
            self.reset_wasm_store_if_unused();
        }
    }

    pub(crate) fn resolve_extension(&self, ext: &str) -> Option<String> {
        self.state
            .read()
            .expect("dynamic syntax lock poisoned")
            .ext_to_id
            .get(ext)
            .cloned()
    }

    pub(crate) fn registered_count(&self) -> usize {
        self.state
            .read()
            .expect("dynamic syntax lock poisoned")
            .entries
            .len()
    }

    pub(crate) fn loaded_count(&self) -> usize {
        self.state
            .read()
            .expect("dynamic syntax lock poisoned")
            .entries
            .values()
            .filter(|e| e.loaded.is_some())
            .count()
    }

    #[cfg(test)]
    pub(crate) fn is_loaded(&self, language_id: &str) -> bool {
        self.state
            .read()
            .expect("dynamic syntax lock poisoned")
            .entries
            .get(language_id)
            .is_some_and(|e| e.loaded.is_some())
    }

    pub(crate) fn touch(&self, language_id: &str) {
        let mut guard = self.state.write().expect("dynamic syntax lock poisoned");
        if let Some(entry) = guard.entries.get_mut(language_id) {
            entry.last_used = Instant::now();
        }
    }

    pub(crate) fn get_or_load(&self, language_id: &str) -> Option<LoadedDynamicGrammar> {
        let (wasm_bytes, highlights_scm, native_language) = {
            let mut guard = self.state.write().expect("dynamic syntax lock poisoned");
            let entry = guard.entries.get_mut(language_id)?;
            if entry.load_failed {
                return None;
            }
            entry.last_used = Instant::now();
            if let Some(ref loaded) = entry.loaded {
                return Some(loaded.clone());
            }
            #[cfg(test)]
            let native = entry.native_language.clone();
            #[cfg(not(test))]
            let native: Option<Language> = None;
            (entry.wasm_bytes.clone(), entry.highlights_scm.clone(), native)
        };

        let (language, is_wasm) = if let Some(lang) = native_language {
            (lang, false)
        } else {
            let bytes = wasm_bytes?;
            match self.load_wasm_language(language_id, &bytes) {
                Some(lang) => (lang, true),
                None => {
                    let mut guard = self.state.write().expect("dynamic syntax lock poisoned");
                    if let Some(entry) = guard.entries.get_mut(language_id) {
                        entry.load_failed = true;
                    }
                    return None;
                }
            }
        };

        let query = highlights_scm
            .as_deref()
            .and_then(|scm| compile_query_isolated(language_id, &language, scm));

        let loaded = LoadedDynamicGrammar {
            language,
            query,
            is_wasm,
        };

        let mut guard = self.state.write().expect("dynamic syntax lock poisoned");
        if let Some(entry) = guard.entries.get_mut(language_id)
            && !entry.load_failed
        {
            entry.loaded = Some(loaded.clone());
            entry.last_used = Instant::now();
        }

        Some(loaded)
    }

    #[cfg(feature = "wasm-grammars")]
    fn load_wasm_language(&self, language_id: &str, wasm_bytes: &[u8]) -> Option<Language> {
        let engine = self
            .engine
            .get_or_init(tree_sitter::wasmtime::Engine::default);
        let mut store_guard = self.wasm_store.lock().expect("wasm store lock poisoned");
        if store_guard.is_none() {
            let store = match std::panic::catch_unwind(AssertUnwindSafe(|| {
                tree_sitter::WasmStore::new(engine)
            })) {
                Ok(Ok(store)) => store,
                Ok(Err(err)) => {
                    tracing::warn!(
                        language_id,
                        error = %err,
                        "failed to initialize tree-sitter WasmStore"
                    );
                    return None;
                }
                Err(_) => {
                    tracing::warn!(language_id, "isolated panic initializing WasmStore");
                    return None;
                }
            };
            *store_guard = Some(store);
        }

        let store = store_guard.as_mut()?;
        match std::panic::catch_unwind(AssertUnwindSafe(|| {
            store.load_language(language_id, wasm_bytes)
        })) {
            Ok(Ok(lang)) => Some(lang),
            Ok(Err(err)) => {
                tracing::warn!(
                    language_id,
                    error = %err,
                    "failed to load dynamic WASM grammar"
                );
                None
            }
            Err(_) => {
                tracing::warn!(
                    language_id,
                    "isolated panic while loading dynamic WASM grammar"
                );
                None
            }
        }
    }

    #[cfg(not(feature = "wasm-grammars"))]
    fn load_wasm_language(&self, language_id: &str, _wasm_bytes: &[u8]) -> Option<Language> {
        tracing::debug!(
            language_id,
            "wasm-grammars feature disabled; falling back to plain text"
        );
        None
    }

    pub(crate) fn parse(
        &self,
        loaded: &LoadedDynamicGrammar,
        text: &str,
        old_tree: Option<&Tree>,
    ) -> Option<Tree> {
        if !loaded.is_wasm {
            return run_isolated("tree_sitter_dynamic_parse", || {
                let mut parser = Parser::new();
                if parser.set_language(&loaded.language).is_err() {
                    return None;
                }
                parser.parse(text, old_tree)
            });
        }

        #[cfg(feature = "wasm-grammars")]
        {
            let engine = self
                .engine
                .get_or_init(tree_sitter::wasmtime::Engine::default);
            let mut store_guard = self.wasm_store.lock().expect("wasm store lock poisoned");
            if store_guard.is_none() {
                let store = match std::panic::catch_unwind(AssertUnwindSafe(|| {
                    tree_sitter::WasmStore::new(engine)
                })) {
                    Ok(Ok(store)) => store,
                    Ok(Err(err)) => {
                        tracing::warn!(error = %err, "failed to create WasmStore for parse");
                        return None;
                    }
                    Err(_) => {
                        tracing::warn!("isolated panic creating WasmStore for parse");
                        return None;
                    }
                };
                *store_guard = Some(store);
            }

            let store = store_guard.take()?;
            let mut parser = Parser::new();
            if let Err(err) = parser.set_wasm_store(store) {
                tracing::warn!(error = %err, "failed to attach WasmStore to parser");
                return None;
            }

            let mut guard = WasmStoreGuard {
                parser,
                slot: &mut store_guard,
            };

            run_isolated("tree_sitter_wasm_parse", || {
                if guard.parser.set_language(&loaded.language).is_err() {
                    return None;
                }
                guard.parser.parse(text, old_tree)
            })
        }

        #[cfg(not(feature = "wasm-grammars"))]
        {
            let _ = (text, old_tree);
            None
        }
    }

    pub(crate) fn evict_idle(&self, idle_timeout: Duration) -> (Vec<String>, bool) {
        let now = Instant::now();
        let mut guard = self.state.write().expect("dynamic syntax lock poisoned");
        let mut evicted_ids = Vec::new();

        for (id, entry) in &mut guard.entries {
            if entry.loaded.is_some() && now.duration_since(entry.last_used) >= idle_timeout {
                entry.loaded = None;
                evicted_ids.push(id.clone());
            }
        }

        let any_loaded = guard.entries.values().any(|e| e.loaded.is_some());
        (evicted_ids, any_loaded)
    }

    pub(crate) fn reset_wasm_store_if_unused(&self) {
        #[cfg(feature = "wasm-grammars")]
        {
            let any_loaded = self
                .state
                .read()
                .expect("dynamic syntax lock poisoned")
                .entries
                .values()
                .any(|e| e.loaded.is_some());
            if !any_loaded {
                *self.wasm_store.lock().expect("wasm store lock poisoned") = None;
            }
        }
    }
}
