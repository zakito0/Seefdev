pub mod fuzzy;
pub mod ops;
pub mod search;
pub mod session;
pub mod settings;
pub mod tree;
pub mod watcher;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use seef_api::{EventBus, FileEntry, SearchMatch, WorkspaceProvider};

pub use fuzzy::{fuzzy_find_files, fuzzy_match_score};
pub use ops::{
    duplicate_in_workspace, move_in_workspace, rename_in_workspace, resolve_safe_workspace_dir,
    resolve_safe_workspace_path, reveal_in_os, trash_in_workspace,
};
pub use search::{
    IndexedCorpus, build_search_corpus, search_corpus, search_workspace,
    stream_fuzzy_find_cancellable,
};
pub use session::DiskSessionStore;
pub use settings::{
    default_config_path, default_themes_dir, load_config_from_path, load_theme_from_path,
    resolve_theme_by_name, save_config_to_path,
};
pub use tree::{
    VirtualFileTree, build_file_tree, build_file_tree_bounded, compact_folder_display,
    read_dir_shallow,
};
pub use watcher::WorkspaceWatcher;

pub struct WorkspaceManager {
    root: PathBuf,
    cached_entries: Mutex<Option<Vec<FileEntry>>>,
    cached_corpus: Mutex<Option<Arc<IndexedCorpus>>>,
}

impl WorkspaceManager {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            cached_entries: Mutex::new(None),
            cached_corpus: Mutex::new(None),
        }
    }

    pub fn invalidate_cache(&self) {
        *self.cached_entries.lock().expect("workspace cache poisoned") = None;
        *self.cached_corpus.lock().expect("workspace corpus poisoned") = None;
    }

    pub fn warm_search_index(&self) {
        let mut guard = self.cached_corpus.lock().expect("workspace corpus poisoned");
        if guard.is_none() {
            *guard = Some(Arc::new(build_search_corpus(&self.root)));
        }
    }

    pub fn start_watcher(&self, event_bus: Arc<dyn EventBus>) -> anyhow::Result<WorkspaceWatcher> {
        WorkspaceWatcher::watch(&self.root, event_bus)
    }

    pub fn start_debounced_watcher(
        &self,
        event_bus: Arc<dyn EventBus>,
        debounce: Duration,
    ) -> anyhow::Result<WorkspaceWatcher> {
        WorkspaceWatcher::watch_debounced(&self.root, event_bus, debounce)
    }
}

impl WorkspaceProvider for WorkspaceManager {
    fn root(&self) -> &Path {
        &self.root
    }

    fn list_entries(&self) -> anyhow::Result<Vec<FileEntry>> {
        let mut guard = self.cached_entries.lock().expect("workspace cache poisoned");
        if let Some(cached) = guard.as_ref() {
            return Ok(cached.clone());
        }
        let entries = build_file_tree(&self.root, 100_000)?;
        *guard = Some(entries.clone());
        Ok(entries)
    }

    fn fuzzy_find(&self, query: &str, limit: usize) -> anyhow::Result<Vec<FileEntry>> {
        let entries = self.list_entries()?;
        Ok(fuzzy_find_files(&entries, query, limit))
    }

    fn search_text(&self, query: &str, max_results: usize) -> anyhow::Result<Vec<SearchMatch>> {
        let corpus = {
            let mut guard = self.cached_corpus.lock().expect("workspace corpus poisoned");
            if let Some(existing) = guard.as_ref() {
                Arc::clone(existing)
            } else {
                let built = Arc::new(build_search_corpus(&self.root));
                *guard = Some(Arc::clone(&built));
                built
            }
        };
        search_corpus(&corpus, query, max_results)
    }

    fn list_dir(
        &self,
        rel_dir: &Path,
        include_hidden: bool,
        include_ignored: bool,
    ) -> anyhow::Result<Vec<FileEntry>> {
        read_dir_shallow(&self.root, rel_dir, include_hidden, include_ignored)
    }

    fn create_file(&self, rel_path: &Path) -> anyhow::Result<PathBuf> {
        let full_path = resolve_safe_workspace_path(&self.root, rel_path)?;
        if full_path.exists() {
            anyhow::bail!("already exists: {}", rel_path.display());
        }
        if let Some(parent) = full_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&full_path)?;
        self.invalidate_cache();
        Ok(full_path)
    }

    fn create_dir(&self, rel_path: &Path) -> anyhow::Result<PathBuf> {
        let full_path = resolve_safe_workspace_path(&self.root, rel_path)?;
        if full_path.is_file() {
            anyhow::bail!("a file already exists at {}", rel_path.display());
        }
        std::fs::create_dir_all(&full_path)?;
        self.invalidate_cache();
        Ok(full_path)
    }

    fn rename_path(&self, from_rel: &Path, to_rel: &Path) -> anyhow::Result<PathBuf> {
        let out = rename_in_workspace(&self.root, from_rel, to_rel)?;
        self.invalidate_cache();
        Ok(out)
    }

    fn duplicate_path(&self, rel_path: &Path) -> anyhow::Result<PathBuf> {
        let out = duplicate_in_workspace(&self.root, rel_path)?;
        self.invalidate_cache();
        Ok(out)
    }

    fn trash_path(&self, rel_path: &Path) -> anyhow::Result<()> {
        trash_in_workspace(&self.root, rel_path)?;
        self.invalidate_cache();
        Ok(())
    }

    fn move_path(&self, from_rel: &Path, target_dir_rel: &Path) -> anyhow::Result<PathBuf> {
        let out = move_in_workspace(&self.root, from_rel, target_dir_rel)?;
        self.invalidate_cache();
        Ok(out)
    }

    fn reveal_in_os(&self, rel_path: &Path) -> anyhow::Result<()> {
        reveal_in_os(&self.root, rel_path)
    }

    fn stream_fuzzy_find(
        &self,
        query: &str,
        limit: usize,
    ) -> (flume::Receiver<Vec<FileEntry>>, Arc<AtomicBool>) {
        stream_fuzzy_find_cancellable(self.root.clone(), query.to_string(), limit, 32, 50_000)
    }

    fn refresh(&self) {
        self.invalidate_cache();
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use seef_api::{
        Config, CoreEvent, EventBus, FlumeEventBus, SessionStore, WorkspaceProvider,
        WorkspaceSessionState,
    };

    use super::*;

    #[test]
    fn tree_respects_gitignore_and_virtualizes_slice() {
        let dir = tempfile_dir("tree");
        std::fs::write(dir.join(".gitignore"), "ignored_dir/\n*.log\n").unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("ignored_dir")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn ok() {}\n").unwrap();
        std::fs::write(dir.join("ignored_dir/secret.rs"), "fn hid() {}\n").unwrap();
        std::fs::write(dir.join("debug.log"), "noise").unwrap();

        let mgr = WorkspaceManager::new(dir.clone());
        let entries = mgr.list_entries().unwrap();
        let rels: Vec<String> = entries
            .iter()
            .map(|e| e.relative_path.to_string_lossy().replace('\\', "/"))
            .collect();
        assert!(rels.iter().any(|p| p == "src/main.rs"));
        assert!(!rels.iter().any(|p| p.contains("ignored_dir")));
        assert!(!rels.iter().any(|p| p == "debug.log"));

        let mut vtree = VirtualFileTree::from_entries(entries);
        assert!(vtree.len() >= 3);
        assert_eq!(vtree.visible_slice(0..2).len(), 2);

        let before_collapse = vtree.visible_entries().len();
        vtree.collapse_dir(Path::new("src"));
        let after_collapse = vtree.visible_entries().len();
        assert!(after_collapse < before_collapse);
        vtree.expand_dir(Path::new("src"));
        assert_eq!(vtree.visible_entries().len(), before_collapse);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fuzzy_finder_ranks_boundary_and_prefix_matches() {
        let dir = tempfile_dir("fuzzy");
        std::fs::create_dir_all(dir.join("crates/seef-core/src")).unwrap();
        std::fs::write(dir.join("crates/seef-core/src/buffer.rs"), "").unwrap();
        std::fs::write(dir.join("crates/seef-core/src/history.rs"), "").unwrap();
        std::fs::write(dir.join("README.md"), "").unwrap();

        let mgr = WorkspaceManager::new(dir.clone());
        let hits = mgr.fuzzy_find("buf", 5).unwrap();
        assert!(!hits.is_empty());
        assert!(hits[0].relative_path.to_string_lossy().contains("buffer.rs"));

        std::fs::write(dir.join("crates/seef-core/src/buffer.rs"), "pub fn small_repo_needle() {}\n").unwrap();
        let small_hits = mgr.search_text("small_repo_needle", 10).unwrap();
        assert_eq!(small_hits.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_toml_load_save_and_theme_hot_reload() {
        let dir = tempfile_dir("settings");
        let cfg_path = dir.join("config.toml");
        let mut cfg = Config::default();
        cfg.editor.tab_size = 2;
        cfg.theme = "custom-neon".to_string();
        cfg.keymaps
            .insert("palette.open".to_string(), "primary+shift+p".to_string());
        save_config_to_path(&cfg_path, &cfg).unwrap();

        let loaded = load_config_from_path(&cfg_path).unwrap();
        assert_eq!(loaded.editor.tab_size, 2);
        assert_eq!(loaded.theme, "custom-neon");
        assert_eq!(
            loaded.keymaps.get("palette.open").map(String::as_str),
            Some("primary+shift+p")
        );

        let themes_dir = dir.join("themes");
        std::fs::create_dir_all(&themes_dir).unwrap();
        std::fs::write(
            themes_dir.join("custom-neon.toml"),
            "name = \"custom-neon\"\n\n[colors]\nbackground = 4278190335\n",
        )
        .unwrap();

        let theme = resolve_theme_by_name("custom-neon", Some(&themes_dir));
        assert_eq!(theme.name, "custom-neon");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_watcher_emits_workspace_file_changed_events() {
        let dir = tempfile_dir("watcher");
        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let rx = bus.subscribe();
        let mgr = WorkspaceManager::new(dir.clone());
        let _watcher = mgr.start_watcher(Arc::clone(&bus)).unwrap();

        let target = dir.join("watched.txt");
        std::fs::write(&target, "initial").unwrap();
        std::thread::sleep(Duration::from_millis(80));
        std::fs::write(&target, "updated").unwrap();

        let mut saw_event = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(CoreEvent::WorkspaceFileChanged { .. }) =
                rx.recv_timeout(Duration::from_millis(100))
            {
                saw_event = true;
                break;
            }
        }
        assert!(saw_event, "expected WorkspaceFileChanged event from watcher");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn synthetic_10000_file_search_completes_under_50ms() {
        let dir = tempfile_dir("bench_10k");
        for bucket in 0..100 {
            let sub = dir.join(format!("pkg_{bucket:02}"));
            std::fs::create_dir_all(&sub).unwrap();
            for file_idx in 0..100 {
                let path = sub.join(format!("mod_{file_idx:02}.rs"));
                let mut f = std::fs::File::create(&path).unwrap();
                if bucket == 77 && file_idx == 42 {
                    writeln!(f, "pub fn seef_unique_10k_needle() -> u32 {{ 42 }}").unwrap();
                } else {
                    writeln!(f, "pub fn stub_{bucket}_{file_idx}() -> u32 {{ {file_idx} }}").unwrap();
                }
            }
        }

        // Warm workspace search index before timing interactive project-wide query
        let mgr = WorkspaceManager::new(dir.clone());
        mgr.warm_search_index();

        let start = Instant::now();
        let hits = mgr.search_text("seef_unique_10k_needle", 10).unwrap();
        let elapsed = start.elapsed();

        eprintln!("10,000-file search elapsed: {elapsed:?}");
        assert_eq!(hits.len(), 1);
        assert!(hits[0].line_text.contains("seef_unique_10k_needle"));
        assert!(
            elapsed < Duration::from_millis(50),
            "10,000-file search exceeded 50ms budget: {elapsed:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn regex_project_search_respects_gitignore_and_skips_binary_files() {
        let dir = tempfile_dir("regex_bin");
        std::fs::write(dir.join(".gitignore"), "ignored_dir/\n").unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("ignored_dir")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "fn alpha_123() {}\nfn beta() {}\n").unwrap();
        std::fs::write(dir.join("ignored_dir/skip.rs"), "fn alpha_999() {}\n").unwrap();
        std::fs::write(dir.join("src/blob.dat"), b"\x00\x01alpha_456\x00").unwrap();

        let mgr = WorkspaceManager::new(dir.clone());
        let hits = mgr.search_text(r"alpha_[0-9]+", 20).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].path.ends_with("lib.rs"));

        let missing_cfg = load_config_from_path(&dir.join("does_not_exist.toml")).unwrap();
        assert_eq!(missing_cfg, Config::default());

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let async_cfg_path = dir.join("async_config.toml");
        let mut custom = Config::default();
        custom.editor.tab_size = 8;
        rt.block_on(settings::save_config_async(&async_cfg_path, &custom))
            .unwrap();
        let reloaded = rt
            .block_on(settings::load_config_async(&async_cfg_path))
            .unwrap();
        assert_eq!(reloaded.editor.tab_size, 8);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tree_expand_collapse_and_refresh_on_updates() {
        let dir = tempfile_dir("expand_refresh");
        std::fs::create_dir_all(dir.join("mod_a")).unwrap();
        std::fs::write(dir.join("mod_a/one.rs"), "pub fn one() {}\n").unwrap();

        let mgr = WorkspaceManager::new(dir.clone());
        let mut tree = VirtualFileTree::from_entries(mgr.list_entries().unwrap());
        let open_count = tree.visible_entries().len();
        tree.collapse_dir(Path::new("mod_a"));
        assert!(tree.visible_entries().len() < open_count);
        tree.expand_dir(Path::new("mod_a"));
        assert_eq!(tree.visible_entries().len(), open_count);

        std::fs::write(dir.join("mod_a/two.rs"), "pub fn two() {}\n").unwrap();
        mgr.invalidate_cache();
        let refreshed = mgr.list_entries().unwrap();
        assert!(refreshed.iter().any(|e| e.relative_path.ends_with("two.rs")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_toml_overrides_and_missing_default_fallback() {
        let dir = tempfile_dir("cfg_fallback");
        let missing = load_config_from_path(&dir.join("nonexistent.toml")).unwrap();
        assert_eq!(missing, Config::default());

        let cfg_path = dir.join("config.toml");
        std::fs::write(&cfg_path, "theme = \"seef-light\"\n[editor]\ntab_size = 2\n").unwrap();
        let overridden = load_config_from_path(&cfg_path).unwrap();
        assert_eq!(overridden.theme, "seef-light");
        assert_eq!(overridden.editor.tab_size, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tree_orders_folders_before_files_and_skips_noisy_dirs() {
        let dir = tempfile_dir("folders_first");
        std::fs::create_dir_all(dir.join("zebra_dir")).unwrap();
        std::fs::create_dir_all(dir.join("alpha_dir")).unwrap();
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
        std::fs::write(dir.join("alpha_dir/file.rs"), "").unwrap();
        std::fs::write(dir.join("aaa_file.txt"), "").unwrap();
        std::fs::write(dir.join("target/debug/junk.bin"), "").unwrap();
        std::fs::write(dir.join("node_modules/pkg/index.js"), "").unwrap();

        let mgr = WorkspaceManager::new(dir.clone());
        let entries = mgr.list_entries().unwrap();
        let rels: Vec<String> = entries
            .iter()
            .map(|e| e.relative_path.to_string_lossy().replace('\\', "/"))
            .collect();

        assert!(!rels.iter().any(|p| p.starts_with("target")));
        assert!(!rels.iter().any(|p| p.starts_with("node_modules")));
        assert_eq!(
            rels,
            vec!["alpha_dir", "alpha_dir/file.rs", "zebra_dir", "aaa_file.txt"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_create_file_and_dir_and_reject_path_traversal() {
        let dir = tempfile_dir("create_ops");
        let mgr = WorkspaceManager::new(dir.clone());

        let created_dir = mgr.create_dir(Path::new("src/utils")).unwrap();
        assert!(created_dir.is_dir());

        let created_file = mgr.create_file(Path::new("src/utils/helper.rs")).unwrap();
        assert!(created_file.is_file());

        let entries = mgr.list_entries().unwrap();
        assert!(
            entries
                .iter()
                .any(|e| e.relative_path.to_string_lossy().replace('\\', "/") == "src/utils/helper.rs")
        );

        assert!(mgr.create_file(Path::new("../escape.rs")).is_err());
        assert!(mgr.create_dir(Path::new("../escape_dir")).is_err());
        assert!(mgr.create_file(Path::new("")).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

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
        let dup_rel = dup.strip_prefix(&dir).unwrap().to_path_buf();
        mgr.trash_path(&dup_rel).unwrap();
        assert!(!dup.exists());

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

    #[test]
    fn compact_folder_display_collapses_single_subdir_chain() {
        let dir = tempfile_dir("compact_dirs");
        std::fs::create_dir_all(dir.join("src/app/views")).unwrap();
        std::fs::write(dir.join("src/app/views/main.rs"), "").unwrap();

        let (leaf_rel, label) = tree::compact_folder_display(Path::new("src"), |rel| {
            tree::read_dir_shallow(&dir, rel, false, false).unwrap_or_default()
        });
        assert_eq!(leaf_rel, Path::new("src/app/views"));
        assert_eq!(label, "src/app/views");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shallow_dir_respects_hidden_ignored_and_depth_caps() {
        let dir = tempfile_dir("shallow_flags");
        std::fs::write(dir.join(".gitignore"), "*.log\n").unwrap();
        std::fs::write(dir.join(".env"), "SECRET=1").unwrap();
        std::fs::write(dir.join("app.log"), "noise").unwrap();
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::create_dir_all(dir.join("a/b/c")).unwrap();
        std::fs::write(dir.join("a/b/c/deep.rs"), "").unwrap();

        let mgr = WorkspaceManager::new(dir.clone());
        let default_top = mgr.list_dir(Path::new(""), false, false).unwrap();
        assert_eq!(default_top.len(), 1);
        assert_eq!(default_top[0].relative_path, Path::new("a"));

        let with_hidden = mgr.list_dir(Path::new(""), true, false).unwrap();
        assert!(with_hidden.iter().any(|e| e.relative_path == Path::new(".env")));
        assert!(!with_hidden.iter().any(|e| e.relative_path == Path::new("app.log")));

        let with_all = mgr.list_dir(Path::new(""), true, true).unwrap();
        assert!(with_all.iter().any(|e| e.relative_path == Path::new("app.log")));
        assert!(with_all.iter().any(|e| e.relative_path == Path::new("target")));

        let depth_1 = build_file_tree_bounded(&dir, 1, 100).unwrap();
        assert!(!depth_1.iter().any(|e| e.relative_path.ends_with("deep.rs")));

        let (rx, cancel) = stream_fuzzy_find_cancellable(dir.clone(), "deep".into(), 10, 8, 100);
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let mut collected = Vec::new();
        while let Ok(batch) = rx.recv_timeout(Duration::from_secs(1)) {
            collected.extend(batch);
        }
        assert!(collected.len() <= 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounded_tree_symlink_before_real_dir_does_not_drop_real_dir() {
        let dir = tempfile_dir("symlink_before_real");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();

        #[cfg(unix)]
        let link_created = std::os::unix::fs::symlink(dir.join("src"), dir.join("a_alias")).is_ok();
        #[cfg(windows)]
        let link_created = std::os::windows::fs::symlink_dir(dir.join("src"), dir.join("a_alias"))
            .is_ok()
            || {
                let mut cmd = std::process::Command::new("cmd");
                cmd.args(["/C", "mklink", "/J"])
                    .arg(dir.join("a_alias"))
                    .arg(dir.join("src"))
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                seef_api::platform::configure_silent_command(&mut cmd);
                cmd.status().map(|s| s.success()).unwrap_or(false)
            };

        if link_created {
            let entries = build_file_tree_bounded(&dir, 8, 100).unwrap();
            let rels: Vec<String> = entries
                .iter()
                .map(|e| e.relative_path.to_string_lossy().replace('\\', "/"))
                .collect();
            assert!(rels.iter().any(|p| p == "src"), "missing real dir src in {rels:?}");
            assert!(
                rels.iter().any(|p| p == "src/main.rs"),
                "missing src/main.rs in {rels:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dangling_symlink_cannot_escape_workspace_root() {
        let dir = tempfile_dir("dangling_escape");
        let ws = dir.join("ws");
        let outside_missing = dir.join("outside_missing");
        std::fs::create_dir_all(&ws).unwrap();

        #[cfg(unix)]
        let link_created = std::os::unix::fs::symlink(&outside_missing, ws.join("dangling")).is_ok();
        #[cfg(windows)]
        let link_created =
            std::os::windows::fs::symlink_dir(&outside_missing, ws.join("dangling")).is_ok()
                || std::os::windows::fs::symlink_file(&outside_missing, ws.join("dangling"))
                    .is_ok()
                || {
                    let mut cmd = std::process::Command::new("cmd");
                    cmd.args(["/C", "mklink", "/J"])
                        .arg(ws.join("dangling"))
                        .arg(&outside_missing)
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null());
                    seef_api::platform::configure_silent_command(&mut cmd);
                    cmd.status().map(|s| s.success()).unwrap_or(false)
                };

        assert!(link_created, "expected symlink or junction creation to succeed in test env");
        let mgr = WorkspaceManager::new(ws.clone());
        assert!(resolve_safe_workspace_path(&ws, Path::new("dangling")).is_err());
        assert!(resolve_safe_workspace_path(&ws, Path::new("dangling/escape.txt")).is_err());
        assert!(mgr.create_file(Path::new("dangling/escape.txt")).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tempfile_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "seef_ws_{label}_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
