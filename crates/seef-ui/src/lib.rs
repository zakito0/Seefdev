pub mod editor_view;
pub mod explorer;
pub mod extensions_panel;
pub mod git_panel;
pub mod icons;
pub mod input;
pub mod layout;
pub mod minimap;
pub mod outline_panel;
pub mod tabs;
pub mod theme;
pub mod workspace_view;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui::{
    App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px,
    size,
};
use seef_api::{
    BufferId, CommandRegistry, Config, EventBus, GitProvider, LanguagePackProvider, LspProvider,
    Renderer, SessionStore, SyntaxProvider, TerminalProvider, Theme, WorkspaceProvider,
};
use seef_core::TextBuffer;

pub use editor_view::EditorView;
pub use workspace_view::{InlinePromptKind, OverlayMode, WorkspaceView};

pub type WorkspaceFactory = Arc<dyn Fn(PathBuf) -> Arc<dyn WorkspaceProvider> + Send + Sync>;
pub type GitFactory = Arc<dyn Fn(PathBuf) -> Arc<dyn GitProvider> + Send + Sync>;
pub type TerminalFactory =
    Arc<dyn Fn(&Path) -> anyhow::Result<Arc<dyn TerminalProvider>> + Send + Sync>;

#[derive(Clone, Default)]
pub struct UiRendererHandle {
    pending_theme: Arc<Mutex<Option<Theme>>>,
    pending_redraw: Arc<Mutex<Option<BufferId>>>,
}

impl UiRendererHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn take_pending_theme(&self) -> Option<Theme> {
        self.pending_theme.lock().expect("renderer lock").take()
    }

    pub fn take_pending_redraw(&self) -> Option<BufferId> {
        self.pending_redraw.lock().expect("renderer lock").take()
    }
}

impl Renderer for UiRendererHandle {
    fn request_redraw(&self, buffer_id: Option<BufferId>) {
        if let Some(id) = buffer_id {
            *self.pending_redraw.lock().expect("renderer lock") = Some(id);
        }
    }

    fn set_theme(&self, theme: Theme) {
        *self.pending_theme.lock().expect("renderer lock") = Some(theme);
    }
}

pub struct UiLaunchConfig {
    pub initial_buffer: TextBuffer,
    pub config: Config,
    pub theme: Theme,
    pub event_bus: Arc<dyn EventBus>,
    pub commands: Arc<CommandRegistry>,
    pub syntax: Option<Arc<dyn SyntaxProvider>>,
    pub workspace: Option<Arc<dyn WorkspaceProvider>>,
    pub lsp: Option<Arc<dyn LspProvider>>,
    pub terminal: Option<Arc<dyn TerminalProvider>>,
    pub git: Option<Arc<dyn GitProvider>>,
    pub language_packs: Option<Arc<dyn LanguagePackProvider>>,
    pub session_store: Option<Arc<dyn SessionStore>>,
    pub workspace_factory: Option<WorkspaceFactory>,
    pub git_factory: Option<GitFactory>,
    pub terminal_factory: Option<TerminalFactory>,
}

pub fn launch_gui(launch: UiLaunchConfig) -> anyhow::Result<()> {
    let title = launch
        .initial_buffer
        .path()
        .map(|p| format!("Seef — {}", p.display()))
        .or_else(|| {
            launch.workspace.as_ref().map(|w| {
                let root = std::fs::canonicalize(w.root()).unwrap_or_else(|_| w.root().to_path_buf());
                let name = root
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| root.display().to_string());
                format!("Seef — {name}")
            })
        })
        .unwrap_or_else(|| "Seef IDE".to_string());

    tracing::info!(window_title = %title, "launching native gpui window");

    Application::new()
        .with_assets(icons::SeefAssetSource)
        .run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(title.into()),
                    ..Default::default()
                }),
                focus: true,
                show: true,
                window_min_size: Some(size(px(640.0), px(400.0))),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut view = WorkspaceView::new(
                        launch.initial_buffer,
                        launch.config,
                        launch.theme,
                        launch.event_bus,
                        launch.commands,
                        launch.syntax,
                        launch.workspace,
                        launch.lsp,
                        launch.terminal,
                        launch.git,
                        window,
                        cx,
                    );
                    view.set_factories(
                        launch.workspace_factory,
                        launch.git_factory,
                        launch.terminal_factory,
                    );
                    if let Some(store) = launch.session_store {
                        view.attach_session_store(store, window, cx);
                    }
                    if let Some(lp) = launch.language_packs {
                        view.attach_language_packs(lp, cx);
                    }
                    view
                })
            },
        );
        if let Err(err) = result {
            tracing::error!(error = %err, "failed to open seef window");
        }
        cx.activate(true);
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use gpui::{Keystroke, TestAppContext};
    use seef_api::{
        BufferId, CommandRegistry, Config, CoreEvent, EventBus, FileEntry, FlumeEventBus,
        LineEnding, Position, SearchMatch, TextSnapshot, Theme, WorkspaceProvider,
    };
    use seef_core::{CursorMotion, TextBuffer};

    use crate::input::{EditorAction, map_keystroke_to_action, map_keystroke_with_keymaps};

    use super::*;

    fn test_harness() -> (Arc<dyn EventBus>, Arc<CommandRegistry>, Config, Theme) {
        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let commands = Arc::new(CommandRegistry::new(Arc::clone(&bus)));
        (bus, commands, Config::default(), Theme::default())
    }

    struct StubWorkspace {
        root: PathBuf,
        entries: Vec<FileEntry>,
    }

    impl WorkspaceProvider for StubWorkspace {
        fn root(&self) -> &Path {
            &self.root
        }

        fn list_entries(&self) -> anyhow::Result<Vec<FileEntry>> {
            Ok(self.entries.clone())
        }

        fn fuzzy_find(&self, query: &str, limit: usize) -> anyhow::Result<Vec<FileEntry>> {
            Ok(self
                .entries
                .iter()
                .filter(|e| {
                    !e.is_dir
                        && e.relative_path
                            .to_string_lossy()
                            .to_ascii_lowercase()
                            .contains(&query.to_ascii_lowercase())
                })
                .take(limit)
                .cloned()
                .collect())
        }

        fn search_text(&self, query: &str, max_results: usize) -> anyhow::Result<Vec<SearchMatch>> {
            Ok((0..1)
                .take(max_results)
                .map(|_| SearchMatch {
                    path: self.root.join("main.rs"),
                    line: 0,
                    col: 0,
                    line_text: format!("matched {query}"),
                })
                .collect())
        }
    }

    #[gpui::test]
    fn test_editor_view_initialization_and_virtualized_cache(cx: &mut TestAppContext) {
        let (bus, commands, config, theme) = test_harness();
        let content = (0..100)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let buf = TextBuffer::from_str(BufferId(1), &content, LineEnding::Lf);

        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            EditorView::new(buf, config, theme, bus, commands, window, cx)
        });

        view.update(visual_cx, |view, _cx| {
            let first = view.visible_lines_cached(0..3);
            assert_eq!(first, vec!["line 0", "line 1", "line 2"]);
            let within_overscan = view.visible_lines_cached(3..6);
            assert_eq!(within_overscan, vec!["line 3", "line 4", "line 5"]);
        });
    }

    #[gpui::test]
    fn test_editor_view_typing_navigation_and_undo_redo(cx: &mut TestAppContext) {
        let (bus, commands, config, theme) = test_harness();
        let buf = TextBuffer::from_str(BufferId(2), "abc", LineEnding::Lf);

        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            EditorView::new(buf, config, theme, bus, commands, window, cx)
        });

        visual_cx.simulate_keystrokes("end ! enter x y backspace");
        view.read_with(visual_cx, |v, _| {
            assert_eq!(v.buffer().snapshot().text(), "abc!\nx");
            assert_eq!(v.buffer().primary_position(), Position { line: 1, col: 1 });
        });

        visual_cx.simulate_keystrokes("shift-left backspace");
        view.read_with(visual_cx, |v, _| {
            assert_eq!(v.buffer().snapshot().text(), "abc!\n");
            assert_eq!(v.buffer().primary_position(), Position { line: 1, col: 0 });
        });

        view.update(visual_cx, |v, cx| {
            v.handle_action(EditorAction::Undo, cx);
            assert_eq!(v.buffer().snapshot().text(), "abc!\nx");
            v.handle_action(EditorAction::Redo, cx);
            assert_eq!(v.buffer().snapshot().text(), "abc!\n");
            v.handle_action(
                EditorAction::Move {
                    motion: CursorMotion::DocumentStart,
                    extend: false,
                },
                cx,
            );
            assert_eq!(v.buffer().primary_position(), Position { line: 0, col: 0 });
        });
    }

    #[gpui::test]
    fn test_editor_view_primary_save_off_main_thread(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("seef_ui_save_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("sample.txt");
        std::fs::write(&file_path, b"hello\r\nworld").unwrap();

        let (bus, commands, config, theme) = test_harness();
        let rx = bus.subscribe();
        let buf = TextBuffer::open_file(BufferId(3), &file_path, LineEnding::Lf).unwrap();

        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            EditorView::new(buf, config, theme, Arc::clone(&bus), commands, window, cx)
        });

        let mut gpui_mods = gpui::Modifiers::default();
        #[cfg(target_os = "macos")]
        {
            gpui_mods.platform = true;
        }
        #[cfg(not(target_os = "macos"))]
        {
            gpui_mods.control = true;
        }
        let save_ks = Keystroke {
            modifiers: gpui_mods,
            key: "s".to_string(),
            key_char: None,
        };
        let mapped = map_keystroke_to_action(&save_ks, 4, true);
        assert_eq!(mapped, Some(EditorAction::Save));

        view.update(visual_cx, |v, cx| {
            v.handle_action(EditorAction::InsertText("!".to_string()), cx);
            assert!(v.buffer().is_dirty());
            v.handle_action(mapped.unwrap(), cx);
        });

        cx.run_until_parked();

        view.read_with(cx, |v, _| {
            assert!(!v.buffer().is_dirty());
            assert!(v.status_message().starts_with("Saved "));
        });
        assert_eq!(std::fs::read(&file_path).unwrap(), b"!hello\r\nworld");

        let mut saw_saved = false;
        while let Ok(ev) = rx.try_recv() {
            if let CoreEvent::BufferSaved { id, path } = ev
                && id == BufferId(3)
                && path == file_path
            {
                saw_saved = true;
            }
        }
        assert!(saw_saved, "expected CoreEvent::BufferSaved");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn test_editor_view_event_bus_triggers_redraw(cx: &mut TestAppContext) {
        let (bus, commands, config, theme) = test_harness();
        let buf = TextBuffer::from_str(BufferId(7), "line0", LineEnding::Lf);

        let (view, _visual_cx) = cx.add_window_view(|window, cx| {
            EditorView::new(buf, config, theme, Arc::clone(&bus), commands, window, cx)
        });

        let before = view.read_with(cx, |v, _| v.event_redraw_count());
        bus.publish(CoreEvent::SyntaxUpdated {
            id: BufferId(7),
            revision: seef_api::Revision(0),
        });
        cx.run_until_parked();

        let after = view.read_with(cx, |v, _| v.event_redraw_count());
        assert!(after > before, "expected EventBus event to trigger view update");
    }

    #[test]
    fn test_altgr_ctrl_alt_printable_key_char_mapping_and_custom_keymaps() {
        let altgr_mods = gpui::Modifiers {
            control: true,
            alt: true,
            shift: false,
            platform: false,
            function: false,
        };
        let at_ks = Keystroke {
            modifiers: altgr_mods,
            key: "q".to_string(),
            key_char: Some("@".to_string()),
        };
        assert_eq!(
            map_keystroke_to_action(&at_ks, 4, true),
            Some(EditorAction::InsertText("@".to_string()))
        );

        let mut cfg = Config::default();
        cfg.keymaps
            .insert("palette.open".to_string(), "primary+shift+p".to_string());
        let mut gpui_mods = gpui::Modifiers {
            shift: true,
            ..Default::default()
        };
        #[cfg(target_os = "macos")]
        {
            gpui_mods.platform = true;
        }
        #[cfg(not(target_os = "macos"))]
        {
            gpui_mods.control = true;
        }
        let palette_ks = Keystroke {
            modifiers: gpui_mods,
            key: "p".to_string(),
            key_char: None,
        };
        assert_eq!(
            map_keystroke_with_keymaps(&palette_ks, 4, true, &cfg.keymaps),
            Some(EditorAction::ToggleCommandPalette)
        );
    }

    #[gpui::test]
    fn test_workspace_view_tabs_splits_overlays_and_theme_reload(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("seef_ui_ws_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file_a = dir.join("main.rs");
        let file_b = dir.join("lib.rs");
        std::fs::write(&file_a, "fn main() {}\n").unwrap();
        std::fs::write(&file_b, "pub fn lib() {}\n").unwrap();

        let (bus, commands, config, theme) = test_harness();
        let ws: Arc<dyn WorkspaceProvider> = Arc::new(StubWorkspace {
            root: dir.clone(),
            entries: vec![
                FileEntry {
                    path: file_a.clone(),
                    relative_path: PathBuf::from("main.rs"),
                    is_dir: false,
                    depth: 0,
                },
                FileEntry {
                    path: file_b.clone(),
                    relative_path: PathBuf::from("lib.rs"),
                    is_dir: false,
                    depth: 0,
                },
            ],
        });

        let buf = TextBuffer::open_file(BufferId(1), &file_a, LineEnding::Lf).unwrap();
        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            WorkspaceView::new(
                buf,
                config,
                theme,
                bus,
                commands,
                None,
                Some(ws),
                None,
                None,
                None,
                window,
                cx,
            )
        });

        view.update_in(visual_cx, |ws_view, window, cx| {
            assert_eq!(ws_view.tab_count(), 1);
            assert!(ws_view.sidebar_visible());
            ws_view.open_file_tab(file_b.clone(), window, cx).unwrap();
            assert_eq!(ws_view.tab_count(), 2);

            ws_view.toggle_split_pane(window, cx);
            assert!(ws_view.has_split_pane());

            ws_view.open_overlay(OverlayMode::FuzzyFinder, cx);
            ws_view.set_overlay_query("lib".to_string(), cx);
            assert_eq!(ws_view.overlay_result_count(), 1);

            ws_view.open_overlay(OverlayMode::ProjectSearch, cx);
            ws_view.set_overlay_query("fn".to_string(), cx);
            assert_eq!(ws_view.overlay_result_count(), 1);

            ws_view.set_theme(Theme::seef_light(), cx);
            assert_eq!(ws_view.theme().name, "seef-light");
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn test_line_number_gutter_sidebar_command_palette_and_keymap_reload(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct PaletteCmd(Arc<AtomicUsize>);
        impl seef_api::CommandHandler for PaletteCmd {
            fn id(&self) -> &'static str {
                "workspace.refresh"
            }
            fn execute(&self, _args: serde_json::Value) -> anyhow::Result<()> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        let (bus, commands, mut config, theme) = test_harness();
        let calls = Arc::new(AtomicUsize::new(0));
        commands.register(Arc::new(PaletteCmd(Arc::clone(&calls))));

        let buf = TextBuffer::from_str(BufferId(90), "a\nb\nc", LineEnding::Lf);
        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            WorkspaceView::new(
                buf,
                config.clone(),
                theme,
                bus,
                Arc::clone(&commands),
                None,
                None,
                None,
                None,
                None,
                window,
                cx,
            )
        });

        view.update_in(visual_cx, |ws_view, window, cx| {
            // Line number gutter config check
            let editor = ws_view.active_editor().unwrap().clone();
            assert!(editor.read(cx).config().editor.show_line_numbers);

            // Sidebar toggle
            assert!(!ws_view.sidebar_visible());
            ws_view.handle_workspace_action(EditorAction::ToggleSidebar, window, cx);
            assert!(ws_view.sidebar_visible());

            // Command Palette filters & dispatch
            ws_view.open_overlay(OverlayMode::CommandPalette, cx);
            ws_view.set_overlay_query("refresh".to_string(), cx);
            assert_eq!(ws_view.overlay_result_count(), 1);
            commands.dispatch_default("workspace.refresh").unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), 1);

            // Live keymap reload
            config
                .keymaps
                .insert("workspace.refresh".to_string(), "primary+r".to_string());
            editor.update(cx, |ed, cx| ed.set_config(config.clone(), cx));
            let mut mods = gpui::Modifiers::default();
            #[cfg(target_os = "macos")]
            {
                mods.platform = true;
            }
            #[cfg(not(target_os = "macos"))]
            {
                mods.control = true;
            }
            let ks = Keystroke {
                modifiers: mods,
                key: "r".to_string(),
                key_char: None,
            };
            assert_eq!(
                map_keystroke_with_keymaps(&ks, 4, true, &editor.read(cx).config().keymaps),
                Some(EditorAction::DispatchCommand("workspace.refresh".to_string()))
            );
        });
    }

    #[gpui::test]
    fn test_workspace_single_keystroke_no_double_typing(cx: &mut TestAppContext) {
        let (bus, commands, config, theme) = test_harness();
        let buf = TextBuffer::from_str(BufferId(101), "", LineEnding::Lf);

        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            WorkspaceView::new(
                buf, config, theme, bus, commands, None, None, None, None, None, window, cx,
            )
        });

        // Type into focused EditorView nested inside WorkspaceView; each keystroke must insert ONCE.
        visual_cx.simulate_keystrokes("h e l l o");
        view.read_with(visual_cx, |ws_view, cx| {
            let text = ws_view
                .active_editor()
                .expect("active editor")
                .read(cx)
                .buffer()
                .snapshot()
                .text();
            assert_eq!(text, "hello", "keystrokes must not be duplicated");
        });

        // Typing inside Quick Open overlay must NOT mutate the editor buffer.
        view.update_in(visual_cx, |ws_view, window, cx| {
            ws_view.open_overlay_focused(OverlayMode::FuzzyFinder, window, cx);
        });
        visual_cx.simulate_keystrokes("a b c escape");
        view.read_with(visual_cx, |ws_view, cx| {
            assert_eq!(ws_view.overlay_mode(), OverlayMode::None);
            let text = ws_view
                .active_editor()
                .expect("active editor")
                .read(cx)
                .buffer()
                .snapshot()
                .text();
            assert_eq!(text, "hello");
        });
    }

    struct FsStubWorkspace {
        root: PathBuf,
    }

    impl FsStubWorkspace {
        fn scan_entries(root: &Path) -> Vec<FileEntry> {
            let mut entries = Vec::new();
            fn walk(base: &Path, dir: &Path, depth: usize, out: &mut Vec<FileEntry>) {
                let Ok(rd) = std::fs::read_dir(dir) else {
                    return;
                };
                let mut items: Vec<_> = rd.flatten().collect();
                items.sort_by_key(|e| (!e.path().is_dir(), e.file_name()));
                for item in items {
                    let path = item.path();
                    let is_dir = path.is_dir();
                    let rel = path.strip_prefix(base).unwrap_or(&path).to_path_buf();
                    out.push(FileEntry {
                        path: path.clone(),
                        relative_path: rel,
                        is_dir,
                        depth,
                    });
                    if is_dir {
                        walk(base, &path, depth + 1, out);
                    }
                }
            }
            walk(root, root, 0, &mut entries);
            entries
        }
    }

    impl WorkspaceProvider for FsStubWorkspace {
        fn root(&self) -> &Path {
            &self.root
        }

        fn list_entries(&self) -> anyhow::Result<Vec<FileEntry>> {
            Ok(Self::scan_entries(&self.root))
        }

        fn fuzzy_find(&self, query: &str, limit: usize) -> anyhow::Result<Vec<FileEntry>> {
            Ok(Self::scan_entries(&self.root)
                .into_iter()
                .filter(|e| {
                    !e.is_dir
                        && e.relative_path
                            .to_string_lossy()
                            .to_ascii_lowercase()
                            .contains(&query.to_ascii_lowercase())
                })
                .take(limit)
                .collect())
        }

        fn search_text(&self, _query: &str, _max_results: usize) -> anyhow::Result<Vec<SearchMatch>> {
            Ok(Vec::new())
        }

        fn create_file(&self, rel_path: &Path) -> anyhow::Result<PathBuf> {
            let full = self.root.join(rel_path);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&full, "")?;
            Ok(full)
        }

        fn create_dir(&self, rel_path: &Path) -> anyhow::Result<PathBuf> {
            let full = self.root.join(rel_path);
            std::fs::create_dir_all(&full)?;
            Ok(full)
        }

        fn list_dir(
            &self,
            rel_dir: &Path,
            include_hidden: bool,
            _include_ignored: bool,
        ) -> anyhow::Result<Vec<FileEntry>> {
            let target = if rel_dir.as_os_str().is_empty() {
                self.root.clone()
            } else {
                self.root.join(rel_dir)
            };
            let rel_base = target
                .strip_prefix(&self.root)
                .unwrap_or(Path::new(""))
                .to_path_buf();
            let depth = rel_base.components().count();
            let mut items: Vec<_> = std::fs::read_dir(&target)?.flatten().collect();
            items.sort_by_key(|e| (!e.path().is_dir(), e.file_name()));
            let mut out = Vec::new();
            for item in items {
                let name = item.file_name();
                if !include_hidden && name.to_string_lossy().starts_with('.') {
                    continue;
                }
                let path = item.path();
                let is_dir = path.is_dir();
                let relative_path = if rel_base.as_os_str().is_empty() {
                    PathBuf::from(&name)
                } else {
                    rel_base.join(&name)
                };
                out.push(FileEntry {
                    path,
                    relative_path,
                    is_dir,
                    depth,
                });
            }
            Ok(out)
        }
    }

    #[gpui::test]
    fn test_workspace_explorer_create_file_and_folder_and_switch_workspace(cx: &mut TestAppContext) {
        let dir_a = std::env::temp_dir().join(format!("seef_ui_exp_a_{}", std::process::id()));
        let dir_b = std::env::temp_dir().join(format!("seef_ui_exp_b_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(dir_b.join("notes.txt"), "hello from b\n").unwrap();

        let (bus, commands, config, theme) = test_harness();
        let ws_a: Arc<dyn WorkspaceProvider> = Arc::new(FsStubWorkspace {
            root: dir_a.clone(),
        });
        let ws_factory: WorkspaceFactory =
            Arc::new(|root| Arc::new(FsStubWorkspace { root }) as Arc<dyn WorkspaceProvider>);

        let buf = TextBuffer::from_str(BufferId(200), "", LineEnding::Lf);
        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            let mut ws_view = WorkspaceView::new(
                buf,
                config,
                theme,
                bus,
                commands,
                None,
                Some(ws_a),
                None,
                None,
                None,
                window,
                cx,
            );
            ws_view.set_factories(Some(ws_factory), None, None);
            ws_view
        });

        // Create a folder via inline prompt
        view.update_in(visual_cx, |ws_view, window, cx| {
            ws_view.start_inline_prompt(InlinePromptKind::NewFolder, window, cx);
            assert!(ws_view.inline_prompt_active());
        });
        visual_cx.simulate_keystrokes("s r c enter");
        assert!(dir_a.join("src").is_dir());

        // Create a file inside the newly selected folder via inline prompt
        view.update_in(visual_cx, |ws_view, window, cx| {
            ws_view.start_inline_prompt(InlinePromptKind::NewFile, window, cx);
        });
        visual_cx.simulate_keystrokes("a p p . r s enter");
        assert!(dir_a.join("src/app.rs").is_file());

        view.read_with(visual_cx, |ws_view, cx| {
            assert_eq!(ws_view.tab_count(), 2);
            let active_path = ws_view
                .active_editor()
                .and_then(|e| e.read(cx).buffer().path().cloned());
            assert_eq!(active_path, Some(dir_a.join("src/app.rs")));
        });

        // Close active tab and switch workspace to dir_b
        view.update_in(visual_cx, |ws_view, window, cx| {
            ws_view.close_tab(1, window, cx);
            assert_eq!(ws_view.tab_count(), 1);
            ws_view.switch_workspace(dir_b.clone(), window, cx);
            assert_eq!(ws_view.workspace_root(), Some(dir_b.clone()));
            assert_eq!(ws_view.visible_sidebar_count(), 1);
            assert_eq!(ws_view.tab_count(), 0);
        });

        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn test_embedded_svg_asset_source_loads_all_icons() {
        use gpui::AssetSource;
        let source = crate::icons::SeefAssetSource;
        assert_eq!(crate::icons::IconName::all().len(), 27);
        for &icon in crate::icons::IconName::all() {
            let bytes = source.load(icon.path()).unwrap().expect("embedded icon bytes");
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.contains("<svg"), "invalid SVG for {:?}", icon);
        }
        let listed = source.list("icons").unwrap();
        assert_eq!(listed.len(), 27);
    }

    #[gpui::test]
    fn pane_tree_collapses_empty_leaf_and_dirty_tab_prompts_modal(cx: &mut TestAppContext) {
        let (bus, commands, config, theme) = test_harness();
        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            let b1 = TextBuffer::from_str(BufferId(1), "one", LineEnding::Lf);
            EditorView::new(
                b1,
                config.clone(),
                theme.clone(),
                Arc::clone(&bus),
                Arc::clone(&commands),
                window,
                cx,
            )
        });

        visual_cx.update(|window, cx| {
            let mut tree = crate::tabs::PaneTree::new_single(view.clone());
            let root_pane = tree.active_pane();

            // Preview tab replaced by next preview tab, promoted on edit
            let preview_a = cx.new(|cx| {
                EditorView::new(
                    TextBuffer::from_str(BufferId(2), "a", LineEnding::Lf),
                    config.clone(),
                    theme.clone(),
                    Arc::clone(&bus),
                    Arc::clone(&commands),
                    window,
                    cx,
                )
            });
            let preview_b = cx.new(|cx| {
                EditorView::new(
                    TextBuffer::from_str(BufferId(3), "b", LineEnding::Lf),
                    config.clone(),
                    theme.clone(),
                    Arc::clone(&bus),
                    Arc::clone(&commands),
                    window,
                    cx,
                )
            });
            tree.open_in_pane(root_pane, preview_a, true);
            assert_eq!(tree.leaf(root_pane).unwrap().tabs.len(), 2);
            tree.open_in_pane(root_pane, preview_b.clone(), true);
            assert_eq!(tree.leaf(root_pane).unwrap().tabs.len(), 2); // replaced preview_a!

            // Split pane vertically via dock_tab_to_zone and verify auto-collapse when closed
            let new_pane =
                tree.split_pane(root_pane, crate::tabs::SplitAxis::Horizontal, preview_b.clone());
            assert_eq!(tree.leaf_ids().len(), 2);

            // Dirty tab close returns PendingClosePrompt instead of closing
            preview_b.update(cx, |ed, cx| {
                ed.handle_action(EditorAction::InsertText("!".into()), cx)
            });
            let prompt = tree.close_tab(new_pane, 0, false, cx);
            assert!(prompt.is_some());
            assert_eq!(tree.leaf_ids().len(), 2);

            // Force-closing collapses the empty non-root leaf back to 1 pane
            assert!(tree.close_tab(new_pane, 0, true, cx).is_none());
            assert_eq!(tree.leaf_ids().len(), 1);
        });
    }

    #[gpui::test]
    fn pane_tree_dock_zones_tab_context_actions_and_snapshot_roundtrip(cx: &mut TestAppContext) {
        use crate::tabs::{DropZone, PaneNode, PaneTree, SplitAxis, TabContextAction};

        let (bus, commands, config, theme) = test_harness();
        let ws_root = PathBuf::from("ws");
        let make_buf = |id: u64, rel: &str| {
            TextBuffer::new_with_path(BufferId(id), ws_root.join(rel), LineEnding::Lf)
        };

        let (ed1, visual_cx) = cx.add_window_view(|window, cx| {
            EditorView::new(
                make_buf(10, "src/one.rs"),
                config.clone(),
                theme.clone(),
                Arc::clone(&bus),
                Arc::clone(&commands),
                window,
                cx,
            )
        });

        visual_cx.update(|window, cx| {
            let mut new_ed = |id: u64, rel: &str, cx: &mut gpui::App| {
                cx.new(|cx| {
                    EditorView::new(
                        make_buf(id, rel),
                        config.clone(),
                        theme.clone(),
                        Arc::clone(&bus),
                        Arc::clone(&commands),
                        window,
                        cx,
                    )
                })
            };

            let ed2 = new_ed(11, "src/two.rs", cx);
            let ed3 = new_ed(12, "src/three.rs", cx);
            let ed4 = new_ed(13, "src/four.rs", cx);
            let ed5 = new_ed(14, "src/five.rs", cx);

            let mut tree = PaneTree::new_single(ed1.clone());
            let p1 = tree.active_pane();

            // Single-tab same-pane dock is a no-op
            tree.dock_tab_to_zone(p1, 0, p1, DropZone::Left);
            assert_eq!(tree.leaf_ids().len(), 1);

            // Add preview tab, promote it, add more tabs
            tree.open_in_pane(p1, ed2.clone(), true);
            assert!(tree.leaf(p1).unwrap().tabs[1].is_preview);
            tree.promote_preview(p1, 1);
            assert!(!tree.leaf(p1).unwrap().tabs[1].is_preview);

            tree.open_in_pane(p1, ed3.clone(), false);
            tree.open_in_pane(p1, ed4.clone(), false);
            tree.open_in_pane(p1, ed5.clone(), false);

            // TogglePin moves ed4 (idx 3) before non-pinned tabs (to idx 0) and sets is_pinned
            let (prompt, copied) =
                tree.apply_tab_context_action(p1, 3, TabContextAction::TogglePin, Some(&ws_root), cx);
            assert!(prompt.is_none());
            assert!(copied.is_none());
            assert!(tree.leaf(p1).unwrap().tabs[0].is_pinned);
            assert_eq!(tree.leaf(p1).unwrap().tabs[0].editor, ed4);

            // CopyPath and CopyRelativePath
            let (_, abs_path) =
                tree.apply_tab_context_action(p1, 0, TabContextAction::CopyPath, Some(&ws_root), cx);
            assert_eq!(
                abs_path,
                Some(ws_root.join("src/four.rs").to_string_lossy().into_owned())
            );
            let (_, rel_path) = tree.apply_tab_context_action(
                p1,
                0,
                TabContextAction::CopyRelativePath,
                Some(&ws_root),
                cx,
            );
            assert_eq!(
                rel_path,
                Some(PathBuf::from("src/four.rs").to_string_lossy().into_owned())
            );

            // Make ed2 dirty, then CloseSaved must preserve pinned (ed4) and dirty (ed2)
            ed2.update(cx, |ed, cx| {
                ed.handle_action(EditorAction::InsertText("x".into()), cx)
            });
            let (prompt, _) =
                tree.apply_tab_context_action(p1, 0, TabContextAction::CloseSaved, Some(&ws_root), cx);
            assert!(prompt.is_none());
            let remaining = &tree.leaf(p1).unwrap().tabs;
            assert_eq!(remaining.len(), 2);
            assert_eq!(remaining[0].editor, ed4);
            assert_eq!(remaining[1].editor, ed2);

            // Re-add ed1, ed3, ed5 to test CloseToRight and CloseOthers
            tree.open_in_pane(p1, ed1.clone(), false);
            tree.open_in_pane(p1, ed3.clone(), false);
            tree.open_in_pane(p1, ed5.clone(), false);
            // Tabs in p1: [ed4(pinned), ed2(dirty), ed1, ed3, ed5]
            let (prompt, _) =
                tree.apply_tab_context_action(p1, 2, TabContextAction::CloseToRight, Some(&ws_root), cx);
            assert!(prompt.is_none());
            assert_eq!(tree.leaf(p1).unwrap().tabs.len(), 3); // [ed4(pinned), ed2(dirty), ed1]

            // CloseOthers on ed1 (idx 2): keeps ed4(pinned) and ed1, prompts for dirty ed2!
            let (prompt, _) =
                tree.apply_tab_context_action(p1, 2, TabContextAction::CloseOthers, Some(&ws_root), cx);
            assert!(prompt.is_some());
            assert_eq!(tree.leaf(p1).unwrap().tabs.len(), 3);

            // Dock Left from same pane (splits Horizontal with source before dst)
            tree.dock_tab_to_zone(p1, 2, p1, DropZone::Left);
            let ids = tree.leaf_ids();
            assert_eq!(ids.len(), 2);
            let left_pane = ids[0];
            assert_ne!(left_pane, p1);
            assert_eq!(tree.leaf(left_pane).unwrap().tabs[0].editor, ed1);

            // Dock Right from left_pane to p1 -> creates right pane after p1 and collapses empty left_pane
            tree.dock_tab_to_zone(left_pane, 0, p1, DropZone::Right);
            let ids = tree.leaf_ids();
            assert_eq!(ids.len(), 2);
            assert_eq!(ids[0], p1);
            let right_pane = ids[1];

            // Dock Top from p1 (tab 1 = ed2) onto right_pane
            tree.dock_tab_to_zone(p1, 1, right_pane, DropZone::Top);
            let ids = tree.leaf_ids();
            assert_eq!(ids.len(), 3);

            // Dock Bottom from right_pane onto p1 (first add tab to right_pane)
            tree.open_in_pane(right_pane, ed3.clone(), false);
            tree.dock_tab_to_zone(right_pane, 1, p1, DropZone::Bottom);
            assert_eq!(tree.leaf_ids().len(), 4);

            // Verify root structure contains splits
            assert!(matches!(tree.root(), PaneNode::Split { axis: SplitAxis::Horizontal, .. }));

            // Dock Center moves tab into dst_pane and collapses empty source
            let top_pane = tree.leaf_ids()[2];
            tree.dock_tab_to_zone(top_pane, 0, p1, DropZone::Center);
            assert_eq!(tree.leaf_ids().len(), 3);

            // Snapshot roundtrip via serde_json
            let snap = tree.to_layout_snapshot(cx);
            let json = serde_json::to_string(&snap).unwrap();
            let decoded: seef_api::PaneLayoutSnapshot = serde_json::from_str(&json).unwrap();
            assert_eq!(snap, decoded);
        });
    }

    #[gpui::test]
    fn editor_caps_minified_line_shaping_and_shows_large_file_banner(cx: &mut TestAppContext) {
        let long_line = "a".repeat(25_000);
        let (display, omitted) = EditorView::truncated_line_display(&long_line, 10_000);
        assert_eq!(display.chars().count(), 10_000);
        assert_eq!(omitted, 15_000);

        // Multi-byte UTF-8 truncation must never split scalar boundaries.
        let utf8_line = "🦀🚀✨🔥".repeat(5);
        let (utf8_display, utf8_omitted) = EditorView::truncated_line_display(&utf8_line, 5);
        assert_eq!(utf8_display, "🦀🚀✨🔥🦀");
        assert_eq!(utf8_omitted, 15);

        let dir = std::env::temp_dir().join(format!("seef_ui_big_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("huge.log");
        std::fs::write(&file, "line 0\nline 1\n".repeat(100)).unwrap();

        let (bus, commands, config, theme) = test_harness();
        let buf =
            TextBuffer::open_file_with_thresholds(BufferId(700), &file, LineEnding::Lf, 100, 500)
                .unwrap();
        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            EditorView::new(buf, config, theme, bus, commands, window, cx)
        });

        view.update(visual_cx, |ed, cx| {
            assert_eq!(ed.file_tier(), seef_api::LargeFileTier::ReadOnlyStreaming);
            assert_eq!(
                ed.large_file_banner(),
                Some("Read-only streaming mode (>50 MB): edits disabled to protect memory")
            );
            // Tiered visible lines must read real lines from StreamingFileView, not empty Rope.
            assert_eq!(
                ed.visible_lines_cached(0..2),
                vec!["line 0".to_string(), "line 1".to_string()]
            );

            for action in [
                EditorAction::InsertText("blocked".into()),
                EditorAction::InsertNewline,
                EditorAction::InsertTab,
                EditorAction::Backspace,
                EditorAction::DeleteForward,
                EditorAction::Undo,
                EditorAction::Redo,
                EditorAction::Save,
            ] {
                ed.handle_action(action, cx);
                assert!(ed.status_message().contains("Read-only"));
            }
            assert!(!ed.buffer().is_dirty());
        });
        cx.run_until_parked();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn editor_large_editable_tier_inline_diff_and_provider_panic_isolation(
        cx: &mut TestAppContext,
    ) {
        use seef_api::{
            CompletionItem, Diagnostic, FoldRange, GitProvider, GitStatusSummary, GutterDiff,
            GutterDiffKind, HighlightSpan, HoverInfo, Location, LspProvider, SyntaxProvider,
            ToastLevel,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingSyntax(Arc<AtomicUsize>);
        impl SyntaxProvider for CountingSyntax {
            fn language_for_path(&self, _path: &Path) -> Option<String> {
                Some("Rust".into())
            }
            fn highlight_buffer(
                &self,
                _id: BufferId,
                _rev: seef_api::Revision,
                _path: Option<&Path>,
                _text: &str,
            ) -> Vec<HighlightSpan> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Vec::new()
            }
            fn folding_ranges(
                &self,
                _id: BufferId,
                _rev: seef_api::Revision,
                _path: Option<&Path>,
                _text: &str,
            ) -> Vec<FoldRange> {
                Vec::new()
            }
            fn on_buffer_edited(
                &self,
                _id: BufferId,
                _old_rev: seef_api::Revision,
                _new_rev: seef_api::Revision,
                _path: Option<&Path>,
                _edits: &[seef_api::TextEdit],
                _text: &str,
            ) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            fn clear_buffer(&self, _id: BufferId) {}
        }

        struct PanickingLsp;
        impl LspProvider for PanickingLsp {
            fn diagnostics(&self, _id: BufferId) -> Vec<Diagnostic> {
                panic!("lsp diagnostics panic");
            }
            fn all_diagnostics(&self) -> Vec<(BufferId, Vec<Diagnostic>)> {
                Vec::new()
            }
            fn notify_buffer_opened(&self, _id: BufferId, _path: PathBuf, _text: String) {}
            fn notify_buffer_changed(&self, _id: BufferId, _rev: seef_api::Revision, _text: String) {
                panic!("lsp changed panic");
            }
            fn notify_buffer_saved(&self, _id: BufferId, _path: PathBuf) {
                panic!("lsp saved panic");
            }
            fn notify_buffer_closed(&self, _id: BufferId) {}
            fn hover(&self, _id: BufferId, _pos: Position) -> anyhow::Result<Option<HoverInfo>> {
                Ok(None)
            }
            fn goto_definition(
                &self,
                _id: BufferId,
                _pos: Position,
            ) -> anyhow::Result<Vec<Location>> {
                Ok(Vec::new())
            }
            fn completions(
                &self,
                _id: BufferId,
                _pos: Position,
            ) -> anyhow::Result<Vec<CompletionItem>> {
                Ok(Vec::new())
            }
            fn active_servers(&self) -> Vec<String> {
                Vec::new()
            }
        }

        struct StubGit(Vec<GutterDiff>);
        impl GitProvider for StubGit {
            fn status_summary(&self) -> anyhow::Result<GitStatusSummary> {
                Ok(GitStatusSummary::default())
            }
            fn gutter_diffs(&self, _path: &Path, _text: &str) -> anyhow::Result<Vec<GutterDiff>> {
                Ok(self.0.clone())
            }
            fn stage_path(&self, _path: &Path) -> anyhow::Result<()> {
                Ok(())
            }
            fn unstage_path(&self, _path: &Path) -> anyhow::Result<()> {
                Ok(())
            }
        }

        let dir = std::env::temp_dir().join(format!("seef_ui_tiers_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let med_file = dir.join("medium.rs");
        std::fs::write(&med_file, "fn main() {}\n".repeat(20)).unwrap();

        let (bus, commands, config, theme) = test_harness();
        let syntax_calls = Arc::new(AtomicUsize::new(0));
        let syntax: Arc<dyn SyntaxProvider> = Arc::new(CountingSyntax(Arc::clone(&syntax_calls)));
        let lsp: Arc<dyn LspProvider> = Arc::new(PanickingLsp);
        let git: Arc<dyn GitProvider> = Arc::new(StubGit(vec![GutterDiff {
            line: 0,
            kind: GutterDiffKind::Modified,
        }]));

        // LargeEditable (>= 100 bytes, < 5000 bytes) skips Tree-sitter/LSP/Git and shows banner.
        let med_buf =
            TextBuffer::open_file_with_thresholds(BufferId(701), &med_file, LineEnding::Lf, 100, 5000)
                .unwrap();
        let (med_view, med_vcx) = cx.add_window_view(|window, cx| {
            EditorView::with_providers(
                med_buf,
                config.clone(),
                theme.clone(),
                Arc::clone(&bus),
                Arc::clone(&commands),
                Some(Arc::clone(&syntax)),
                Some(Arc::clone(&lsp)),
                Some(Arc::clone(&git)),
                window,
                cx,
            )
        });

        med_view.update(med_vcx, |ed, cx| {
            assert_eq!(ed.file_tier(), seef_api::LargeFileTier::LargeEditable);
            assert_eq!(
                ed.large_file_banner(),
                Some("Large file (>5 MB): Tree-sitter, LSP, Git gutter, and Minimap disabled for responsiveness")
            );
            assert!(ed.highlight_spans().is_empty());
            assert_eq!(syntax_calls.load(Ordering::SeqCst), 0);
            ed.handle_action(EditorAction::InsertText("// edit\n".into()), cx);
            assert_eq!(syntax_calls.load(Ordering::SeqCst), 0);
            assert!(ed.gutter_diffs().is_empty());
        });

        // Full tier with panicking LSP publishes NotificationToast(Warning) without crashing,
        // and inline diff toggles on/off cleanly.
        let small_file = dir.join("small.rs");
        std::fs::write(&small_file, "let x = 2;\n").unwrap();
        let rx = bus.subscribe();
        let small_buf =
            TextBuffer::open_file_with_thresholds(BufferId(702), &small_file, LineEnding::Lf, 1000, 5000)
                .unwrap();
        let (small_view, small_vcx) = cx.add_window_view(|window, cx| {
            EditorView::with_providers(
                small_buf,
                config,
                theme,
                Arc::clone(&bus),
                commands,
                Some(syntax),
                Some(lsp),
                Some(git),
                window,
                cx,
            )
        });
        small_vcx.run_until_parked();

        let mut saw_warning_toast = false;
        while let Ok(ev) = rx.try_recv() {
            if let CoreEvent::NotificationToast { level, .. } = ev
                && level == ToastLevel::Warning
            {
                saw_warning_toast = true;
            }
        }
        assert!(saw_warning_toast, "panicking LSP must publish Warning toast");

        small_view.update(small_vcx, |ed, cx| {
            assert_eq!(ed.file_tier(), seef_api::LargeFileTier::Full);
            assert_eq!(ed.large_file_banner(), None);
            assert!(!ed.is_inline_diff_enabled());
            ed.set_inline_diff_base(Some("let x = 1;\n".into()), cx);
            assert!(ed.is_inline_diff_enabled());
            assert_eq!(
                ed.inline_diff_marker_for_line(0),
                Some("- let x = 1;".to_string())
            );
            ed.set_inline_diff_base(None, cx);
            assert!(!ed.is_inline_diff_enabled());
            assert_eq!(ed.inline_diff_marker_for_line(0), None);

            // Exercise rendering with minimap + inline diff + truncated minified line with cursor past cap.
            ed.handle_action(
                EditorAction::InsertText("m".repeat(12_000)),
                cx,
            );
            ed.set_inline_diff_base(Some("let x = 1;\n".into()), cx);
        });
        cx.run_until_parked();

        // Also verify SyntaxProvider and GitProvider panics are isolated with Warning toasts.
        struct PanickingSyntax;
        impl SyntaxProvider for PanickingSyntax {
            fn language_for_path(&self, _path: &Path) -> Option<String> {
                panic!("syntax language panic");
            }
            fn highlight_buffer(
                &self,
                _id: BufferId,
                _rev: seef_api::Revision,
                _path: Option<&Path>,
                _text: &str,
            ) -> Vec<HighlightSpan> {
                panic!("syntax highlight panic");
            }
            fn folding_ranges(
                &self,
                _id: BufferId,
                _rev: seef_api::Revision,
                _path: Option<&Path>,
                _text: &str,
            ) -> Vec<FoldRange> {
                Vec::new()
            }
            fn on_buffer_edited(
                &self,
                _id: BufferId,
                _old_rev: seef_api::Revision,
                _new_rev: seef_api::Revision,
                _path: Option<&Path>,
                _edits: &[seef_api::TextEdit],
                _text: &str,
            ) {
                panic!("syntax edit panic");
            }
            fn clear_buffer(&self, _id: BufferId) {}
        }

        struct PanickingGit;
        impl GitProvider for PanickingGit {
            fn status_summary(&self) -> anyhow::Result<GitStatusSummary> {
                Ok(GitStatusSummary::default())
            }
            fn gutter_diffs(&self, _path: &Path, _text: &str) -> anyhow::Result<Vec<GutterDiff>> {
                panic!("git gutter panic");
            }
            fn stage_path(&self, _path: &Path) -> anyhow::Result<()> {
                Ok(())
            }
            fn unstage_path(&self, _path: &Path) -> anyhow::Result<()> {
                Ok(())
            }
        }

        let (bus2, commands2, config2, theme2) = test_harness();
        let rx2 = bus2.subscribe();
        let panic_buf =
            TextBuffer::open_file_with_thresholds(BufferId(703), &small_file, LineEnding::Lf, 1000, 5000)
                .unwrap();
        let (panic_view, panic_vcx) = cx.add_window_view(|window, cx| {
            EditorView::with_providers(
                panic_buf,
                config2,
                theme2,
                Arc::clone(&bus2),
                commands2,
                Some(Arc::new(PanickingSyntax)),
                None,
                Some(Arc::new(PanickingGit)),
                window,
                cx,
            )
        });
        panic_view.update(panic_vcx, |ed, cx| {
            assert_eq!(ed.language_label(), "Plain Text");
            assert!(ed.highlight_spans().is_empty());
            ed.handle_action(EditorAction::InsertText("x".into()), cx);
        });
        cx.run_until_parked();
        let mut toast_count = 0usize;
        let mut saw_git_toast = false;
        while let Ok(ev) = rx2.try_recv() {
            if let CoreEvent::NotificationToast { level, message } = ev
                && level == ToastLevel::Warning
            {
                if message.contains("Git") {
                    saw_git_toast = true;
                }
                toast_count += 1;
            }
        }
        assert!(saw_git_toast, "expected Git Warning toast from async gutter_diffs");
        assert!(
            toast_count >= 3,
            "expected Warning toasts for panicking Git & Syntax providers, got {toast_count}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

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

        // ProjectTree initially shows only root children (`src`) until expanded
        let tree_rows = state.compute_rows(
            &ws,
            &[seef_api::GitFileStatus {
                relative_path: PathBuf::from("src/main/java/App.java"),
                staged: None,
                worktree: Some(seef_api::GitFileStatusKind::Modified),
            }],
            &[(dir.join("src/main/java/App.java"), true, true)],
        );
        assert_eq!(tree_rows.len(), 1);
        assert_eq!(tree_rows[0].display_label, "src");
        assert!(tree_rows[0].has_error);
        assert!(tree_rows[0].has_warning);
        assert_eq!(
            tree_rows[0].git_badge,
            Some(seef_api::GitFileStatusKind::Modified)
        );

        // Compact folders collapses src -> main -> java into one row
        state.set_view_mode(crate::explorer::ExplorerViewMode::CompactFolders);
        let compact_rows =
            state.compute_rows(&ws, &[], &[(dir.join("src/main/java/App.java"), true, false)]);
        assert!(
            compact_rows
                .iter()
                .any(|r| r.display_label == "src/main/java" && r.has_error)
        );

        // Expanding the compacted folder lazily reveals App.java
        state.toggle_expand(&ws, Path::new("src/main/java"));
        assert!(state.is_expanded(Path::new("src/main/java")));
        let expanded_compact = state.compute_rows(&ws, &[], &[]);
        assert!(
            expanded_compact
                .iter()
                .any(|r| r.display_label == "App.java" && r.depth == 1)
        );

        // ChangedFiles lists modified files with git badges
        state.set_view_mode(crate::explorer::ExplorerViewMode::ChangedFiles);
        let changed_rows = state.compute_rows(
            &ws,
            &[seef_api::GitFileStatus {
                relative_path: PathBuf::from("src/main/java/App.java"),
                staged: None,
                worktree: Some(seef_api::GitFileStatusKind::Added),
            }],
            &[],
        );
        assert_eq!(changed_rows.len(), 1);
        assert_eq!(
            changed_rows[0].git_badge,
            Some(seef_api::GitFileStatusKind::Added)
        );

        // FlatPackage groups files cleanly by parent folder/package path
        state.set_view_mode(crate::explorer::ExplorerViewMode::FlatPackage);
        let flat_rows = state.compute_rows(&ws, &[], &[]);
        assert!(
            flat_rows
                .iter()
                .any(|r| r.is_dir && r.display_label == "src/main/java")
        );
        assert!(
            flat_rows
                .iter()
                .any(|r| !r.is_dir && r.display_label == "App.java")
        );

        // Outline mode delegates cleanly to outline symbols
        state.set_outline_symbols(
            Some(dir.join("src/main/java/App.java")),
            vec![seef_api::DocumentSymbol {
                name: "App".to_string(),
                kind: seef_api::SymbolKind::Class,
                range: Position { line: 0, col: 0 }..Position { line: 3, col: 1 },
                children: vec![seef_api::DocumentSymbol {
                    name: "main".to_string(),
                    kind: seef_api::SymbolKind::Method,
                    range: Position { line: 1, col: 4 }..Position { line: 2, col: 5 },
                    children: Vec::new(),
                }],
            }],
        );
        state.set_view_mode(crate::explorer::ExplorerViewMode::Outline);
        let outline_rows = state.compute_rows(&ws, &[], &[]);
        assert_eq!(outline_rows.len(), 2);
        assert_eq!(outline_rows[0].display_label, "App");
        assert_eq!(outline_rows[0].depth, 0);
        assert_eq!(outline_rows[1].display_label, "main");
        assert_eq!(outline_rows[1].depth, 1);

        // invalidate_and_reload_expanded re-reads root and expanded dirs only
        state.set_view_mode(crate::explorer::ExplorerViewMode::CompactFolders);
        std::fs::write(dir.join("src/main/java/Helper.java"), "").unwrap();
        state.invalidate_and_reload_expanded(&ws);
        let reloaded = state.compute_rows(&ws, &[], &[]);
        assert!(reloaded.iter().any(|r| r.display_label == "Helper.java"));

        // Collapse all resets expanded state
        state.collapse_all();
        assert!(!state.is_expanded(Path::new("src/main/java")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explorer_prefix_stripping_and_flat_package_root_isolation() {
        let base = std::env::temp_dir().join(format!("seef_ui_exp_reg_{}", std::process::id()));
        let dir = base.join("repo");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(dir.join("repo/src")).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("nested")).unwrap();
        std::fs::write(dir.join("root.txt"), "").unwrap();
        std::fs::write(dir.join("repo/src/lib.rs"), "").unwrap();
        std::fs::write(dir.join("src/lib.rs"), "").unwrap();
        std::fs::write(dir.join("nested/err.rs"), "").unwrap();

        let ws = FsStubWorkspace { root: dir.clone() };
        let mut state = crate::explorer::ExplorerState::new();
        state.load_root(&ws);

        // Regression 1: relative git status "repo/src/lib.rs" inside ".../repo" must NOT strip "repo/"
        state.toggle_expand(&ws, Path::new("src"));
        state.toggle_expand(&ws, Path::new("repo"));
        state.toggle_expand(&ws, Path::new("repo/src"));
        let tree_rows = state.compute_rows(
            &ws,
            &[seef_api::GitFileStatus {
                relative_path: PathBuf::from("repo/src/lib.rs"),
                staged: None,
                worktree: Some(seef_api::GitFileStatusKind::Modified),
            }],
            &[],
        );
        let src_lib = tree_rows
            .iter()
            .find(|r| r.relative_path == Path::new("src/lib.rs"))
            .expect("src/lib.rs row");
        assert_eq!(
            src_lib.git_badge, None,
            "repo/src/lib.rs badge must not leak onto src/lib.rs"
        );
        let repo_src_lib = tree_rows
            .iter()
            .find(|r| r.relative_path == Path::new("repo/src/lib.rs"))
            .expect("repo/src/lib.rs row");
        assert_eq!(
            repo_src_lib.git_badge,
            Some(seef_api::GitFileStatusKind::Modified)
        );

        // Regression 2: FlatPackage "(root)" must not inherit errors from "nested/err.rs"
        state.set_view_mode(crate::explorer::ExplorerViewMode::FlatPackage);
        let flat_rows = state.compute_rows(
            &ws,
            &[],
            &[(dir.join("nested/err.rs"), true, false)],
        );
        let root_group = flat_rows
            .iter()
            .find(|r| r.is_dir && r.display_label == "(root)")
            .expect("(root) package group");
        assert!(!root_group.has_error, "(root) must not inherit nested errors");
        let nested_group = flat_rows
            .iter()
            .find(|r| r.is_dir && r.display_label == "nested")
            .expect("nested package group");
        assert!(nested_group.has_error, "nested group must report nested/err.rs error");

        // Regression 1b: single-component absolute root (e.g. C:\repo or /repo) with relative "repo/src/lib.rs"
        let single_root = dir.ancestors().last().unwrap().join("repo");
        struct SingleComponentWs(PathBuf);
        impl WorkspaceProvider for SingleComponentWs {
            fn root(&self) -> &Path {
                &self.0
            }
            fn list_entries(&self) -> anyhow::Result<Vec<FileEntry>> {
                Ok(Vec::new())
            }
            fn fuzzy_find(&self, _: &str, _: usize) -> anyhow::Result<Vec<FileEntry>> {
                Ok(Vec::new())
            }
            fn search_text(&self, _: &str, _: usize) -> anyhow::Result<Vec<SearchMatch>> {
                Ok(Vec::new())
            }
            fn list_dir(
                &self,
                rel_dir: &Path,
                _: bool,
                _: bool,
            ) -> anyhow::Result<Vec<FileEntry>> {
                let s = rel_dir.to_string_lossy().replace('\\', "/");
                let entries = match s.as_str() {
                    "" => vec![
                        FileEntry {
                            path: self.0.join("repo"),
                            relative_path: PathBuf::from("repo"),
                            is_dir: true,
                            depth: 0,
                        },
                        FileEntry {
                            path: self.0.join("src"),
                            relative_path: PathBuf::from("src"),
                            is_dir: true,
                            depth: 0,
                        },
                    ],
                    "src" => vec![FileEntry {
                        path: self.0.join("src/lib.rs"),
                        relative_path: PathBuf::from("src/lib.rs"),
                        is_dir: false,
                        depth: 1,
                    }],
                    "repo" => vec![FileEntry {
                        path: self.0.join("repo/src"),
                        relative_path: PathBuf::from("repo/src"),
                        is_dir: true,
                        depth: 1,
                    }],
                    "repo/src" => vec![FileEntry {
                        path: self.0.join("repo/src/lib.rs"),
                        relative_path: PathBuf::from("repo/src/lib.rs"),
                        is_dir: false,
                        depth: 2,
                    }],
                    _ => Vec::new(),
                };
                Ok(entries)
            }
        }
        let single_ws = SingleComponentWs(single_root);
        let mut single_state = crate::explorer::ExplorerState::new();
        single_state.load_root(&single_ws);
        single_state.toggle_expand(&single_ws, Path::new("src"));
        single_state.toggle_expand(&single_ws, Path::new("repo"));
        single_state.toggle_expand(&single_ws, Path::new("repo/src"));
        let single_rows = single_state.compute_rows(
            &single_ws,
            &[seef_api::GitFileStatus {
                relative_path: PathBuf::from("repo/src/lib.rs"),
                staged: None,
                worktree: Some(seef_api::GitFileStatusKind::Modified),
            }],
            &[],
        );
        let s_src_lib = single_rows
            .iter()
            .find(|r| r.relative_path == Path::new("src/lib.rs"))
            .expect("single_root src/lib.rs row");
        assert_eq!(
            s_src_lib.git_badge, None,
            "relative repo/src/lib.rs must not strip single-component root repo/"
        );
        let s_repo_lib = single_rows
            .iter()
            .find(|r| r.relative_path == Path::new("repo/src/lib.rs"))
            .expect("single_root repo/src/lib.rs row");
        assert_eq!(
            s_repo_lib.git_badge,
            Some(seef_api::GitFileStatusKind::Modified)
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn git_panel_refresh_stage_unstage_and_commit() {
        use std::sync::Mutex;

        struct MockGitPanelProvider {
            statuses: Mutex<Vec<seef_api::GitFileStatus>>,
            commits: Mutex<Vec<String>>,
        }

        impl seef_api::GitProvider for MockGitPanelProvider {
            fn status_summary(&self) -> anyhow::Result<seef_api::GitStatusSummary> {
                Ok(seef_api::GitStatusSummary::default())
            }
            fn gutter_diffs(
                &self,
                _path: &Path,
                _text: &str,
            ) -> anyhow::Result<Vec<seef_api::GutterDiff>> {
                Ok(Vec::new())
            }
            fn file_statuses(&self) -> anyhow::Result<Vec<seef_api::GitFileStatus>> {
                Ok(self.statuses.lock().unwrap().clone())
            }
            fn stage_path(&self, file_path: &Path) -> anyhow::Result<()> {
                let mut guard = self.statuses.lock().unwrap();
                for s in guard.iter_mut() {
                    if s.relative_path == file_path {
                        s.staged = s.worktree.take();
                    }
                }
                Ok(())
            }
            fn unstage_path(&self, file_path: &Path) -> anyhow::Result<()> {
                let mut guard = self.statuses.lock().unwrap();
                for s in guard.iter_mut() {
                    if s.relative_path == file_path {
                        s.worktree = s.staged.take();
                    }
                }
                Ok(())
            }
            fn commit_staged(&self, message: &str) -> anyhow::Result<String> {
                anyhow::ensure!(!message.trim().is_empty(), "empty commit message");
                let mut guard = self.statuses.lock().unwrap();
                let has_staged = guard.iter().any(|s| s.staged.is_some());
                anyhow::ensure!(has_staged, "nothing staged");
                guard.retain(|s| !(s.staged.is_some() && s.worktree.is_none()));
                for s in guard.iter_mut() {
                    s.staged = None;
                }
                self.commits.lock().unwrap().push(message.to_string());
                Ok("deadbeef".to_string())
            }
        }

        let git = MockGitPanelProvider {
            statuses: Mutex::new(vec![seef_api::GitFileStatus {
                relative_path: PathBuf::from("src/lib.rs"),
                staged: None,
                worktree: Some(seef_api::GitFileStatusKind::Modified),
            }]),
            commits: Mutex::new(Vec::new()),
        };

        let mut panel = crate::git_panel::GitPanelState::new();
        panel.refresh(Some(&git));
        assert_eq!(panel.worktree_entries().len(), 1);
        assert_eq!(panel.staged_entries().len(), 0);

        panel.stage(&git, Path::new("src/lib.rs")).unwrap();
        assert_eq!(panel.worktree_entries().len(), 0);
        assert_eq!(panel.staged_entries().len(), 1);

        panel.unstage(&git, Path::new("src/lib.rs")).unwrap();
        assert_eq!(panel.worktree_entries().len(), 1);
        assert_eq!(panel.staged_entries().len(), 0);

        panel.stage(&git, Path::new("src/lib.rs")).unwrap();
        panel.commit_message = "feat: test commit".to_string();
        let oid = panel.commit(&git).unwrap();
        assert_eq!(oid, "deadbeef");
        assert!(panel.commit_message.is_empty());
        assert!(panel.statuses.is_empty());
        assert!(panel.last_error.is_none());
    }

    #[test]
    fn outline_panel_refresh_and_flattened_rows_with_tiered_guard() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct StubOutlineSyntax {
            calls: AtomicUsize,
        }

        impl SyntaxProvider for StubOutlineSyntax {
            fn language_for_path(&self, _path: &Path) -> Option<String> {
                Some("Rust".to_string())
            }
            fn highlight_buffer(
                &self,
                _id: BufferId,
                _rev: seef_api::Revision,
                _path: Option<&Path>,
                _text: &str,
            ) -> Vec<seef_api::HighlightSpan> {
                Vec::new()
            }
            fn folding_ranges(
                &self,
                _id: BufferId,
                _rev: seef_api::Revision,
                _path: Option<&Path>,
                _text: &str,
            ) -> Vec<seef_api::FoldRange> {
                Vec::new()
            }
            fn document_symbols(
                &self,
                _id: BufferId,
                _rev: seef_api::Revision,
                _path: Option<&Path>,
                _text: &str,
            ) -> Vec<seef_api::DocumentSymbol> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                vec![seef_api::DocumentSymbol {
                    name: "Engine".to_string(),
                    kind: seef_api::SymbolKind::Struct,
                    range: Position { line: 0, col: 0 }..Position { line: 4, col: 1 },
                    children: vec![seef_api::DocumentSymbol {
                        name: "run".to_string(),
                        kind: seef_api::SymbolKind::Method,
                        range: Position { line: 2, col: 4 }..Position { line: 3, col: 5 },
                        children: Vec::new(),
                    }],
                }]
            }
            fn on_buffer_edited(
                &self,
                _id: BufferId,
                _old_rev: seef_api::Revision,
                _new_rev: seef_api::Revision,
                _path: Option<&Path>,
                _edits: &[seef_api::TextEdit],
                _text: &str,
            ) {
            }
            fn clear_buffer(&self, _id: BufferId) {}
        }

        let dir = std::env::temp_dir().join(format!("seef_ui_outline_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let small = dir.join("small.rs");
        std::fs::write(&small, "struct Engine {}\n").unwrap();
        let large = dir.join("large.rs");
        std::fs::write(&large, "fn a() {}\n".repeat(30)).unwrap();

        let syntax = StubOutlineSyntax {
            calls: AtomicUsize::new(0),
        };
        let mut outline = crate::outline_panel::OutlinePanelState::new();

        let small_buf =
            TextBuffer::open_file_with_thresholds(BufferId(801), &small, LineEnding::Lf, 1000, 5000)
                .unwrap();
        outline.refresh(Some(&syntax), Some(&small_buf));
        assert_eq!(syntax.calls.load(Ordering::SeqCst), 1);
        let rows = outline.flattened_rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "Engine");
        assert_eq!(rows[0].depth, 0);
        assert_eq!(rows[1].name, "run");
        assert_eq!(rows[1].depth, 1);
        assert_eq!(rows[1].line, 2);
        assert_eq!(rows[1].col, 4);

        // Tiered large file skips Full symbol extraction cleanly
        let large_buf =
            TextBuffer::open_file_with_thresholds(BufferId(802), &large, LineEnding::Lf, 50, 5000)
                .unwrap();
        outline.refresh(Some(&syntax), Some(&large_buf));
        assert_eq!(syntax.calls.load(Ordering::SeqCst), 1);
        assert!(outline.flattened_rows().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn test_workbench_docks_zen_mode_bottom_tabs_and_right_sidebar(cx: &mut TestAppContext) {
        let (bus, commands, config, theme) = test_harness();
        let buf = TextBuffer::from_str(BufferId(800), "fn main() {}\n", LineEnding::Lf);

        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            WorkspaceView::new(
                buf, config, theme, bus, commands, None, None, None, None, None, window, cx,
            )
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

    #[test]
    fn layout_dock_state_clamping_zen_and_api_roundtrip() {
        use crate::layout::{
            BOTTOM_MAX_HEIGHT, BOTTOM_MIN_HEIGHT, BottomDockTab, DockState, LEFT_MAX_WIDTH,
            LEFT_MIN_WIDTH, LeftSidebarTab, RIGHT_MAX_WIDTH, RIGHT_MIN_WIDTH, RightSidebarTab,
            adjust_split_ratios,
        };

        let mut dock = DockState::default();
        dock.set_left_width(10.0);
        assert!((dock.left_width - LEFT_MIN_WIDTH).abs() < f32::EPSILON);
        dock.set_left_width(2000.0);
        assert!((dock.left_width - LEFT_MAX_WIDTH).abs() < f32::EPSILON);
        dock.set_left_width(f32::NAN);
        assert!((dock.left_width - LEFT_MAX_WIDTH).abs() < f32::EPSILON);

        dock.set_right_width(20.0);
        assert!((dock.right_width - RIGHT_MIN_WIDTH).abs() < f32::EPSILON);
        dock.set_right_width(999.0);
        assert!((dock.right_width - RIGHT_MAX_WIDTH).abs() < f32::EPSILON);

        dock.set_bottom_height(10.0);
        assert!((dock.bottom_height - BOTTOM_MIN_HEIGHT).abs() < f32::EPSILON);
        dock.set_bottom_height(999.0);
        assert!((dock.bottom_height - BOTTOM_MAX_HEIGHT).abs() < f32::EPSILON);

        dock.left_tab = LeftSidebarTab::SourceControl;
        dock.right_tab = RightSidebarTab::Inspector;
        dock.bottom_tab = BottomDockTab::Problems;
        dock.bottom_visible = true;
        dock.bottom_maximized = true;

        let api = dock.to_api();
        let restored = DockState::from_api(&api);
        assert_eq!(restored.left_tab, LeftSidebarTab::SourceControl);
        assert_eq!(restored.right_tab, RightSidebarTab::Inspector);
        assert_eq!(restored.bottom_tab, BottomDockTab::Problems);
        assert!(restored.bottom_maximized);

        let mut ratios = vec![0.5, 0.5];
        adjust_split_ratios(&mut ratios, 0, 0.45);
        assert!((ratios[0] - 0.90).abs() < 1e-4);
        assert!((ratios[1] - 0.10).abs() < 1e-4);
    }

    #[gpui::test]
    fn workbench_bottom_tabs_maximize_minimap_compact_folders_and_toasts(cx: &mut TestAppContext) {
        use crate::layout::{BottomDockTab, LeftSidebarTab, RightSidebarTab};
        use seef_api::ToastLevel;

        let (bus, commands, config, theme) = test_harness();
        let buf = TextBuffer::from_str(BufferId(810), "fn demo() {}\n", LineEnding::Lf);

        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            WorkspaceView::new(
                buf,
                config,
                theme,
                Arc::clone(&bus),
                commands,
                None,
                None,
                None,
                None,
                None,
                window,
                cx,
            )
        });

        view.update_in(visual_cx, |ws, window, cx| {
            assert!(!ws.bottom_dock_visible());
            ws.set_bottom_dock_tab(BottomDockTab::Problems, window, cx);
            assert!(ws.bottom_dock_visible());
            assert_eq!(ws.bottom_dock_tab(), BottomDockTab::Problems);
            assert!(!ws.terminal_visible());

            ws.toggle_bottom_dock_maximized(cx);
            assert!(ws.bottom_dock_maximized());
            ws.toggle_bottom_dock_maximized(cx);
            assert!(!ws.bottom_dock_maximized());

            ws.set_right_sidebar_tab(RightSidebarTab::Inspector, cx);
            assert!(ws.right_sidebar_visible());
            assert_eq!(ws.right_sidebar_tab(), RightSidebarTab::Inspector);

            ws.set_left_sidebar_tab(LeftSidebarTab::SourceControl, cx);
            assert!(ws.sidebar_visible());
            assert_eq!(ws.left_sidebar_tab(), LeftSidebarTab::SourceControl);

            let minimap_before = ws
                .active_editor()
                .unwrap()
                .read(cx)
                .config()
                .editor
                .show_minimap;
            ws.handle_workspace_action(EditorAction::ToggleMinimap, window, cx);
            let minimap_after = ws
                .active_editor()
                .unwrap()
                .read(cx)
                .config()
                .editor
                .show_minimap;
            assert_ne!(minimap_before, minimap_after);

            ws.handle_workspace_action(EditorAction::ToggleCompactFolders, window, cx);
        });

        bus.publish(CoreEvent::NotificationToast {
            level: ToastLevel::Warning,
            message: "test toast".to_string(),
        });
        cx.run_until_parked();
        view.read_with(cx, |ws, _| {
            assert!(ws.toast_count() >= 1);
        });
    }

    #[gpui::test]
    fn workbench_session_restore_auto_save_and_streaming_cancel(cx: &mut TestAppContext) {
        use std::collections::HashMap;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicBool, Ordering};
        use seef_api::{SessionStore, WorkspaceSessionState};

        struct MemSessionStore {
            sessions: Mutex<HashMap<PathBuf, WorkspaceSessionState>>,
            recent: Mutex<Vec<PathBuf>>,
        }

        impl SessionStore for MemSessionStore {
            fn load_session(&self, root: &Path) -> WorkspaceSessionState {
                self.sessions
                    .lock()
                    .unwrap()
                    .get(root)
                    .cloned()
                    .unwrap_or_default()
            }
            fn save_session(&self, root: &Path, state: &WorkspaceSessionState) -> anyhow::Result<()> {
                self.sessions
                    .lock()
                    .unwrap()
                    .insert(root.to_path_buf(), state.clone());
                Ok(())
            }
            fn recent_workspaces(&self) -> Vec<PathBuf> {
                self.recent.lock().unwrap().clone()
            }
            fn record_recent_workspace(&self, root: &Path) -> anyhow::Result<()> {
                let mut rec = self.recent.lock().unwrap();
                rec.retain(|p| p != root);
                rec.insert(0, root.to_path_buf());
                Ok(())
            }
        }

        struct StreamingCancelWs {
            root: PathBuf,
            last_cancel: Mutex<Option<Arc<AtomicBool>>>,
        }

        impl WorkspaceProvider for StreamingCancelWs {
            fn root(&self) -> &Path {
                &self.root
            }
            fn list_entries(&self) -> anyhow::Result<Vec<FileEntry>> {
                FsStubWorkspace {
                    root: self.root.clone(),
                }
                .list_entries()
            }
            fn fuzzy_find(&self, query: &str, limit: usize) -> anyhow::Result<Vec<FileEntry>> {
                FsStubWorkspace {
                    root: self.root.clone(),
                }
                .fuzzy_find(query, limit)
            }
            fn search_text(&self, _: &str, _: usize) -> anyhow::Result<Vec<SearchMatch>> {
                Ok(Vec::new())
            }
            fn list_dir(
                &self,
                rel_dir: &Path,
                include_hidden: bool,
                include_ignored: bool,
            ) -> anyhow::Result<Vec<FileEntry>> {
                FsStubWorkspace {
                    root: self.root.clone(),
                }
                .list_dir(rel_dir, include_hidden, include_ignored)
            }
            fn stream_fuzzy_find(
                &self,
                query: &str,
                limit: usize,
            ) -> (flume::Receiver<Vec<FileEntry>>, Arc<AtomicBool>) {
                let (tx, rx) = flume::unbounded();
                let cancel = Arc::new(AtomicBool::new(false));
                *self.last_cancel.lock().unwrap() = Some(Arc::clone(&cancel));
                if let Ok(hits) = self.fuzzy_find(query, limit)
                    && !hits.is_empty()
                {
                    let _ = tx.send(hits);
                }
                (rx, cancel)
            }
        }

        let dir_a = std::env::temp_dir().join(format!("seef_ui_sess_a_{}", std::process::id()));
        let dir_b = std::env::temp_dir().join(format!("seef_ui_sess_b_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let file_a = dir_a.join("a.rs");
        let file_b = dir_b.join("b.rs");
        std::fs::write(&file_a, "fn a() {}\n").unwrap();
        std::fs::write(&file_b, "fn b() {}\n").unwrap();

        let (bus, commands, mut config, theme) = test_harness();
        config.editor.auto_save_delay_ms = Some(50);

        let store = Arc::new(MemSessionStore {
            sessions: Mutex::new(HashMap::new()),
            recent: Mutex::new(Vec::new()),
        });
        let ws_a_impl = Arc::new(StreamingCancelWs {
            root: dir_a.clone(),
            last_cancel: Mutex::new(None),
        });
        let ws_a: Arc<dyn WorkspaceProvider> = ws_a_impl.clone();
        let ws_factory: WorkspaceFactory =
            Arc::new(|root| Arc::new(FsStubWorkspace { root }) as Arc<dyn WorkspaceProvider>);

        let buf = TextBuffer::open_file_tiered(BufferId(820), &file_a, LineEnding::Lf).unwrap();
        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            let mut ws = WorkspaceView::new(
                buf,
                config,
                theme,
                Arc::clone(&bus),
                commands,
                None,
                Some(ws_a),
                None,
                None,
                None,
                window,
                cx,
            );
            ws.set_factories(Some(ws_factory), None, None);
            ws.attach_session_store(store.clone(), window, cx);
            ws
        });

        view.update_in(visual_cx, |ws, window, cx| {
            // Streaming FuzzyFinder cancellation when query changes
            ws.open_overlay(OverlayMode::FuzzyFinder, cx);
            ws.set_overlay_query("a".to_string(), cx);
            let first_cancel = ws_a_impl.last_cancel.lock().unwrap().clone().unwrap();
            assert!(!first_cancel.load(Ordering::Relaxed));
            ws.set_overlay_query("missing".to_string(), cx);
            assert!(first_cancel.load(Ordering::Relaxed));
            ws.open_overlay(OverlayMode::None, cx);

            // Resize & open right sidebar in dir_a -> persisted in SessionStore
            ws.toggle_right_sidebar(cx);
            ws.resize_left_sidebar(340.0, cx);

            // Switch to dir_b (clean), open file_b, then switch back to dir_a -> restores dock + a.rs!
            ws.switch_workspace(dir_b.clone(), window, cx);
            ws.open_file_tab(file_b.clone(), window, cx).unwrap();
            ws.switch_workspace(dir_a.clone(), window, cx);

            assert!(ws.right_sidebar_visible());
            assert!((ws.left_sidebar_width() - 340.0).abs() < f32::EPSILON);

            // afterDelay auto-save test
            let ed = ws.active_editor().unwrap().clone();
            ed.update(cx, |e, cx| {
                e.handle_action(EditorAction::InsertText("// autosaved\n".into()), cx);
                assert!(e.buffer().is_dirty());
            });
        });

        // Process CoreEvent::BufferEdited -> schedule auto-save timer, then advance simulated clock
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(60));
        cx.run_until_parked();
        let disk_text = std::fs::read_to_string(&file_a).unwrap();
        assert!(
            disk_text.contains("// autosaved"),
            "expected afterDelay auto-save to flush to disk, got: {disk_text:?}"
        );

        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[gpui::test]
    fn workbench_shortcuts_and_zen_chord(cx: &mut TestAppContext) {
        assert_eq!(
            crate::input::action_for_command_id("view.zen_mode"),
            EditorAction::ToggleZenMode
        );
        assert_eq!(
            crate::input::action_for_command_id("view.toggle_right_sidebar"),
            EditorAction::ToggleRightSidebar
        );
        assert_eq!(
            crate::input::action_for_command_id("view.toggle_bottom_dock"),
            EditorAction::ToggleBottomDock
        );
        assert_eq!(
            crate::input::action_for_command_id("view.toggle_minimap"),
            EditorAction::ToggleMinimap
        );
        assert_eq!(
            crate::input::action_for_command_id("explorer.compact_folders"),
            EditorAction::ToggleCompactFolders
        );

        let (bus, commands, config, theme) = test_harness();
        let buf = TextBuffer::from_str(BufferId(830), "hello", LineEnding::Lf);
        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            WorkspaceView::new(
                buf, config, theme, bus, commands, None, None, None, None, None, window, cx,
            )
        });

        #[cfg(target_os = "macos")]
        let chord_keys = "cmd-k z";
        #[cfg(not(target_os = "macos"))]
        let chord_keys = "ctrl-k z";

        visual_cx.simulate_keystrokes(chord_keys);
        view.read_with(visual_cx, |ws, cx| {
            assert!(ws.zen_mode(), "Primary+K Z chord should toggle Zen Mode");
            assert_eq!(
                ws.active_editor().unwrap().read(cx).buffer().snapshot().text(),
                "hello",
                "chord 'z' must not type into active editor"
            );
        });

        visual_cx.simulate_keystrokes(chord_keys);
        view.read_with(visual_cx, |ws, _| {
            assert!(!ws.zen_mode());
        });
    }

    #[gpui::test]
    fn workspace_multi_buffer_auto_save_does_not_cancel_earlier_buffer(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("seef_ui_multias_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file_a = dir.join("first.rs");
        let file_b = dir.join("second.rs");
        std::fs::write(&file_a, "fn first() {}\n").unwrap();
        std::fs::write(&file_b, "fn second() {}\n").unwrap();

        let (bus, commands, mut config, theme) = test_harness();
        config.editor.auto_save_delay_ms = Some(25);

        let buf_a = TextBuffer::open_file_tiered(BufferId(900), &file_a, LineEnding::Lf).unwrap();
        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            WorkspaceView::new(
                buf_a, config, theme, bus, commands, None, None, None, None, None, window, cx,
            )
        });

        view.update_in(visual_cx, |ws, window, cx| {
            ws.open_file_tab(file_b.clone(), window, cx).unwrap();
            let editors = ws.pane_tree().all_editors();
            assert_eq!(editors.len(), 2);
            let ed_a = editors[0].2.clone();
            let ed_b = editors[1].2.clone();

            ed_a.update(cx, |e, cx| {
                e.handle_action(EditorAction::InsertText("// edit a\n".into()), cx);
                assert!(e.buffer().is_dirty());
            });
            ed_b.update(cx, |e, cx| {
                e.handle_action(EditorAction::InsertText("// edit b\n".into()), cx);
                assert!(e.buffer().is_dirty());
            });
        });

        cx.run_until_parked();
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(35));
        cx.run_until_parked();

        view.read_with(cx, |ws, cx| {
            for (_, _, ed) in ws.pane_tree().all_editors() {
                assert!(
                    !ed.read(cx).buffer().is_dirty(),
                    "expected all auto-saved buffers to be clean"
                );
            }
        });
        let text_a = std::fs::read_to_string(&file_a).unwrap();
        let text_b = std::fs::read_to_string(&file_b).unwrap();
        assert!(text_a.contains("// edit a"), "first.rs was not saved: {text_a:?}");
        assert!(text_b.contains("// edit b"), "second.rs was not saved: {text_b:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn workspace_async_dirty_close_save_resolves_tab_by_entity_not_stale_index(
        cx: &mut TestAppContext,
    ) {
        let dir = std::env::temp_dir().join(format!("seef_ui_close_race_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file_clean = dir.join("clean.rs");
        let file_target = dir.join("target.rs");
        let file_keep = dir.join("keep.rs");
        std::fs::write(&file_clean, "fn clean() {}\n").unwrap();
        std::fs::write(&file_target, "fn target() {}\n").unwrap();
        std::fs::write(&file_keep, "fn keep() {}\n").unwrap();

        let (bus, commands, config, theme) = test_harness();
        let buf_clean =
            TextBuffer::open_file_tiered(BufferId(910), &file_clean, LineEnding::Lf).unwrap();
        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            WorkspaceView::new(
                buf_clean, config, theme, bus, commands, None, None, None, None, None, window, cx,
            )
        });

        view.update_in(visual_cx, |ws, window, cx| {
            ws.open_file_tab(file_target.clone(), window, cx).unwrap();
            ws.open_file_tab(file_keep.clone(), window, cx).unwrap();
            let editors = ws.pane_tree().all_editors();
            assert_eq!(editors.len(), 3);

            // Make index 1 (target.rs) and index 2 (keep.rs) dirty.
            editors[1].2.update(cx, |e, cx| {
                e.handle_action(EditorAction::InsertText("// saved target\n".into()), cx);
            });
            editors[2].2.update(cx, |e, cx| {
                e.handle_action(EditorAction::InsertText("// unsaved keep\n".into()), cx);
            });

            // Prompt dirty close on index 1 (target.rs), then start async save (clears modal).
            ws.close_tab(1, window, cx);
            ws.resolve_pending_close_save(window, cx);

            // While async write is in flight, close clean tab 0 so target shifts 1 -> 0 and keep shifts 2 -> 1!
            ws.close_tab(0, window, cx);
        });

        cx.run_until_parked();

        view.read_with(cx, |ws, cx| {
            assert_eq!(ws.tab_count(), 1, "only keep.rs should remain open");
            let remaining = ws.active_editor().unwrap().read(cx);
            assert_eq!(remaining.buffer().path(), Some(&file_keep));
            assert!(
                remaining.buffer().is_dirty(),
                "keep.rs must retain its unsaved edits"
            );
        });
        let target_disk = std::fs::read_to_string(&file_target).unwrap();
        assert!(
            target_disk.contains("// saved target"),
            "target.rs must have been saved: {target_disk:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn editor_inline_diff_marker_tracks_shifted_lines_on_insert_above(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("seef_ui_shifted_diff_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("shifted.rs");
        std::fs::write(&file, "header 1\nheader 2\nlet x = 2;\n").unwrap();

        let (bus, commands, config, theme) = test_harness();
        let buf = TextBuffer::open_file_tiered(BufferId(920), &file, LineEnding::Lf).unwrap();
        let (view, vcx) = cx.add_window_view(|window, cx| {
            EditorView::with_providers(
                buf, config, theme, bus, commands, None, None, None, window, cx,
            )
        });

        view.update(vcx, |ed, cx| {
            ed.set_inline_diff_base(Some("let x = 1;\n".into()), cx);
            assert_eq!(ed.inline_diff_marker_for_line(0), None);
            assert_eq!(ed.inline_diff_marker_for_line(1), None);
            assert_eq!(
                ed.inline_diff_marker_for_line(2),
                Some("- let x = 1;".to_string())
            );

            // Multi-line context + deletion + live edit shifting lines down
            ed.set_inline_diff_base(
                Some("header 1\nheader 2\ndeleted_old();\nlet x = 2;\nfooter();\n".into()),
                cx,
            );
            assert_eq!(
                ed.inline_diff_marker_for_line(2),
                Some("- deleted_old();".to_string())
            );
            assert_eq!(ed.inline_diff_marker_for_line(0), None);

            // Live edit at line 0 updates inline diff markers without resetting base
            ed.set_cursor_position(Position { line: 0, col: 0 }, cx);
            ed.handle_action(EditorAction::InsertText("// top\n".into()), cx);
            assert_eq!(
                ed.inline_diff_marker_for_line(3),
                Some("- deleted_old();".to_string())
            );
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn workspace_view_async_git_refresh_stage_unstage_commit_and_cached_display_name(
        cx: &mut TestAppContext,
    ) {
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use seef_api::{
            CompletionItem, Diagnostic, DiagnosticSeverity, GitFileStatus, GitFileStatusKind,
            GitProvider, GitStatusSummary, GutterDiff, HoverInfo, Location, LspProvider,
        };

        struct CountingAsyncGit {
            status_summary_calls: AtomicUsize,
            branch_name_calls: AtomicUsize,
            file_statuses_calls: AtomicUsize,
            statuses: Mutex<Vec<GitFileStatus>>,
        }

        impl GitProvider for CountingAsyncGit {
            fn status_summary(&self) -> anyhow::Result<GitStatusSummary> {
                self.status_summary_calls.fetch_add(1, Ordering::SeqCst);
                Ok(GitStatusSummary {
                    branch: Some("feat/async-git".to_string()),
                    changed_files: 1,
                    staged_files: 0,
                })
            }
            fn branch_name(&self) -> anyhow::Result<Option<String>> {
                self.branch_name_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Some("feat/async-git".to_string()))
            }
            fn gutter_diffs(&self, _path: &Path, _text: &str) -> anyhow::Result<Vec<GutterDiff>> {
                Ok(Vec::new())
            }
            fn file_statuses(&self) -> anyhow::Result<Vec<GitFileStatus>> {
                self.file_statuses_calls.fetch_add(1, Ordering::SeqCst);
                Ok(self.statuses.lock().unwrap().clone())
            }
            fn stage_path(&self, file_path: &Path) -> anyhow::Result<()> {
                let mut guard = self.statuses.lock().unwrap();
                for s in guard.iter_mut() {
                    if s.relative_path == file_path {
                        s.staged = s.worktree.take();
                    }
                }
                Ok(())
            }
            fn unstage_path(&self, file_path: &Path) -> anyhow::Result<()> {
                let mut guard = self.statuses.lock().unwrap();
                for s in guard.iter_mut() {
                    if s.relative_path == file_path {
                        s.worktree = s.staged.take();
                    }
                }
                Ok(())
            }
            fn commit_staged(&self, message: &str) -> anyhow::Result<String> {
                anyhow::ensure!(!message.trim().is_empty(), "empty commit message");
                let mut guard = self.statuses.lock().unwrap();
                let has_staged = guard.iter().any(|s| s.staged.is_some());
                anyhow::ensure!(has_staged, "nothing staged");
                guard.retain(|s| !(s.staged.is_some() && s.worktree.is_none()));
                Ok("abcdef123456".to_string())
            }
        }

        struct ErrorDiagLsp;
        impl LspProvider for ErrorDiagLsp {
            fn diagnostics(&self, _id: BufferId) -> Vec<Diagnostic> {
                vec![Diagnostic {
                    range: Position { line: 0, col: 0 }..Position { line: 0, col: 3 },
                    severity: DiagnosticSeverity::Error,
                    message: "err".to_string(),
                    source: None,
                }]
            }
            fn all_diagnostics(&self) -> Vec<(BufferId, Vec<Diagnostic>)> {
                Vec::new()
            }
            fn notify_buffer_opened(&self, _id: BufferId, _path: PathBuf, _text: String) {}
            fn notify_buffer_changed(&self, _id: BufferId, _rev: seef_api::Revision, _text: String) {}
            fn notify_buffer_saved(&self, _id: BufferId, _path: PathBuf) {}
            fn notify_buffer_closed(&self, _id: BufferId) {}
            fn hover(&self, _id: BufferId, _pos: Position) -> anyhow::Result<Option<HoverInfo>> {
                Ok(None)
            }
            fn goto_definition(&self, _id: BufferId, _pos: Position) -> anyhow::Result<Vec<Location>> {
                Ok(Vec::new())
            }
            fn completions(&self, _id: BufferId, _pos: Position) -> anyhow::Result<Vec<CompletionItem>> {
                Ok(Vec::new())
            }
            fn active_servers(&self) -> Vec<String> {
                Vec::new()
            }
        }

        let base = std::env::temp_dir().join(format!("seef_ui_async_git_{}", std::process::id()));
        let dir_a = base.join("ws_alpha");
        let dir_b = base.join("ws_beta");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let file_a = dir_a.join("lib.rs");
        std::fs::write(&file_a, "fn a() {}\n").unwrap();

        let (bus, commands, config, theme) = test_harness();
        let ws_a: Arc<dyn WorkspaceProvider> = Arc::new(FsStubWorkspace {
            root: dir_a.clone(),
        });
        let ws_factory: WorkspaceFactory =
            Arc::new(|root| Arc::new(FsStubWorkspace { root }) as Arc<dyn WorkspaceProvider>);
        let git_impl = Arc::new(CountingAsyncGit {
            status_summary_calls: AtomicUsize::new(0),
            branch_name_calls: AtomicUsize::new(0),
            file_statuses_calls: AtomicUsize::new(0),
            statuses: Mutex::new(vec![GitFileStatus {
                relative_path: PathBuf::from("lib.rs"),
                staged: None,
                worktree: Some(GitFileStatusKind::Modified),
            }]),
        });
        let git_provider: Arc<dyn GitProvider> = git_impl.clone();
        let lsp: Arc<dyn LspProvider> = Arc::new(ErrorDiagLsp);

        let buf = TextBuffer::open_file_tiered(BufferId(930), &file_a, LineEnding::Lf).unwrap();
        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            let mut ws = WorkspaceView::new(
                buf,
                config,
                theme,
                Arc::clone(&bus),
                commands,
                None,
                Some(ws_a),
                Some(lsp),
                None,
                Some(git_provider),
                window,
                cx,
            );
            // Construction must perform ZERO synchronous git walks or status_summary calls.
            assert_eq!(git_impl.branch_name_calls.load(Ordering::SeqCst), 0);
            assert_eq!(git_impl.file_statuses_calls.load(Ordering::SeqCst), 0);
            assert_eq!(git_impl.status_summary_calls.load(Ordering::SeqCst), 0);
            assert_eq!(ws.cached_git_branch(), None);
            assert!(ws.git_statuses().is_empty());
            ws.set_factories(Some(ws_factory), None, None);
            ws
        });

        view.read_with(visual_cx, |ws, _| {
            assert_eq!(ws.workspace_display_name(), "ws_alpha");
        });

        visual_cx.run_until_parked();

        // After async refresh completes: branch_name + file_statuses ran once, status_summary never called.
        assert_eq!(git_impl.branch_name_calls.load(Ordering::SeqCst), 1);
        assert_eq!(git_impl.file_statuses_calls.load(Ordering::SeqCst), 1);
        assert_eq!(git_impl.status_summary_calls.load(Ordering::SeqCst), 0);
        view.read_with(visual_cx, |ws, _| {
            assert_eq!(ws.cached_git_branch(), Some("feat/async-git"));
            assert_eq!(ws.cached_git_counts(), (1, 0));
            assert_eq!(ws.git_statuses().len(), 1);
            let row = ws
                .explorer_rows()
                .iter()
                .find(|r| r.relative_path == Path::new("lib.rs"))
                .expect("lib.rs row");
            assert!(row.has_error);
        });

        // WorkspaceFileChanged must preserve Explorer error badge via refresh_sidebar_with_diags.
        bus.publish(CoreEvent::WorkspaceFileChanged {
            path: file_a.clone(),
        });
        visual_cx.run_until_parked();
        view.read_with(visual_cx, |ws, _| {
            let row = ws
                .explorer_rows()
                .iter()
                .find(|r| r.relative_path == Path::new("lib.rs"))
                .expect("lib.rs row after watcher refresh");
            assert!(row.has_error, "watcher refresh must preserve diagnostic badge");
        });

        // Stage, unstage, re-stage, and commit all execute asynchronously via background_executor.
        view.update(visual_cx, |ws, cx| {
            ws.stage_git_path(PathBuf::from("lib.rs"), cx);
            // Must not mutate statuses synchronously on UI thread.
            assert_eq!(ws.cached_git_counts(), (1, 0));
        });
        visual_cx.run_until_parked();
        view.read_with(visual_cx, |ws, _| {
            assert_eq!(ws.cached_git_counts(), (0, 1));
        });

        view.update(visual_cx, |ws, cx| {
            ws.unstage_git_path(PathBuf::from("lib.rs"), cx);
        });
        visual_cx.run_until_parked();
        view.read_with(visual_cx, |ws, _| {
            assert_eq!(ws.cached_git_counts(), (1, 0));
        });

        view.update(visual_cx, |ws, cx| {
            ws.stage_git_path(PathBuf::from("lib.rs"), cx);
        });
        visual_cx.run_until_parked();

        view.update(visual_cx, |ws, cx| {
            ws.set_git_commit_message("feat: async commit".to_string());
            ws.commit_staged_changes(cx);
        });
        visual_cx.run_until_parked();
        view.read_with(visual_cx, |ws, _| {
            assert!(ws.git_commit_message().is_empty());
            assert_eq!(ws.cached_git_counts(), (0, 0));
            assert!(ws.git_statuses().is_empty());
        });

        // switch_workspace updates cached workspace_display_name.
        view.update_in(visual_cx, |ws, window, cx| {
            ws.switch_workspace(dir_b.clone(), window, cx);
            assert_eq!(ws.workspace_display_name(), "ws_beta");
        });
        cx.run_until_parked();
        assert_eq!(git_impl.status_summary_calls.load(Ordering::SeqCst), 0);

        let _ = std::fs::remove_dir_all(&base);
    }
}
