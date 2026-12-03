pub mod cli;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Context;
use seef_api::{
    BufferId, CommandHandler, CommandRegistry, Config, CoreEvent, EventBus, FlumeEventBus,
    GitProvider, LanguagePackProvider, LspProvider, PluginHost, SyntaxProvider, TerminalProvider,
    Theme, ToastLevel, WorkspaceProvider, platform,
};
use seef_core::{BufferStore, TextBuffer};

pub use cli::{CliArgs, parse_cli_args, parse_target_spec};

struct BuiltinCommandHandler {
    id: &'static str,
    invocations: AtomicUsize,
}

impl BuiltinCommandHandler {
    fn new(id: &'static str) -> Self {
        Self {
            id,
            invocations: AtomicUsize::new(0),
        }
    }
}

impl CommandHandler for BuiltinCommandHandler {
    fn id(&self) -> &'static str {
        self.id
    }

    fn execute(&self, args: serde_json::Value) -> anyhow::Result<()> {
        let count = self.invocations.fetch_add(1, Ordering::SeqCst) + 1;
        tracing::debug!(command = self.id, invocation = count, %args, "dispatched builtin command");
        Ok(())
    }
}

struct RefreshRegistryCommandHandler {
    language_packs: Option<Arc<dyn LanguagePackProvider>>,
    io_handle: tokio::runtime::Handle,
    event_bus: Arc<dyn EventBus>,
}

impl CommandHandler for RefreshRegistryCommandHandler {
    fn id(&self) -> &'static str {
        "extensions.refresh_registry"
    }

    fn execute(&self, _args: serde_json::Value) -> anyhow::Result<()> {
        let Some(provider) = self.language_packs.clone() else {
            tracing::debug!("extensions.refresh_registry invoked without lang-packs enabled");
            return Ok(());
        };
        let event_bus = Arc::clone(&self.event_bus);
        self.io_handle
            .spawn_blocking(move || match provider.refresh_registry() {
                Ok(count) => {
                    tracing::info!(packages = count, "Refreshed Mason registry");
                    event_bus.publish(CoreEvent::NotificationToast {
                        level: ToastLevel::Info,
                        message: format!("Refreshed language pack registry ({count} packages)"),
                    });
                }
                Err(err) => {
                    tracing::warn!(error = %err, "Failed to refresh Mason registry");
                    event_bus.publish(CoreEvent::NotificationToast {
                        level: ToastLevel::Warning,
                        message: format!("Registry refresh failed: {err}"),
                    });
                }
            });
        Ok(())
    }
}

struct InstallPackCommandHandler {
    language_packs: Option<Arc<dyn LanguagePackProvider>>,
    io_handle: tokio::runtime::Handle,
    event_bus: Arc<dyn EventBus>,
}

impl CommandHandler for InstallPackCommandHandler {
    fn id(&self) -> &'static str {
        "extensions.install_pack"
    }

    fn execute(&self, args: serde_json::Value) -> anyhow::Result<()> {
        let pack_id = args
            .get("pack_id")
            .and_then(|v| v.as_str())
            .or_else(|| args.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let Some(pack_id) = pack_id else {
            if args.is_null() {
                tracing::debug!("extensions.install_pack invoked without pack_id");
                return Ok(());
            }
            anyhow::bail!("missing non-empty 'pack_id' argument for extensions.install_pack");
        };

        let Some(provider) = self.language_packs.clone() else {
            tracing::debug!(%pack_id, "extensions.install_pack invoked without lang-packs enabled");
            return Ok(());
        };

        let event_bus = Arc::clone(&self.event_bus);
        self.io_handle.spawn_blocking(move || {
            if let Err(err) = provider.install_pack(&pack_id) {
                tracing::warn!(pack_id = %pack_id, error = %err, "Failed to install language pack");
                event_bus.publish(CoreEvent::NotificationToast {
                    level: ToastLevel::Error,
                    message: format!("Failed to install language pack '{pack_id}': {err}"),
                });
            }
        });
        Ok(())
    }
}

pub struct AppRuntime {
    pub io_runtime: tokio::runtime::Runtime,
    pub cpu_pool: rayon::ThreadPool,
}

impl AppRuntime {
    pub fn initialize() -> anyhow::Result<Self> {
        let io_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("seef-io")
            .enable_all()
            .build()
            .context("failed to build tokio I/O runtime")?;

        let cpu_pool = rayon::ThreadPoolBuilder::new()
            .thread_name(|idx| format!("seef-cpu-{idx}"))
            .build()
            .context("failed to build rayon CPU pool")?;

        Ok(Self {
            io_runtime,
            cpu_pool,
        })
    }
}

pub struct AppContextBundle {
    pub args: CliArgs,
    pub runtime: AppRuntime,
    pub event_bus: Arc<dyn EventBus>,
    pub commands: Arc<CommandRegistry>,
    pub buffer_store: Arc<BufferStore>,
    pub initial_buffer: TextBuffer,
    pub config: Config,
    pub theme: Theme,
    pub syntax: Option<Arc<dyn SyntaxProvider>>,
    pub workspace: Option<Arc<dyn WorkspaceProvider>>,
    pub lsp: Option<Arc<dyn LspProvider>>,
    pub terminal: Option<Arc<dyn TerminalProvider>>,
    pub git: Option<Arc<dyn GitProvider>>,
    pub plugins: Option<Arc<dyn PluginHost>>,
    pub language_packs: Option<Arc<dyn LanguagePackProvider>>,
}

pub fn build_app_context(args: CliArgs) -> anyhow::Result<AppContextBundle> {
    let runtime = AppRuntime::initialize()?;
    let event_bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
    let commands = Arc::new(CommandRegistry::new(Arc::clone(&event_bus)));
    for cmd_id in [
        "editor.save",
        "editor.split",
        "editor.close_tab",
        "workspace.open_folder",
        "workspace.open_file",
        "workspace.new_file",
        "workspace.new_folder",
        "workspace.toggle_sidebar",
        "workspace.fuzzy_find",
        "workspace.search",
        "terminal.toggle",
        "view.zen_mode",
        "view.toggle_right_sidebar",
        "view.toggle_bottom_dock",
        "view.toggle_minimap",
        "explorer.compact_folders",
        "git.commit",
        "extensions.open",
    ] {
        commands.register(Arc::new(BuiltinCommandHandler::new(cmd_id)));
    }

    #[cfg(feature = "workspace")]
    let (config, theme) = {
        let cfg = seef_workspace::default_config_path()
            .and_then(|p| seef_workspace::load_config_from_path(&p).ok())
            .unwrap_or_default();
        let themes_dir = seef_workspace::default_themes_dir();
        let theme = seef_workspace::resolve_theme_by_name(&cfg.theme, themes_dir.as_deref());
        (cfg, theme)
    };
    #[cfg(not(feature = "workspace"))]
    let (config, theme) = (Config::default(), Theme::default());

    #[cfg(feature = "syntax")]
    let syntax: Option<Arc<dyn SyntaxProvider>> = Some(Arc::new(seef_syntax::SyntaxEngine::new()));
    #[cfg(not(feature = "syntax"))]
    let syntax: Option<Arc<dyn SyntaxProvider>> = None;

    #[cfg_attr(
        not(any(feature = "workspace", feature = "lsp", feature = "git")),
        allow(unused_variables)
    )]
    let workspace_root = args
        .workspace_root
        .clone()
        .or_else(|| {
            args.file_path
                .as_ref()
                .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
        });

    #[cfg(feature = "workspace")]
    let workspace: Option<Arc<dyn WorkspaceProvider>> = Some(Arc::new(
        seef_workspace::WorkspaceManager::new(
            workspace_root
                .clone()
                .unwrap_or_else(|| std::path::PathBuf::from(".")),
        ),
    ));
    #[cfg(not(feature = "workspace"))]
    let workspace: Option<Arc<dyn WorkspaceProvider>> = None;

    // Lazy-first: LspManager spawns ZERO language servers until a matching file is edited/opened interactively.
    #[cfg(feature = "lsp")]
    let lsp: Option<Arc<dyn LspProvider>> = if config.lsp.enabled {
        Some(Arc::new(seef_lsp::LspManager::new(
            workspace_root.clone(),
            runtime.io_runtime.handle().clone(),
            Arc::clone(&event_bus),
            std::time::Duration::from_secs(config.lsp.idle_timeout_secs),
        )))
    } else {
        None
    };
    #[cfg(not(feature = "lsp"))]
    let lsp: Option<Arc<dyn LspProvider>> = None;

    // Lazy-first: Terminal PTY spawns ZERO shell processes at startup; user opens it on demand.
    #[cfg(feature = "terminal")]
    let terminal: Option<Arc<dyn TerminalProvider>> = {
        let _ = config.terminal.scrollback_lines;
        let _ = seef_term::default_shell;
        None
    };
    #[cfg(not(feature = "terminal"))]
    let terminal: Option<Arc<dyn TerminalProvider>> = None;

    // Lazy-first: GitService initializes lazily with zero spawned git.exe child processes at startup.
    #[cfg(feature = "git")]
    let git: Option<Arc<dyn GitProvider>> = workspace_root
        .clone()
        .or_else(|| args.file_path.clone())
        .map(|p| Arc::new(seef_git::GitService::new_lazy(p, Arc::clone(&event_bus))) as Arc<dyn GitProvider>);
    #[cfg(not(feature = "git"))]
    let git: Option<Arc<dyn GitProvider>> = None;

    // Lazy-first: WasmPluginHost loads ZERO plugins and spawns ZERO threads at startup.
    #[cfg(feature = "plugins")]
    let plugins: Option<Arc<dyn PluginHost>> = seef_plugins::WasmPluginHost::new(
        config.plugins.clone(),
        Arc::clone(&commands),
        Arc::clone(&event_bus),
    )
    .ok()
    .map(|host| Arc::new(host) as Arc<dyn PluginHost>);
    #[cfg(not(feature = "plugins"))]
    let plugins: Option<Arc<dyn PluginHost>> = None;

    // Lazy-first: LanguagePackManager reads local manifests/cache ONLY — zero network, zero .wasm load, zero child processes.
    #[cfg(feature = "lang-packs")]
    let language_packs: Option<Arc<dyn LanguagePackProvider>> = {
        let local_data =
            platform::data_local_dir().unwrap_or_else(|| std::env::temp_dir().join("seef"));
        let data_dir = local_data.join("languages");
        let mason_bin_dir = local_data.join("mason").join("bin");
        let cache_dir = platform::cache_dir()
            .unwrap_or_else(|| std::env::temp_dir().join("seef-cache"))
            .join("mason");

        let manager = Arc::new(seef_packs::LanguagePackManager::new_lazy(
            data_dir,
            mason_bin_dir,
            cache_dir,
            config.language_packs.clone(),
            runtime.io_runtime.handle().clone(),
            Arc::clone(&event_bus),
        ));

        let syntax_cb = syntax.clone();
        let lsp_cb = lsp.clone();
        let on_activated: seef_packs::PackActivatedCallback =
            Arc::new(move |lang_reg, lsp_reg, bin_dir| {
                if let (Some(reg), Some(syntax_provider)) = (lang_reg, &syntax_cb)
                    && let Err(err) = syntax_provider.register_dynamic_language(reg)
                {
                    tracing::warn!(error = %err, "Failed to register dynamic syntax language");
                }
                if let (Some(spec), Some(lsp_provider)) = (lsp_reg, &lsp_cb) {
                    lsp_provider.add_executable_search_dir(bin_dir);
                    lsp_provider.register_server_spec(spec);
                }
            });

        let syntax_rm = syntax.clone();
        let lsp_rm = lsp.clone();
        let on_removed: seef_packs::PackRemovedCallback = Arc::new(move |pack_id| {
            if let Some(syntax_provider) = &syntax_rm {
                syntax_provider.unregister_dynamic_language(pack_id);
            }
            if let Some(lsp_provider) = &lsp_rm {
                lsp_provider.unregister_server_spec(pack_id);
            }
        });

        manager.set_callbacks(on_activated, on_removed);
        manager.activate_installed_packs();
        Some(manager as Arc<dyn LanguagePackProvider>)
    };
    #[cfg(not(feature = "lang-packs"))]
    let language_packs: Option<Arc<dyn LanguagePackProvider>> = None;

    commands.register(Arc::new(RefreshRegistryCommandHandler {
        language_packs: language_packs.clone(),
        io_handle: runtime.io_runtime.handle().clone(),
        event_bus: Arc::clone(&event_bus),
    }));
    commands.register(Arc::new(InstallPackCommandHandler {
        language_packs: language_packs.clone(),
        io_handle: runtime.io_runtime.handle().clone(),
        event_bus: Arc::clone(&event_bus),
    }));

    let default_le = config
        .editor
        .default_line_ending
        .unwrap_or_else(platform::default_line_ending);

    let buffer_id = BufferId(1);
    let mut initial_buffer = match &args.file_path {
        Some(path) if path.exists() => TextBuffer::open_file_tiered(buffer_id, path, default_le)
            .with_context(|| format!("failed to open {}", path.display()))?,
        Some(path) => TextBuffer::new_with_path(buffer_id, path.clone(), default_le),
        None => TextBuffer::new(buffer_id, default_le),
    };

    if let Some(pos) = args.initial_position {
        initial_buffer.set_cursor(pos);
    }

    let buffer_store = Arc::new(BufferStore::new());
    buffer_store.insert(initial_buffer.clone());

    event_bus.publish(CoreEvent::BufferOpened {
        id: initial_buffer.id(),
        path: initial_buffer.path().cloned(),
    });

    tracing::info!(
        workspace = ?args.workspace_root,
        file = ?initial_buffer.path(),
        "seef app context initialized with zero spawned background processes"
    );

    Ok(AppContextBundle {
        args,
        runtime,
        event_bus,
        commands,
        buffer_store,
        initial_buffer,
        config,
        theme,
        syntax,
        workspace,
        lsp,
        terminal,
        git,
        plugins,
        language_packs,
    })
}

pub fn run_smoke_check(args: CliArgs) -> anyhow::Result<()> {
    let bundle = build_app_context(args)?;
    let io_ok = bundle.runtime.io_runtime.block_on(async { 1_u32 + 1_u32 });
    let cpu_ok = bundle.runtime.cpu_pool.install(|| 2_u32 + 2_u32);
    anyhow::ensure!(io_ok == 2 && cpu_ok == 4, "runtime pool check failed");

    bundle
        .commands
        .dispatch("editor.save", serde_json::json!({"smoke_check": true}))?;

    let snap = bundle.initial_buffer.text_snapshot();
    tracing::info!(
        lines = snap.len_lines(),
        bytes = snap.len_bytes(),
        commands = ?bundle.commands.list_commands(),
        "seef smoke check passed"
    );
    Ok(())
}

pub fn run(args: CliArgs) -> anyhow::Result<()> {
    if args.show_help {
        println!("Seef IDE (seef)\nUsage: seef [OPTIONS] [PATH[:LINE[:COL]]]\n  --smoke-check    Verify runtime wiring without opening a GUI window\n  -h, --help       Print help");
        return Ok(());
    }

    if args.smoke_check {
        return run_smoke_check(args);
    }

    let bundle = build_app_context(args)?;

    #[cfg(feature = "gui-gpui")]
    {
        let _runtime = bundle.runtime;
        let _store = bundle.buffer_store;

        #[cfg(feature = "workspace")]
        let workspace_factory: Option<seef_ui::WorkspaceFactory> = Some(Arc::new(|root| {
            Arc::new(seef_workspace::WorkspaceManager::new(root)) as Arc<dyn WorkspaceProvider>
        }));
        #[cfg(not(feature = "workspace"))]
        let workspace_factory: Option<seef_ui::WorkspaceFactory> = None;

        #[cfg(feature = "git")]
        let git_factory: Option<seef_ui::GitFactory> = {
            let bus = Arc::clone(&bundle.event_bus);
            Some(Arc::new(move |root| {
                Arc::new(seef_git::GitService::new_lazy(root, Arc::clone(&bus)))
                    as Arc<dyn GitProvider>
            }))
        };
        #[cfg(not(feature = "git"))]
        let git_factory: Option<seef_ui::GitFactory> = None;

        #[cfg(feature = "terminal")]
        let terminal_factory: Option<seef_ui::TerminalFactory> = {
            let scrollback = bundle.config.terminal.scrollback_lines;
            let configured_shell = bundle.config.terminal.shell.clone();
            Some(Arc::new(move |cwd: &std::path::Path| {
                let session = seef_term::TerminalSession::spawn_shell(
                    configured_shell.as_deref(),
                    &[],
                    Some(cwd),
                    24,
                    100,
                    scrollback,
                )?;
                Ok(Arc::new(session) as Arc<dyn TerminalProvider>)
            }))
        };
        #[cfg(not(feature = "terminal"))]
        let terminal_factory: Option<seef_ui::TerminalFactory> = None;

        #[cfg(feature = "workspace")]
        let session_store: Option<Arc<dyn seef_api::SessionStore>> =
            Some(Arc::new(seef_workspace::DiskSessionStore::new()));
        #[cfg(not(feature = "workspace"))]
        let session_store: Option<Arc<dyn seef_api::SessionStore>> = None;

        seef_ui::launch_gui(seef_ui::UiLaunchConfig {
            initial_buffer: bundle.initial_buffer,
            config: bundle.config,
            theme: bundle.theme,
            event_bus: bundle.event_bus,
            commands: bundle.commands,
            syntax: bundle.syntax,
            workspace: bundle.workspace,
            lsp: bundle.lsp,
            terminal: bundle.terminal,
            git: bundle.git,
            language_packs: bundle.language_packs,
            session_store,
            workspace_factory,
            git_factory,
            terminal_factory,
        })?;
    }

    #[cfg(not(feature = "gui-gpui"))]
    {
        tracing::info!(
            lines = bundle.initial_buffer.len_lines(),
            "seef built without gui-gpui feature; headless context exited cleanly"
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use seef_api::{BufferReader, Position};

    use super::*;

    #[test]
    fn cli_parsing_handles_dot_line_col_and_windows_drive_letters() {
        let dot = parse_cli_args([OsString::from("seef"), OsString::from(".")]).unwrap();
        assert_eq!(dot.workspace_root, Some(PathBuf::from(".")));
        assert_eq!(dot.file_path, None);

        let unix_line =
            parse_cli_args([OsString::from("seef"), OsString::from("src/main.rs:42")]).unwrap();
        assert_eq!(unix_line.file_path, Some(PathBuf::from("src/main.rs")));
        assert_eq!(
            unix_line.initial_position,
            Some(Position { line: 41, col: 0 })
        );

        let win_line_col = parse_cli_args([
            OsString::from("seef"),
            OsString::from(r"C:\nonexistent\foo\bar.rs:42:10"),
        ])
        .unwrap();
        assert_eq!(
            win_line_col.file_path,
            Some(PathBuf::from(r"C:\nonexistent\foo\bar.rs"))
        );
        assert_eq!(
            win_line_col.initial_position,
            Some(Position { line: 41, col: 9 })
        );

        let win_plain = parse_cli_args([
            OsString::from("seef"),
            OsString::from(r"C:\nonexistent\foo\bar.rs"),
        ])
        .unwrap();
        assert_eq!(
            win_plain.file_path,
            Some(PathBuf::from(r"C:\nonexistent\foo\bar.rs"))
        );
        assert_eq!(win_plain.initial_position, None);
    }

    #[test]
    fn app_context_wires_event_bus_commands_and_smoke_check() {
        let readme = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../README.md");
        let args = parse_cli_args([
            OsString::from("seef"),
            OsString::from("--smoke-check"),
            readme.into_os_string(),
        ])
        .unwrap();
        assert!(args.smoke_check);
        run_smoke_check(args.clone()).unwrap();

        let bundle = build_app_context(args).unwrap();
        assert!(bundle.commands.has_command("editor.save"));
        assert_eq!(bundle.buffer_store.open_buffers().len(), 1);
        assert!(bundle.initial_buffer.len_bytes() > 0);
    }

    #[test]
    fn cli_nonexistent_file_preserves_target_path_and_rejects_unknown_short_flags() {
        let err = parse_cli_args([OsString::from("seef"), OsString::from("-x")]).unwrap_err();
        assert!(err.to_string().contains("unknown flag: -x"));

        let after_sep = parse_cli_args([
            OsString::from("seef"),
            OsString::from("--"),
            OsString::from("-x"),
        ])
        .unwrap();
        assert_eq!(after_sep.file_path, Some(PathBuf::from("-x")));

        let help = parse_cli_args([OsString::from("seef"), OsString::from("-h")]).unwrap();
        assert!(help.show_help);

        let dir = std::env::temp_dir().join(format!("seef_app_newfile_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let new_file = dir.join("brand_new.rs");
        assert!(!new_file.exists());

        let args = parse_cli_args([OsString::from("seef"), new_file.clone().into_os_string()])
            .unwrap();
        let mut bundle = build_app_context(args).unwrap();
        assert_eq!(bundle.initial_buffer.path(), Some(&new_file));
        bundle.initial_buffer.insert_text("fn main() {}\n").unwrap();
        bundle.initial_buffer.save_to_path(&new_file).unwrap();
        assert!(new_file.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase_a_builtin_commands_registered_and_smoke_check_uses_text_snapshot() {
        let readme = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../README.md");
        let args = parse_cli_args([OsString::from("seef"), readme.into_os_string()]).unwrap();
        let bundle = build_app_context(args).unwrap();
        for cmd in [
            "view.zen_mode",
            "view.toggle_right_sidebar",
            "view.toggle_bottom_dock",
            "view.toggle_minimap",
            "explorer.compact_folders",
            "git.commit",
        ] {
            assert!(bundle.commands.has_command(cmd), "missing command {cmd}");
        }
        assert!(bundle.initial_buffer.text_snapshot().len_bytes() > 0);
    }

    #[test]
    fn smoke_check_initializes_language_packs_lazily_without_network() {
        let bundle = build_app_context(CliArgs::default()).unwrap();
        let cmds = bundle.commands.list_commands();
        assert!(cmds.contains(&"extensions.open"));
        assert!(cmds.contains(&"extensions.refresh_registry"));
        assert!(cmds.contains(&"extensions.install_pack"));

        #[cfg(feature = "lang-packs")]
        {
            let provider = bundle
                .language_packs
                .as_ref()
                .expect("language_packs should be initialized when lang-packs feature is enabled");
            let packs = provider.list_packs();
            assert!(
                packs.iter().any(|p| p.id == "rust" && p.state == seef_api::PackInstallState::Builtin),
                "expected builtin rust pack in {packs:?}"
            );
            assert!(
                packs.iter().any(|p| p.id == "go"),
                "expected curated go starter pack in {packs:?}"
            );
        }
    }
}
