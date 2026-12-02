pub mod commands;
pub mod config;
pub mod error;
pub mod events;
pub mod input;
pub mod platform;
pub mod subsystems;
pub mod theme;
pub mod types;

pub use commands::*;
pub use config::*;
pub use error::*;
pub use events::*;
pub use input::*;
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
}
