pub mod commands;
pub mod config;
pub mod error;
pub mod events;
pub mod input;
pub mod packs;
pub mod platform;
pub mod session;
pub mod subsystems;
pub mod theme;
pub mod types;

pub use commands::*;
pub use config::*;
pub use error::*;
pub use events::*;
pub use input::*;
pub use packs::*;
pub use session::*;
pub use subsystems::*;
pub use theme::*;
pub use types::*;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct TestCommand {
        id: &'static str,
        calls: Arc<AtomicUsize>,
    }

    impl CommandHandler for TestCommand {
        fn id(&self) -> &'static str {
            self.id
        }

        fn execute(&self, _args: serde_json::Value) -> anyhow::Result<()> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct ReentrantCommand {
        registry: Arc<CommandRegistry>,
    }

    impl CommandHandler for ReentrantCommand {
        fn id(&self) -> &'static str {
            "test.reentrant"
        }

        fn execute(&self, _args: serde_json::Value) -> anyhow::Result<()> {
            self.registry
                .dispatch("test.inner", serde_json::json!({"nested": true}))
        }
    }

    #[test]
    fn flume_event_bus_broadcasts_and_prunes_closed_subscribers() {
        let bus = FlumeEventBus::new();
        let rx1 = bus.subscribe();
        let rx2 = bus.subscribe();
        assert_eq!(bus.subscriber_count(), 2);

        drop(rx2);
        bus.publish(CoreEvent::BufferOpened {
            id: BufferId(1),
            path: Some(PathBuf::from("main.rs")),
        });

        assert_eq!(bus.subscriber_count(), 1);
        match rx1.try_recv().expect("rx1 should receive event") {
            CoreEvent::BufferOpened { id, path } => {
                assert_eq!(id, BufferId(1));
                assert_eq!(path, Some(PathBuf::from("main.rs")));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn command_registry_dispatches_publishes_event_and_supports_reentrancy() {
        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let rx = bus.subscribe();
        let registry = Arc::new(CommandRegistry::new(bus));
        let calls = Arc::new(AtomicUsize::new(0));

        registry.register(Arc::new(TestCommand {
            id: "test.inner",
            calls: Arc::clone(&calls),
        }));
        registry.register(Arc::new(ReentrantCommand {
            registry: Arc::clone(&registry),
        }));

        assert_eq!(
            registry.list_commands(),
            vec!["test.inner", "test.reentrant"]
        );

        registry
            .dispatch("test.reentrant", serde_json::json!({}))
            .expect("reentrant dispatch should succeed without deadlock");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let ev1 = rx.try_recv().expect("inner CommandDispatched");
        let ev2 = rx.try_recv().expect("outer CommandDispatched");
        match (ev1, ev2) {
            (
                CoreEvent::CommandDispatched { name: n1, .. },
                CoreEvent::CommandDispatched { name: n2, .. },
            ) => {
                assert_eq!(n1, "test.inner");
                assert_eq!(n2, "test.reentrant");
            }
            other => panic!("unexpected events: {other:?}"),
        }

        let err = registry
            .dispatch("does.not.exist", serde_json::Value::Null)
            .unwrap_err();
        assert!(err.to_string().contains("does.not.exist"));
    }

    #[test]
    fn modifiers_primary_and_key_shortcut_parsing() {
        let shortcut = KeyShortcut::parse("primary+shift+p").expect("valid shortcut");
        assert_eq!(shortcut.key, "p");
        assert!(shortcut.modifiers.shift);
        assert!(shortcut.modifiers.matches_primary());

        #[cfg(target_os = "macos")]
        assert!(shortcut.modifiers.meta && !shortcut.modifiers.ctrl);
        #[cfg(not(target_os = "macos"))]
        assert!(shortcut.modifiers.ctrl && !shortcut.modifiers.meta);

        assert!(KeyShortcut::parse("").is_err());
        assert!(KeyShortcut::parse("primary+").is_err());
        assert!(KeyShortcut::parse("primary+a+b").is_err());
    }

    #[test]
    fn config_and_theme_defaults_and_partial_deserialization() {
        let partial_json = r#"{"theme": "seef-light", "editor": {"tab_size": 2}}"#;
        let cfg: Config = serde_json::from_str(partial_json).expect("partial config");
        assert_eq!(cfg.theme, "seef-light");
        assert_eq!(cfg.editor.tab_size, 2);
        assert!(cfg.editor.show_line_numbers);
        assert_eq!(cfg.plugins.max_memory_bytes, 64 * 1024 * 1024);

        let dark = Theme::default();
        assert_eq!(dark.name, "seef-dark");
        let light = Theme::seef_light();
        assert_eq!(light.name, "seef-light");
        assert_eq!(
            ColorToken::from_hex("#1e1e2e").unwrap(),
            ColorToken::rgb(0x1E, 0x1E, 0x2E)
        );
        assert_eq!(
            ColorToken::from_hex("#11223344").unwrap().to_rgba_u8(),
            [0x11, 0x22, 0x33, 0x44]
        );
        assert!(ColorToken::from_hex("#123").is_err());
    }

    #[test]
    fn platform_helpers_project_dirs_and_shim_resolution() {
        if let Some(dirs) = platform::project_dirs() {
            assert!(!dirs.config_dir().as_os_str().is_empty());
            assert!(!dirs.cache_dir().as_os_str().is_empty());
        }

        let mut cmd = Command::new("rustc");
        platform::configure_silent_command(&mut cmd);
        assert_eq!(platform::WINDOWS_CREATE_NO_WINDOW, 0x0800_0000);

        // Verify find_executable_in_paths with a temporary directory
        let temp_dir = std::env::temp_dir().join(format!(
            "seef_api_platform_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        #[cfg(windows)]
        let exe_path = temp_dir.join("mock_lsp.cmd");
        #[cfg(not(windows))]
        let exe_path = temp_dir.join("mock_lsp");

        std::fs::write(&exe_path, "@echo off\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let path_env = std::env::join_paths([&temp_dir]).unwrap();
        let found = platform::find_executable_in_paths("mock_lsp", Some(path_env.as_os_str()));
        assert_eq!(found.as_deref(), Some(exe_path.as_path()));

        #[cfg(windows)]
        let dotted_exe = temp_dir.join("foo.v2.exe");
        #[cfg(not(windows))]
        let dotted_exe = temp_dir.join("foo.v2");

        std::fs::write(&dotted_exe, "binary").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dotted_exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let found_dotted =
            platform::find_executable_in_paths("foo.v2", Some(path_env.as_os_str()));
        assert_eq!(found_dotted.as_deref(), Some(dotted_exe.as_path()));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn phase_a_contracts_tiers_events_config_and_session_roundtrip() {
        assert_eq!(LargeFileTier::for_byte_len(1024), LargeFileTier::Full);
        assert_eq!(
            LargeFileTier::for_byte_len(LARGE_FILE_BYTES - 1),
            LargeFileTier::Full
        );
        assert_eq!(
            LargeFileTier::for_byte_len(LARGE_FILE_BYTES),
            LargeFileTier::LargeEditable
        );
        assert_eq!(
            LargeFileTier::for_byte_len(STREAMING_FILE_BYTES - 1),
            LargeFileTier::LargeEditable
        );
        assert_eq!(
            LargeFileTier::for_byte_len(STREAMING_FILE_BYTES),
            LargeFileTier::ReadOnlyStreaming
        );

        let cfg = Config::default();
        assert!(cfg.editor.show_minimap);
        assert_eq!(cfg.editor.auto_save_delay_ms, None);
        assert_eq!(cfg.editor.max_line_highlight_chars, 10_000);
        assert_eq!(cfg.editor.max_indexed_files, 250_000);
        assert_eq!(cfg.editor.max_tree_depth, 64);
        assert!(!cfg.editor.show_hidden_files);
        assert!(!cfg.editor.show_ignored_files);

        let state = WorkspaceSessionState::default();
        let json = serde_json::to_string(&state).unwrap();
        let decoded: WorkspaceSessionState = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, state);

        let split_state = WorkspaceSessionState {
            panes: PaneLayoutSnapshot::Split {
                horizontal: true,
                ratios: vec![0.5, 0.5],
                children: vec![
                    PaneLayoutSnapshot::Leaf {
                        tabs: vec![PathBuf::from("src/lib.rs")],
                        active_tab: 0,
                        pinned_tabs: vec![0],
                    },
                    PaneLayoutSnapshot::default(),
                ],
            },
            ..WorkspaceSessionState::default()
        };
        let split_json = serde_json::to_string(&split_state).unwrap();
        let split_decoded: WorkspaceSessionState = serde_json::from_str(&split_json).unwrap();
        assert_eq!(split_decoded, split_state);

        let bus = FlumeEventBus::new();
        let rx = bus.subscribe();
        bus.publish(CoreEvent::WorkspaceBatchChanged {
            paths: vec![PathBuf::from("src/lib.rs")],
        });
        bus.publish(CoreEvent::NotificationToast {
            level: ToastLevel::Warning,
            message: "capped".into(),
        });
        assert!(matches!(
            rx.recv().unwrap(),
            CoreEvent::WorkspaceBatchChanged { .. }
        ));
        assert!(matches!(
            rx.recv().unwrap(),
            CoreEvent::NotificationToast {
                level: ToastLevel::Warning,
                ..
            }
        ));

        struct DummySyntax;
        impl SyntaxProvider for DummySyntax {
            fn language_for_path(&self, _: &std::path::Path) -> Option<String> {
                None
            }
            fn highlight_buffer(
                &self,
                _: BufferId,
                _: Revision,
                _: Option<&std::path::Path>,
                _: &str,
            ) -> Vec<HighlightSpan> {
                Vec::new()
            }
            fn folding_ranges(
                &self,
                _: BufferId,
                _: Revision,
                _: Option<&std::path::Path>,
                _: &str,
            ) -> Vec<FoldRange> {
                Vec::new()
            }
            fn on_buffer_edited(
                &self,
                _: BufferId,
                _: Revision,
                _: Revision,
                _: Option<&std::path::Path>,
                _: &[TextEdit],
                _: &str,
            ) {
            }
            fn clear_buffer(&self, _: BufferId) {}
        }
        assert!(DummySyntax
            .document_symbols(BufferId(1), Revision(1), None, "fn main() {}")
            .is_empty());

        struct DummyWorkspace(PathBuf);
        impl WorkspaceProvider for DummyWorkspace {
            fn root(&self) -> &std::path::Path {
                &self.0
            }
            fn list_entries(&self) -> anyhow::Result<Vec<FileEntry>> {
                Ok(Vec::new())
            }
            fn fuzzy_find(&self, _: &str, _: usize) -> anyhow::Result<Vec<FileEntry>> {
                Ok(vec![FileEntry {
                    path: self.0.join("a.rs"),
                    relative_path: PathBuf::from("a.rs"),
                    is_dir: false,
                    depth: 1,
                }])
            }
            fn search_text(&self, _: &str, _: usize) -> anyhow::Result<Vec<SearchMatch>> {
                Ok(Vec::new())
            }
        }
        let ws = DummyWorkspace(PathBuf::from("."));
        assert!(ws.list_dir(std::path::Path::new(""), false, false).is_err());
        assert!(ws
            .rename_path(std::path::Path::new("a"), std::path::Path::new("b"))
            .is_err());
        assert!(ws.duplicate_path(std::path::Path::new("a")).is_err());
        assert!(ws.trash_path(std::path::Path::new("a")).is_err());
        assert!(ws
            .move_path(std::path::Path::new("a"), std::path::Path::new("dir"))
            .is_err());
        assert!(ws.reveal_in_os(std::path::Path::new("a")).is_err());
        let (rx, cancel) = ws.stream_fuzzy_find("a", 10);
        assert!(!cancel.load(Ordering::SeqCst));
        assert_eq!(rx.recv().unwrap().len(), 1);

        struct DummyGit;
        impl GitProvider for DummyGit {
            fn status_summary(&self) -> anyhow::Result<GitStatusSummary> {
                Ok(GitStatusSummary::default())
            }
            fn gutter_diffs(
                &self,
                _: &std::path::Path,
                _: &str,
            ) -> anyhow::Result<Vec<GutterDiff>> {
                Ok(Vec::new())
            }
            fn stage_path(&self, _: &std::path::Path) -> anyhow::Result<()> {
                Ok(())
            }
            fn unstage_path(&self, _: &std::path::Path) -> anyhow::Result<()> {
                Ok(())
            }
        }
        assert!(DummyGit.file_statuses().unwrap().is_empty());
        assert_eq!(
            DummyGit
                .head_file_text(std::path::Path::new("a.rs"))
                .unwrap(),
            None
        );
        assert!(DummyGit.commit_staged("msg").is_err());
    }

    #[test]
    fn phase_b_language_pack_contracts_and_config_roundtrip() {
        let default_cfg = Config::default();
        assert!(default_cfg.language_packs.auto_install);
        assert!(!default_cfg.language_packs.offline_mode);
        assert_eq!(default_cfg.language_packs.idle_unload_secs, 300);
        assert!(
            default_cfg
                .language_packs
                .registry_url
                .contains("mason-org/mason-registry")
        );
        assert!(
            default_cfg
                .language_packs
                .registry_url
                .ends_with("registry.json.zip")
        );

        let partial_json = r#"{"language_packs": {"offline_mode": true}}"#;
        let partial_cfg: Config =
            serde_json::from_str(partial_json).expect("partial language_packs config");
        assert!(partial_cfg.language_packs.offline_mode);
        assert!(partial_cfg.language_packs.auto_install);
        assert_eq!(partial_cfg.language_packs.idle_unload_secs, 300);
        assert_eq!(
            partial_cfg.language_packs.registry_url,
            default_cfg.language_packs.registry_url
        );

        let manifest = LanguagePackManifest {
            language: LanguageMeta {
                id: "go".to_string(),
                name: "Go".to_string(),
                extensions: vec!["go".to_string()],
                comment_line: Some("//".to_string()),
            },
            syntax: Some(SyntaxPackConfig {
                grammar_source: Some("https://github.com/tree-sitter/tree-sitter-go".to_string()),
                grammar_wasm_url: Some(
                    "https://example.com/tree-sitter-go.wasm".to_string(),
                ),
                grammar_sha256: Some("abc123".to_string()),
                highlights_query: Some("(identifier) @variable".to_string()),
            }),
            lsp: Some(LspPackConfig {
                mason_package: Some("gopls".to_string()),
                command: "gopls".to_string(),
                args: vec!["serve".to_string()],
                idle_timeout_secs: 600,
            }),
            dap: Some(DapPackConfig {
                mason_package: Some("delve".to_string()),
                adapter_type: "go".to_string(),
            }),
        };

        let json = serde_json::to_string(&manifest).expect("serialize LanguagePackManifest");
        let decoded: LanguagePackManifest =
            serde_json::from_str(&json).expect("deserialize LanguagePackManifest");
        assert_eq!(decoded, manifest);

        let bus = FlumeEventBus::new();
        let rx = bus.subscribe();
        bus.publish(CoreEvent::LanguagePackStatusChanged {
            pack_id: "go".to_string(),
            state: PackInstallState::Installing,
            message: Some("Downloading gopls...".to_string()),
        });
        match rx.try_recv().expect("should receive LanguagePackStatusChanged") {
            CoreEvent::LanguagePackStatusChanged {
                pack_id,
                state,
                message,
            } => {
                assert_eq!(pack_id, "go");
                assert_eq!(state, PackInstallState::Installing);
                assert_eq!(message.as_deref(), Some("Downloading gopls..."));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
