use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, ClickEvent, ClipboardItem, Context, DragMoveEvent, Entity,
    FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement, PathPromptOptions, Render, StatefulInteractiveElement, Styled,
    Task, UniformListScrollHandle, Window, canvas, div, px, relative, uniform_list,
};
use seef_api::{
    BufferId, CommandRegistry, Config, CoreEvent, Diagnostic, DiagnosticSeverity, EventBus,
    FileEntry, GitFileStatus, GitProvider, LanguagePackInfo, LanguagePackProvider, LargeFileTier,
    LineEnding, LspProvider, PackInstallState, PaneLayoutSnapshot, Position, SearchMatch,
    SessionStore, SyntaxProvider, TerminalProvider, Theme, ToastLevel, WorkspaceProvider,
    WorkspaceSessionState, platform,
};
use seef_core::TextBuffer;

use crate::editor_view::EditorView;
use crate::explorer::{
    ExplorerContextAction, ExplorerRow, ExplorerState, ExplorerViewMode, render_explorer_row,
};
use crate::extensions_panel::{ExtensionsFilterTab, ExtensionsPanelState, render_extension_row};
use crate::git_panel::{GitPanelState, render_git_status_row};
use crate::icons::{IconName, render_icon};
use crate::input::{
    EditorAction, action_for_command_id, extract_printable_char, map_keystroke_with_keymaps,
    to_api_modifiers,
};
use crate::layout::{
    BottomDockTab, DockState, LeftSidebarTab, RightSidebarTab, SashTarget, adjust_split_ratios,
};
use crate::outline_panel::{OutlinePanelState, render_outline_row};
use crate::tabs::{
    DropZone, PaneId, PaneNode, PaneTree, PendingClosePrompt, SplitAxis, TabContextAction,
};
use crate::theme::to_gpui_rgba;
use crate::{GitFactory, TerminalFactory, WorkspaceFactory};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayMode {
    None,
    CommandPalette,
    FuzzyFinder,
    ProjectSearch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlinePromptKind {
    NewFile,
    NewFolder,
}

#[derive(Debug, Clone)]
enum PromptTarget {
    NewFile { base_dir: Option<PathBuf> },
    NewFolder { base_dir: Option<PathBuf> },
    Rename { from_rel: PathBuf },
}

#[derive(Debug, Clone)]
struct InlinePrompt {
    target: PromptTarget,
    query: String,
    error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopMenu {
    None,
    File,
    Edit,
    View,
    WorkspaceSwitcher,
}

#[derive(Debug, Clone)]
struct TabContextMenuState {
    pane_id: PaneId,
    tab_index: usize,
}

#[derive(Debug, Clone)]
struct ExplorerContextMenuState {
    row: ExplorerRow,
}

#[derive(Debug, Clone)]
struct DraggedTab {
    pane_id: PaneId,
    tab_index: usize,
    label: String,
}

#[derive(Debug, Clone)]
struct DraggedExplorerPath {
    relative_path: PathBuf,
    label: String,
}

#[derive(Debug, Clone)]
struct SashDragStart {
    target: SashTarget,
    start_x: f32,
    start_y: f32,
    start_size: f32,
    start_ratios: Vec<f32>,
    container_extent: f32,
}

#[derive(Debug, Clone)]
struct ToastItem {
    id: u64,
    level: ToastLevel,
    message: String,
}

#[derive(Debug, Clone)]
struct ProblemEntry {
    path: Option<PathBuf>,
    buffer_id: BufferId,
    display_label: String,
    diagnostic: Diagnostic,
}

struct DragBadge {
    label: String,
    bg: gpui::Rgba,
    fg: gpui::Rgba,
    border: gpui::Rgba,
}

impl Render for DragBadge {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(self.bg)
            .border_1()
            .border_color(self.border)
            .text_xs()
            .text_color(self.fg)
            .child(self.label.clone())
    }
}

struct EmptyDragPreview;

impl Render for EmptyDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size(px(1.0))
    }
}

fn primary_key_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    }
}

fn compute_workspace_display_name(workspace: Option<&dyn WorkspaceProvider>) -> String {
    workspace
        .and_then(|w| {
            let root = w.root();
            let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
            canonical
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "No Folder".to_string())
}

pub struct WorkspaceView {
    pane_tree: PaneTree,
    dock: DockState,
    explorer: ExplorerState,
    explorer_rows: Vec<ExplorerRow>,
    selected_dir: Option<PathBuf>,
    git_panel: GitPanelState,
    cached_git_branch: Option<String>,
    cached_git_changed_count: usize,
    cached_git_staged_count: usize,
    git_refresh_gen: u64,
    _git_refresh_task: Option<Task<()>>,
    git_commit_in_flight: bool,
    workspace_display_name: String,
    outline_panel: OutlinePanelState,
    extensions_panel: ExtensionsPanelState,
    extensions_search_focused: bool,
    active_menu: TopMenu,
    tab_overflow_pane: Option<PaneId>,
    tab_context_menu: Option<TabContextMenuState>,
    explorer_context_menu: Option<ExplorerContextMenuState>,
    pending_close_prompt: Option<PendingClosePrompt>,
    sash_drag_start: Option<SashDragStart>,
    split_extents: Rc<RefCell<HashMap<Vec<usize>, f32>>>,
    terminal_focused: bool,
    terminal_error: Option<String>,
    sidebar_search_query: String,
    sidebar_search_focused: bool,
    sidebar_search_results: Vec<SearchMatch>,
    git_commit_focused: bool,
    overlay_mode: OverlayMode,
    overlay_query: String,
    overlay_selected: usize,
    palette_results: Vec<String>,
    fuzzy_results: Vec<FileEntry>,
    search_results: Vec<SearchMatch>,
    fuzzy_cancel: Option<Arc<AtomicBool>>,
    _fuzzy_task: Option<Task<()>>,
    inline_prompt: Option<InlinePrompt>,
    pending_k_chord: bool,
    toasts: Vec<ToastItem>,
    next_toast_id: u64,
    output_log: Vec<String>,
    status_notice: Option<String>,
    recent_workspaces: Vec<PathBuf>,
    has_explicit_initial_file: bool,
    config: Config,
    theme: Theme,
    event_bus: Arc<dyn EventBus>,
    commands: Arc<CommandRegistry>,
    syntax: Option<Arc<dyn SyntaxProvider>>,
    workspace: Option<Arc<dyn WorkspaceProvider>>,
    lsp: Option<Arc<dyn LspProvider>>,
    terminal: Option<Arc<dyn TerminalProvider>>,
    git: Option<Arc<dyn GitProvider>>,
    language_packs: Option<Arc<dyn LanguagePackProvider>>,
    session_store: Option<Arc<dyn SessionStore>>,
    workspace_factory: Option<WorkspaceFactory>,
    git_factory: Option<GitFactory>,
    terminal_factory: Option<TerminalFactory>,
    next_buffer_id: u64,
    focus_handle: FocusHandle,
    sidebar_scroll: UniformListScrollHandle,
    search_sidebar_scroll: UniformListScrollHandle,
    extensions_scroll: UniformListScrollHandle,
    right_scroll: UniformListScrollHandle,
    bottom_scroll: UniformListScrollHandle,
    overlay_scroll: UniformListScrollHandle,
    _event_task: Task<()>,
    _dialog_task: Option<Task<()>>,
    _terminal_poll_task: Option<Task<()>>,
    _auto_save_tasks: HashMap<BufferId, Task<()>>,
}

impl WorkspaceView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        initial_buffer: TextBuffer,
        config: Config,
        theme: Theme,
        event_bus: Arc<dyn EventBus>,
        commands: Arc<CommandRegistry>,
        syntax: Option<Arc<dyn SyntaxProvider>>,
        workspace: Option<Arc<dyn WorkspaceProvider>>,
        lsp: Option<Arc<dyn LspProvider>>,
        terminal: Option<Arc<dyn TerminalProvider>>,
        git: Option<Arc<dyn GitProvider>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let next_buffer_id = initial_buffer.id().0.saturating_add(1);
        let has_explicit_initial_file = initial_buffer.path().is_some();
        let initial_editor = cx.new(|cx| {
            let mut editor = EditorView::with_providers(
                initial_buffer,
                config.clone(),
                theme.clone(),
                Arc::clone(&event_bus),
                Arc::clone(&commands),
                syntax.clone(),
                lsp.clone(),
                git.clone(),
                window,
                cx,
            );
            editor.set_show_status_bar(false);
            editor
        });

        let mut explorer = ExplorerState::new();
        explorer.show_hidden = config.editor.show_hidden_files;
        explorer.show_ignored = config.editor.show_ignored_files;
        if let Some(ws) = &workspace {
            explorer.load_root(ws.as_ref());
        }

        let focus_handle = cx.focus_handle();
        let rx = event_bus.subscribe();
        let event_task = cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv_async().await {
                let is_ok = this.update(cx, |view, cx| match event {
                    CoreEvent::WorkspaceFileChanged { .. }
                    | CoreEvent::WorkspaceBatchChanged { .. } => {
                        view.refresh_sidebar_with_diags(cx);
                        view.refresh_git_state_async(cx);
                        cx.notify();
                    }
                    CoreEvent::GitStatusChanged { .. } | CoreEvent::BufferSaved { .. } => {
                        view.refresh_git_state_async(cx);
                        view.rebuild_explorer_rows(cx);
                        cx.notify();
                    }
                    CoreEvent::DiagnosticsUpdated { .. } => {
                        view.rebuild_explorer_rows(cx);
                        cx.notify();
                    }
                    CoreEvent::SyntaxUpdated { id, .. } => {
                        if view
                            .active_editor()
                            .is_some_and(|ed| ed.read(cx).buffer().id() == id)
                        {
                            view.refresh_outline(cx);
                        }
                        cx.notify();
                    }
                    CoreEvent::BufferEdited { id, .. } => {
                        view.promote_preview_for_buffer(id, cx);
                        if view
                            .active_editor()
                            .is_some_and(|ed| ed.read(cx).buffer().id() == id)
                        {
                            view.refresh_outline(cx);
                        }
                        view.schedule_auto_save(id, cx);
                        cx.notify();
                    }
                    CoreEvent::NotificationToast { level, message } => {
                        view.push_toast(level, message, cx);
                    }
                    CoreEvent::CommandDispatched { name, .. } => {
                        view.append_output_log(format!("[cmd] {name}"));
                        cx.notify();
                    }
                    CoreEvent::LanguagePackStatusChanged {
                        pack_id,
                        state,
                        message,
                    } => {
                        view.extensions_panel
                            .apply_status_update(&pack_id, state, message);
                        if matches!(
                            state,
                            PackInstallState::Installed | PackInstallState::Available
                        ) && let Some(provider) = &view.language_packs
                        {
                            view.extensions_panel
                                .set_packs(provider.list_packs(), provider.is_offline_mode());
                        }
                        if state == PackInstallState::Installed {
                            let extensions: Vec<String> = view
                                .extensions_panel
                                .packs
                                .iter()
                                .find(|p| p.id == pack_id)
                                .map(|p| {
                                    p.extensions
                                        .iter()
                                        .map(|e| e.trim_start_matches('.').to_ascii_lowercase())
                                        .collect()
                                })
                                .unwrap_or_default();

                            let active_entity_id = view.active_editor().map(|e| e.entity_id());
                            let mut active_matched = false;
                            let mut lsp_buffers_to_notify: Vec<(BufferId, PathBuf, String)> =
                                Vec::new();

                            for (_, _, editor) in view.pane_tree.all_editors() {
                                let matches_pack = {
                                    let ed = editor.read(cx);
                                    let buf = ed.buffer();
                                    buf.file_tier() == LargeFileTier::Full
                                        && buf
                                            .path()
                                            .and_then(|p| p.extension())
                                            .and_then(|ext| ext.to_str())
                                            .is_some_and(|ext| {
                                                let lower = ext.to_ascii_lowercase();
                                                extensions.iter().any(|e| e == &lower)
                                            })
                                };
                                if matches_pack {
                                    editor.update(cx, |_ed, cx| cx.notify());
                                    if Some(editor.entity_id()) == active_entity_id {
                                        active_matched = true;
                                    }
                                    if view.lsp.is_some() {
                                        let ed = editor.read(cx);
                                        let buf = ed.buffer();
                                        if let Some(path) = buf.path().cloned() {
                                            let text = buf.text_snapshot().text();
                                            lsp_buffers_to_notify.push((buf.id(), path, text));
                                        }
                                    }
                                }
                            }

                            if active_matched {
                                view.refresh_outline(cx);
                            }

                            if let Some(lsp) = view.lsp.clone()
                                && !lsp_buffers_to_notify.is_empty()
                            {
                                cx.background_executor()
                                    .spawn(async move {
                                        for (id, path, text) in lsp_buffers_to_notify {
                                            let _ = std::panic::catch_unwind(
                                                std::panic::AssertUnwindSafe(|| {
                                                    lsp.notify_buffer_opened(id, path, text);
                                                }),
                                            );
                                        }
                                    })
                                    .detach();
                            }

                            view.rebuild_explorer_rows(cx);
                        }
                        cx.notify();
                    }
                    CoreEvent::BufferOpened { .. } | CoreEvent::BufferClosed { .. } => {}
                });
                if is_ok.is_err() {
                    break;
                }
            }
        });

        let left_visible = workspace.is_some();
        let workspace_display_name = compute_workspace_display_name(workspace.as_deref());
        let mut view = Self {
            pane_tree: PaneTree::new_single(initial_editor),
            dock: DockState::with_left_visible(left_visible),
            explorer,
            explorer_rows: Vec::new(),
            selected_dir: None,
            git_panel: GitPanelState::new(),
            cached_git_branch: None,
            cached_git_changed_count: 0,
            cached_git_staged_count: 0,
            git_refresh_gen: 0,
            _git_refresh_task: None,
            git_commit_in_flight: false,
            workspace_display_name,
            outline_panel: OutlinePanelState::new(),
            extensions_panel: ExtensionsPanelState::new(),
            extensions_search_focused: false,
            active_menu: TopMenu::None,
            tab_overflow_pane: None,
            tab_context_menu: None,
            explorer_context_menu: None,
            pending_close_prompt: None,
            sash_drag_start: None,
            split_extents: Rc::new(RefCell::new(HashMap::new())),
            terminal_focused: false,
            terminal_error: None,
            sidebar_search_query: String::new(),
            sidebar_search_focused: false,
            sidebar_search_results: Vec::new(),
            git_commit_focused: false,
            overlay_mode: OverlayMode::None,
            overlay_query: String::new(),
            overlay_selected: 0,
            palette_results: commands
                .list_commands()
                .into_iter()
                .map(str::to_string)
                .collect(),
            fuzzy_results: Vec::new(),
            search_results: Vec::new(),
            fuzzy_cancel: None,
            _fuzzy_task: None,
            inline_prompt: None,
            pending_k_chord: false,
            toasts: Vec::new(),
            next_toast_id: 1,
            output_log: Vec::new(),
            status_notice: None,
            recent_workspaces: Vec::new(),
            has_explicit_initial_file,
            config,
            theme,
            event_bus,
            commands,
            syntax,
            workspace,
            lsp,
            terminal,
            git,
            language_packs: None,
            session_store: None,
            workspace_factory: None,
            git_factory: None,
            terminal_factory: None,
            next_buffer_id,
            focus_handle,
            sidebar_scroll: UniformListScrollHandle::new(),
            search_sidebar_scroll: UniformListScrollHandle::new(),
            extensions_scroll: UniformListScrollHandle::new(),
            right_scroll: UniformListScrollHandle::new(),
            bottom_scroll: UniformListScrollHandle::new(),
            overlay_scroll: UniformListScrollHandle::new(),
            _event_task: event_task,
            _dialog_task: None,
            _terminal_poll_task: None,
            _auto_save_tasks: HashMap::new(),
        };
        view.refresh_git_state_async(cx);
        view.refresh_outline(cx);
        view.rebuild_explorer_rows(cx);
        view
    }

    pub fn set_factories(
        &mut self,
        workspace_factory: Option<WorkspaceFactory>,
        git_factory: Option<GitFactory>,
        terminal_factory: Option<TerminalFactory>,
    ) {
        self.workspace_factory = workspace_factory;
        self.git_factory = git_factory;
        self.terminal_factory = terminal_factory;
    }

    pub fn set_session_store(&mut self, store: Arc<dyn SessionStore>) {
        self.recent_workspaces = store.recent_workspaces();
        self.session_store = Some(store);
    }

    pub fn attach_session_store(
        &mut self,
        store: Arc<dyn SessionStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session_store = Some(Arc::clone(&store));
        if let Some(root) = self.workspace_root() {
            let _ = store.record_recent_workspace(&root);
            self.recent_workspaces = store.recent_workspaces();
            let session = store.load_session(&root);
            if session != WorkspaceSessionState::default() {
                self.apply_loaded_session(&session, window, cx);
            }
        } else {
            self.recent_workspaces = store.recent_workspaces();
        }
        cx.notify();
    }

    pub fn attach_language_packs(
        &mut self,
        provider: Arc<dyn LanguagePackProvider>,
        cx: &mut Context<Self>,
    ) {
        self.extensions_panel
            .set_packs(provider.list_packs(), provider.is_offline_mode());
        self.language_packs = Some(provider);

        let open_paths: Vec<PathBuf> = self
            .pane_tree
            .all_editors()
            .into_iter()
            .filter_map(|(_, _, editor)| {
                let ed = editor.read(cx);
                let buf = ed.buffer();
                if buf.file_tier() == LargeFileTier::Full {
                    buf.path().cloned()
                } else {
                    None
                }
            })
            .collect();

        for path in open_paths {
            self.trigger_auto_install_for_path(&path, LargeFileTier::Full, cx);
        }
        cx.notify();
    }

    fn trigger_auto_install_for_path(
        &self,
        path: &Path,
        tier: LargeFileTier,
        cx: &Context<Self>,
    ) {
        if tier != LargeFileTier::Full {
            return;
        }
        let Some(provider) = self.language_packs.clone() else {
            return;
        };
        let path = path.to_path_buf();
        cx.background_executor()
            .spawn(async move {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    provider.ensure_pack_for_path(&path)
                }));
            })
            .detach();
    }

    fn refresh_extensions_registry(&mut self, cx: &mut Context<Self>) {
        if self.extensions_panel.refreshing {
            return;
        }
        let Some(provider) = self.language_packs.clone() else {
            return;
        };
        if provider.is_offline_mode() {
            self.push_toast(
                ToastLevel::Warning,
                "Offline mode enabled — registry refresh skipped".to_string(),
                cx,
            );
            return;
        }
        self.extensions_panel.refreshing = true;
        cx.notify();

        let bg = cx.background_executor().clone();
        let provider_bg = Arc::clone(&provider);
        cx.spawn(async move |this, cx| {
            let res = bg
                .spawn(async move { provider_bg.refresh_registry() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.extensions_panel.refreshing = false;
                view.extensions_panel
                    .set_packs(provider.list_packs(), provider.is_offline_mode());
                match res {
                    Ok(count) => {
                        view.push_toast(
                            ToastLevel::Info,
                            format!("Refreshed language pack registry ({count} packages)"),
                            cx,
                        );
                    }
                    Err(err) => {
                        view.push_toast(
                            ToastLevel::Warning,
                            format!("Registry refresh failed: {err}"),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn trigger_pack_install(&mut self, pack_id: String, cx: &mut Context<Self>) {
        let Some(provider) = self.language_packs.clone() else {
            return;
        };
        if provider.is_offline_mode() {
            self.push_toast(
                ToastLevel::Warning,
                "Offline mode enabled — cannot install language pack".to_string(),
                cx,
            );
            return;
        }
        self.extensions_panel.apply_status_update(
            &pack_id,
            PackInstallState::Installing,
            Some("Installing...".to_string()),
        );
        cx.notify();

        let bg = cx.background_executor().clone();
        let provider_bg = Arc::clone(&provider);
        let id_bg = pack_id.clone();
        cx.spawn(async move |this, cx| {
            let res = bg.spawn(async move { provider_bg.install_pack(&id_bg) }).await;
            let _ = this.update(cx, |view, cx| {
                view.extensions_panel
                    .set_packs(provider.list_packs(), provider.is_offline_mode());
                if let Err(err) = res {
                    view.push_toast(
                        ToastLevel::Error,
                        format!("Install {pack_id} failed: {err}"),
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn trigger_pack_update(&mut self, pack_id: String, cx: &mut Context<Self>) {
        let Some(provider) = self.language_packs.clone() else {
            return;
        };
        if provider.is_offline_mode() {
            self.push_toast(
                ToastLevel::Warning,
                "Offline mode enabled — cannot update language pack".to_string(),
                cx,
            );
            return;
        }
        self.extensions_panel.apply_status_update(
            &pack_id,
            PackInstallState::Installing,
            Some("Updating...".to_string()),
        );
        cx.notify();

        let bg = cx.background_executor().clone();
        let provider_bg = Arc::clone(&provider);
        let id_bg = pack_id.clone();
        cx.spawn(async move |this, cx| {
            let res = bg.spawn(async move { provider_bg.update_pack(&id_bg) }).await;
            let _ = this.update(cx, |view, cx| {
                view.extensions_panel
                    .set_packs(provider.list_packs(), provider.is_offline_mode());
                if let Err(err) = res {
                    view.push_toast(
                        ToastLevel::Error,
                        format!("Update {pack_id} failed: {err}"),
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn trigger_pack_uninstall(&mut self, pack_id: String, cx: &mut Context<Self>) {
        let Some(provider) = self.language_packs.clone() else {
            return;
        };
        let bg = cx.background_executor().clone();
        let provider_bg = Arc::clone(&provider);
        let id_bg = pack_id.clone();
        cx.spawn(async move |this, cx| {
            let res = bg
                .spawn(async move { provider_bg.uninstall_pack(&id_bg) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.extensions_panel
                    .set_packs(provider.list_packs(), provider.is_offline_mode());
                match res {
                    Ok(()) => {
                        view.push_toast(
                            ToastLevel::Info,
                            format!("Uninstalled {pack_id} language pack"),
                            cx,
                        );
                    }
                    Err(err) => {
                        view.push_toast(
                            ToastLevel::Error,
                            format!("Uninstall {pack_id} failed: {err}"),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn active_editor(&self) -> Option<&Entity<EditorView>> {
        self.pane_tree.active_editor()
    }

    pub fn tab_count(&self) -> usize {
        self.pane_tree.total_tabs()
    }

    pub fn has_split_pane(&self) -> bool {
        self.pane_tree.leaf_ids().len() > 1
    }

    pub fn sidebar_visible(&self) -> bool {
        self.dock.left_visible
    }

    pub fn right_sidebar_visible(&self) -> bool {
        self.dock.right_visible
    }

    pub fn bottom_dock_visible(&self) -> bool {
        self.dock.bottom_visible
    }

    pub fn bottom_dock_maximized(&self) -> bool {
        self.dock.bottom_maximized
    }

    pub fn terminal_visible(&self) -> bool {
        self.dock.bottom_visible && self.dock.bottom_tab == BottomDockTab::Terminal
    }

    pub fn zen_mode(&self) -> bool {
        self.dock.zen_mode
    }

    pub fn left_sidebar_width(&self) -> f32 {
        self.dock.left_width
    }

    pub fn right_sidebar_width(&self) -> f32 {
        self.dock.right_width
    }

    pub fn bottom_dock_height(&self) -> f32 {
        self.dock.bottom_height
    }

    pub fn left_sidebar_tab(&self) -> LeftSidebarTab {
        self.dock.left_tab
    }

    pub fn right_sidebar_tab(&self) -> RightSidebarTab {
        self.dock.right_tab
    }

    pub fn bottom_dock_tab(&self) -> BottomDockTab {
        self.dock.bottom_tab
    }

    pub fn dock_state(&self) -> &DockState {
        &self.dock
    }

    pub fn pane_tree(&self) -> &PaneTree {
        &self.pane_tree
    }

    pub fn toast_count(&self) -> usize {
        self.toasts.len()
    }

    pub fn overlay_mode(&self) -> OverlayMode {
        self.overlay_mode
    }

    pub fn inline_prompt_active(&self) -> bool {
        self.inline_prompt.is_some()
    }

    pub fn workspace_root(&self) -> Option<PathBuf> {
        self.workspace.as_ref().map(|w| w.root().to_path_buf())
    }

    pub fn visible_sidebar_count(&self) -> usize {
        self.explorer_rows.len()
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn cached_git_branch(&self) -> Option<&str> {
        self.cached_git_branch.as_deref()
    }

    pub fn cached_git_counts(&self) -> (usize, usize) {
        (self.cached_git_changed_count, self.cached_git_staged_count)
    }

    pub fn git_statuses(&self) -> &[GitFileStatus] {
        &self.git_panel.statuses
    }

    pub fn git_commit_message(&self) -> &str {
        &self.git_panel.commit_message
    }

    pub fn set_git_commit_message(&mut self, message: String) {
        self.git_panel.commit_message = message;
    }

    pub fn explorer_rows(&self) -> &[ExplorerRow] {
        &self.explorer_rows
    }

    pub fn toggle_left_sidebar(&mut self, cx: &mut Context<Self>) {
        self.dock.toggle_left();
        self.save_current_session(cx);
        cx.notify();
    }

    pub fn toggle_right_sidebar(&mut self, cx: &mut Context<Self>) {
        self.dock.toggle_right();
        if self.dock.right_visible {
            self.refresh_outline(cx);
        }
        self.save_current_session(cx);
        cx.notify();
    }

    pub fn toggle_bottom_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dock.toggle_bottom();
        if self.dock.bottom_visible && self.dock.bottom_tab == BottomDockTab::Terminal {
            self.ensure_terminal_started(cx);
            self.terminal_focused = true;
            window.focus(&self.focus_handle);
        } else if !self.dock.bottom_visible {
            self.terminal_focused = false;
            self._terminal_poll_task = None;
            self.refocus_editor_or_root(window, cx);
        }
        self.save_current_session(cx);
        cx.notify();
    }

    pub fn toggle_bottom_dock_maximized(&mut self, cx: &mut Context<Self>) {
        self.dock.toggle_bottom_maximized();
        self.save_current_session(cx);
        cx.notify();
    }

    pub fn resize_left_sidebar(&mut self, width: f32, cx: &mut Context<Self>) {
        self.dock.set_left_width(width);
        cx.notify();
    }

    pub fn resize_right_sidebar(&mut self, width: f32, cx: &mut Context<Self>) {
        self.dock.set_right_width(width);
        cx.notify();
    }

    pub fn resize_bottom_dock(&mut self, height: f32, cx: &mut Context<Self>) {
        self.dock.set_bottom_height(height);
        cx.notify();
    }

    pub fn toggle_zen_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dock.toggle_zen_mode();
        if self.dock.zen_mode {
            self.active_menu = TopMenu::None;
            self.tab_context_menu = None;
            self.explorer_context_menu = None;
            self.terminal_focused = false;
            self.sidebar_search_focused = false;
            self.git_commit_focused = false;
            self.extensions_search_focused = false;
            self.refocus_editor_or_root(window, cx);
        } else if self.dock.bottom_visible && self.dock.bottom_tab == BottomDockTab::Terminal {
            self.ensure_terminal_started(cx);
        }
        self.save_current_session(cx);
        cx.notify();
    }

    pub fn set_left_sidebar_tab(&mut self, tab: LeftSidebarTab, cx: &mut Context<Self>) {
        if self.dock.left_visible && self.dock.left_tab == tab {
            self.dock.left_visible = false;
        } else {
            self.dock.left_visible = true;
            self.dock.left_tab = tab;
            if tab == LeftSidebarTab::SourceControl {
                self.refresh_git_state_async(cx);
            } else if tab == LeftSidebarTab::Extensions
                && let Some(provider) = &self.language_packs
            {
                self.extensions_panel
                    .set_packs(provider.list_packs(), provider.is_offline_mode());
            }
        }
        self.save_current_session(cx);
        cx.notify();
    }

    pub fn set_right_sidebar_tab(&mut self, tab: RightSidebarTab, cx: &mut Context<Self>) {
        self.dock.right_visible = true;
        self.dock.right_tab = tab;
        if tab == RightSidebarTab::Outline {
            self.refresh_outline(cx);
        }
        self.save_current_session(cx);
        cx.notify();
    }

    pub fn set_bottom_dock_tab(
        &mut self,
        tab: BottomDockTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dock.bottom_visible = true;
        self.dock.bottom_tab = tab;
        if tab == BottomDockTab::Terminal {
            self.ensure_terminal_started(cx);
            self.terminal_focused = true;
            window.focus(&self.focus_handle);
        } else {
            self.terminal_focused = false;
            self._terminal_poll_task = None;
        }
        self.save_current_session(cx);
        cx.notify();
    }

    pub fn toggle_minimap(&mut self, cx: &mut Context<Self>) {
        self.config.editor.show_minimap = !self.config.editor.show_minimap;
        let updated = self.config.clone();
        for (_, _, editor) in self.pane_tree.all_editors() {
            let cfg = updated.clone();
            editor.update(cx, |ed, cx| ed.set_config(cfg, cx));
        }
        cx.notify();
    }

    pub fn toggle_compact_folders(&mut self, cx: &mut Context<Self>) {
        let next = match self.explorer.view_mode() {
            ExplorerViewMode::CompactFolders => ExplorerViewMode::ProjectTree,
            _ => ExplorerViewMode::CompactFolders,
        };
        self.explorer.set_view_mode(next);
        self.rebuild_explorer_rows(cx);
        cx.notify();
    }

    fn append_output_log(&mut self, line: String) {
        self.output_log.push(line);
        if self.output_log.len() > 400 {
            let excess = self.output_log.len() - 400;
            self.output_log.drain(0..excess);
        }
    }

    fn push_toast(&mut self, level: ToastLevel, message: String, cx: &mut Context<Self>) {
        let prefix = match level {
            ToastLevel::Info => "INFO",
            ToastLevel::Warning => "WARN",
            ToastLevel::Error => "ERR",
        };
        self.append_output_log(format!("[{prefix}] {message}"));

        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(ToastItem { id, level, message });
        if self.toasts.len() > 4 {
            let excess = self.toasts.len() - 4;
            self.toasts.drain(0..excess);
        }

        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |view, cx| {
                let before = view.toasts.len();
                view.toasts.retain(|t| t.id != id);
                if view.toasts.len() != before {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn refresh_git_state_async(&mut self, cx: &mut Context<Self>) {
        self.git_refresh_gen = self.git_refresh_gen.wrapping_add(1);
        let generation = self.git_refresh_gen;
        let Some(git) = self.git.clone() else {
            self._git_refresh_task = None;
            self.git_panel.statuses.clear();
            self.git_panel.last_error = None;
            self.cached_git_branch = None;
            self.cached_git_changed_count = 0;
            self.cached_git_staged_count = 0;
            self.rebuild_explorer_rows(cx);
            cx.notify();
            return;
        };
        let bg = cx.background_executor().clone();
        self._git_refresh_task = Some(cx.spawn(async move |this, cx| {
            let (branch_res, statuses_res) = bg
                .spawn(async move { (git.branch_name(), git.file_statuses()) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.git_refresh_gen != generation {
                    return;
                }
                view.cached_git_branch = branch_res.ok().flatten();
                match statuses_res {
                    Ok(statuses) => {
                        view.cached_git_changed_count =
                            statuses.iter().filter(|s| s.worktree.is_some()).count();
                        view.cached_git_staged_count =
                            statuses.iter().filter(|s| s.staged.is_some()).count();
                        view.git_panel.statuses = statuses;
                        view.git_panel.last_error = None;
                    }
                    Err(err) => {
                        view.git_panel.last_error = Some(err.to_string());
                    }
                }
                view.rebuild_explorer_rows(cx);
                cx.notify();
            });
        }));
    }

    fn refresh_outline(&mut self, cx: &App) {
        if let Some(active) = self.active_editor() {
            let buf = active.read(cx).buffer().clone();
            self.outline_panel.refresh(self.syntax.as_deref(), Some(&buf));
            self.explorer.set_outline_symbols(
                buf.path().cloned(),
                self.outline_panel.symbols.clone(),
            );
        } else {
            self.outline_panel.refresh(None, None);
            self.explorer.set_outline_symbols(None, Vec::new());
        }
    }

    fn collect_diag_paths(&self, cx: &App) -> Vec<(PathBuf, bool, bool)> {
        let mut by_path: HashMap<PathBuf, (bool, bool)> = HashMap::new();
        for (_, _, editor) in self.pane_tree.all_editors() {
            let ed = editor.read(cx);
            let Some(path) = ed.buffer().path() else {
                continue;
            };
            let mut has_err = false;
            let mut has_warn = false;
            for d in ed.diagnostics() {
                match d.severity {
                    DiagnosticSeverity::Error => has_err = true,
                    DiagnosticSeverity::Warning => has_warn = true,
                    _ => {}
                }
            }
            if has_err || has_warn {
                let entry = by_path.entry(path.clone()).or_insert((false, false));
                entry.0 |= has_err;
                entry.1 |= has_warn;
            }
        }
        by_path
            .into_iter()
            .map(|(p, (e, w))| (p, e, w))
            .collect()
    }

    fn rebuild_explorer_rows(&mut self, cx: &App) {
        let Some(ws) = &self.workspace else {
            self.explorer_rows.clear();
            return;
        };
        let diag_paths = self.collect_diag_paths(cx);
        self.explorer_rows =
            self.explorer
                .compute_rows(ws.as_ref(), &self.git_panel.statuses, &diag_paths);
    }

    pub fn collapse_all_dirs(&mut self) {
        self.explorer.collapse_all();
    }

    pub fn refresh_sidebar(&mut self) {
        if let Some(ws) = &self.workspace {
            ws.refresh();
            self.explorer.invalidate_and_reload_expanded(ws.as_ref());
            let diag_paths: Vec<(PathBuf, bool, bool)> = Vec::new();
            self.explorer_rows =
                self.explorer
                    .compute_rows(ws.as_ref(), &self.git_panel.statuses, &diag_paths);
        } else {
            self.explorer_rows.clear();
        }
    }

    fn refresh_sidebar_with_diags(&mut self, cx: &App) {
        if let Some(ws) = &self.workspace {
            ws.refresh();
            self.explorer.invalidate_and_reload_expanded(ws.as_ref());
            self.rebuild_explorer_rows(cx);
        } else {
            self.explorer_rows.clear();
        }
    }

    fn refocus_editor_or_root(&self, window: &mut Window, cx: &Context<Self>) {
        if let Some(active) = self.active_editor() {
            window.focus(&active.focus_handle(cx));
        } else {
            window.focus(&self.focus_handle);
        }
    }

    fn promote_preview_for_buffer(&mut self, id: BufferId, cx: &App) {
        for (pane_id, tab_idx, editor) in self.pane_tree.all_editors() {
            if editor.read(cx).buffer().id() == id {
                self.pane_tree.promote_preview(pane_id, tab_idx);
            }
        }
    }

    fn prune_auto_save_tasks(&mut self, cx: &App) {
        let open_ids: HashSet<BufferId> = self
            .pane_tree
            .all_editors()
            .into_iter()
            .map(|(_, _, ed)| ed.read(cx).buffer().id())
            .collect();
        self._auto_save_tasks.retain(|id, _| open_ids.contains(id));
    }

    fn schedule_auto_save(&mut self, id: BufferId, cx: &mut Context<Self>) {
        let Some(delay_ms) = self.config.editor.auto_save_delay_ms else {
            self._auto_save_tasks.clear();
            return;
        };
        let clamped_ms = delay_ms.max(10);
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(clamped_ms))
                .await;
            let _ = this.update(cx, |view, cx| {
                view._auto_save_tasks.remove(&id);
                for (_, _, editor) in view.pane_tree.all_editors() {
                    let should_save = {
                        let ed = editor.read(cx);
                        let buf = ed.buffer();
                        buf.id() == id
                            && buf.is_dirty()
                            && buf.path().is_some()
                            && !buf.is_read_only()
                    };
                    if should_save {
                        editor.update(cx, |ed, cx| ed.save_buffer(cx));
                    }
                }
            });
        });
        self._auto_save_tasks.insert(id, task);
    }

    fn save_current_session(&self, cx: &App) {
        let (Some(store), Some(root)) = (&self.session_store, self.workspace_root()) else {
            return;
        };
        let mut open_files = Vec::new();
        for (_, _, editor) in self.pane_tree.all_editors() {
            if let Some(path) = editor.read(cx).buffer().path()
                && !open_files.contains(path)
            {
                open_files.push(path.clone());
            }
        }
        let active_file = self
            .active_editor()
            .and_then(|e| e.read(cx).buffer().path().cloned());
        let state = WorkspaceSessionState {
            dock: self.dock.to_api(),
            panes: self.pane_tree.to_layout_snapshot(cx),
            open_files,
            active_file,
            expanded_dirs: self.explorer.expanded_dirs(),
        };
        let _ = store.save_session(&root, &state);
    }

    fn apply_loaded_session(
        &mut self,
        session: &WorkspaceSessionState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dock = DockState::from_api(&session.dock);
        if let Some(ws) = &self.workspace {
            for rel_dir in &session.expanded_dirs {
                self.explorer.expand_dir(ws.as_ref(), rel_dir);
            }
        }

        let can_replace_initial_tabs = !self.has_explicit_initial_file
            && self.tab_count() <= 1
            && self.active_editor().is_none_or(|ed| {
                let buf = ed.read(cx).buffer();
                buf.path().is_none() && !buf.is_dirty() && buf.is_empty()
            });

        if can_replace_initial_tabs {
            let has_pane_files = snapshot_has_files(&session.panes);
            if has_pane_files {
                let mut restored_tree = PaneTree::from_layout_snapshot(&session.panes, &mut |path| {
                    if path.is_file() {
                        self.build_editor_for_path(path, window, cx).ok()
                    } else {
                        None
                    }
                });
                if restored_tree.total_tabs() > 0 {
                    self.pane_tree = restored_tree;
                } else {
                    restored_tree = PaneTree::new_empty();
                    self.pane_tree = restored_tree;
                }
            } else if !session.open_files.is_empty() {
                self.pane_tree = PaneTree::new_empty();
                let pane_id = self.pane_tree.active_pane();
                for path in &session.open_files {
                    if path.is_file()
                        && let Ok(ed) = self.build_editor_for_path(path, window, cx)
                    {
                        self.pane_tree.open_in_pane(pane_id, ed, false);
                    }
                }
            }
        }

        if self.dock.bottom_visible && self.dock.bottom_tab == BottomDockTab::Terminal {
            self.ensure_terminal_started(cx);
        }
        let restored_paths: Vec<PathBuf> = self
            .pane_tree
            .all_editors()
            .into_iter()
            .filter_map(|(_, _, editor)| {
                let ed = editor.read(cx);
                let buf = ed.buffer();
                if buf.file_tier() == LargeFileTier::Full {
                    buf.path().cloned()
                } else {
                    None
                }
            })
            .collect();
        for path in restored_paths {
            self.trigger_auto_install_for_path(&path, LargeFileTier::Full, cx);
        }
        self.refresh_outline(cx);
        self.rebuild_explorer_rows(cx);
    }

    fn build_editor_for_path(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<Entity<EditorView>> {
        let id = BufferId(self.next_buffer_id);
        self.next_buffer_id += 1;
        let default_le = self
            .config
            .editor
            .default_line_ending
            .unwrap_or_else(platform::default_line_ending);
        let buffer = TextBuffer::open_file_tiered(id, path, default_le)?;
        let editor = cx.new(|cx| {
            let mut ed = EditorView::with_providers(
                buffer,
                self.config.clone(),
                self.theme.clone(),
                Arc::clone(&self.event_bus),
                Arc::clone(&self.commands),
                self.syntax.clone(),
                self.lsp.clone(),
                self.git.clone(),
                window,
                cx,
            );
            ed.set_show_status_bar(false);
            ed
        });
        Ok(editor)
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme.clone();
        for (_, _, editor) in self.pane_tree.all_editors() {
            let t = theme.clone();
            editor.update(cx, |ed, cx| ed.set_theme(t, cx));
        }
        cx.notify();
    }

    pub fn open_file_tab(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.open_file_tab_with_preview(path, false, window, cx)
    }

    pub fn open_file_tab_with_preview(
        &mut self,
        path: PathBuf,
        as_preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let active_pane = self.pane_tree.active_pane();
        if let Some(leaf) = self.pane_tree.leaf(active_pane)
            && let Some(idx) = leaf
                .tabs
                .iter()
                .position(|tab| tab.editor.read(cx).buffer().path().is_some_and(|p| p == &path))
        {
            if let Some(leaf_mut) = self.pane_tree.leaf_mut(active_pane) {
                leaf_mut.active_tab = idx;
                if !as_preview {
                    leaf_mut.tabs[idx].is_preview = false;
                }
            }
            self.terminal_focused = false;
            self.refresh_outline(cx);
            self.refocus_editor_or_root(window, cx);
            cx.notify();
            return Ok(());
        }

        let editor = self.build_editor_for_path(&path, window, cx)?;
        let tier = editor.read(cx).file_tier();
        self.pane_tree.open_in_pane(active_pane, editor, as_preview);
        self.trigger_auto_install_for_path(&path, tier, cx);
        self.terminal_focused = false;
        self.status_notice = Some(format!("Opened {}", path.display()));
        self.refresh_outline(cx);
        self.rebuild_explorer_rows(cx);
        self.save_current_session(cx);
        self.refocus_editor_or_root(window, cx);
        cx.notify();
        Ok(())
    }

    pub fn open_file_at_position(
        &mut self,
        path: PathBuf,
        pos: Position,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.open_file_tab(path, window, cx)?;
        if let Some(active) = self.active_editor().cloned() {
            active.update(cx, |editor, cx| editor.set_cursor_position(pos, cx));
        }
        Ok(())
    }

    fn open_git_diff_for_entry(
        &mut self,
        rel_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let full_path = self
            .workspace_root()
            .map(|r| r.join(rel_path))
            .unwrap_or_else(|| rel_path.to_path_buf());
        if let Err(err) = self.open_file_tab(full_path, window, cx) {
            self.push_toast(ToastLevel::Warning, format!("Open diff failed: {err}"), cx);
            return;
        }
        if let (Some(git), Some(active)) = (self.git.clone(), self.active_editor().cloned()) {
            let rel = rel_path.to_path_buf();
            let bg = cx.background_executor().clone();
            cx.spawn(async move |_this, cx| {
                let head_text = bg
                    .spawn(async move { git.head_file_text(&rel).ok().flatten() })
                    .await;
                let _ = active.update(cx, |editor, cx| {
                    editor.set_inline_diff_base(head_text, cx);
                });
            })
            .detach();
        }
    }

    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let pane_id = self.pane_tree.active_pane();
        self.close_tab_in_pane(pane_id, index, false, window, cx);
    }

    fn close_tab_in_pane(
        &mut self,
        pane_id: PaneId,
        index: usize,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(prompt) = self.pane_tree.close_tab(pane_id, index, force, cx) {
            self.pending_close_prompt = Some(prompt);
            cx.notify();
            return;
        }
        self.pending_close_prompt = None;
        self.prune_auto_save_tasks(cx);
        self.refresh_outline(cx);
        self.rebuild_explorer_rows(cx);
        self.save_current_session(cx);
        self.refocus_editor_or_root(window, cx);
        cx.notify();
    }

    pub(crate) fn resolve_pending_close_save(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = self.pending_close_prompt.clone() else {
            return;
        };
        let Some(editor) = self
            .pane_tree
            .leaf(prompt.pane_id)
            .and_then(|l| l.tabs.get(prompt.tab_index))
            .map(|t| t.editor.clone())
        else {
            self.pending_close_prompt = None;
            cx.notify();
            return;
        };

        let (path_opt, is_ro, snapshot) = {
            let ed = editor.read(cx);
            let buf = ed.buffer();
            (buf.path().cloned(), buf.is_read_only(), buf.snapshot())
        };

        if is_ro {
            self.close_tab_in_pane(prompt.pane_id, prompt.tab_index, true, window, cx);
            return;
        }

        let Some(target_path) = path_opt else {
            self.push_toast(
                ToastLevel::Warning,
                "Cannot save untitled tab without a file path — choose Don't Save or Cancel"
                    .to_string(),
                cx,
            );
            return;
        };

        let bg = cx.background_executor().clone();
        let pane_id = prompt.pane_id;
        let target_entity_id = editor.entity_id();
        let saved_rev = snapshot.revision();
        self.pending_close_prompt = None;

        cx.spawn_in(window, async move |this, cx| {
            let path_for_io = target_path.clone();
            let write_res = bg
                .spawn(async move { snapshot.write_to_path(&path_for_io) })
                .await;
            let _ = this.update_in(cx, |view, window, cx| match write_res {
                Ok(()) => {
                    editor.update(cx, |ed, cx| {
                        ed.complete_save_success(target_path.clone(), saved_rev, cx);
                    });
                    if let Some((current_pane_id, current_idx, _)) = view
                        .pane_tree
                        .all_editors()
                        .into_iter()
                        .find(|(p_id, _, ed)| *p_id == pane_id && ed.entity_id() == target_entity_id)
                        .or_else(|| {
                            view.pane_tree
                                .all_editors()
                                .into_iter()
                                .find(|(_, _, ed)| ed.entity_id() == target_entity_id)
                        })
                    {
                        view.close_tab_in_pane(current_pane_id, current_idx, false, window, cx);
                    }
                }
                Err(err) => {
                    view.push_toast(ToastLevel::Error, format!("Save failed: {err}"), cx);
                }
            });
        })
        .detach();
    }

    pub fn switch_workspace(
        &mut self,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_current_session(cx);

        if let Some(factory) = &self.workspace_factory {
            self.workspace = Some(factory(dir.clone()));
        }
        if let Some(git_factory) = &self.git_factory {
            self.git = Some(git_factory(dir.clone()));
        }

        self.dock.left_visible = true;
        self.dock.left_tab = LeftSidebarTab::Explorer;
        self.selected_dir = None;
        self.inline_prompt = None;
        self.overlay_mode = OverlayMode::None;
        self.active_menu = TopMenu::None;
        self.tab_context_menu = None;
        self.explorer_context_menu = None;
        self.pending_close_prompt = None;
        self.terminal_focused = false;
        self.sidebar_search_results.clear();

        let dirty_editors: Vec<Entity<EditorView>> = self
            .pane_tree
            .all_editors()
            .into_iter()
            .map(|(_, _, ed)| ed)
            .filter(|ed| ed.read(cx).buffer().is_dirty())
            .collect();
        self.pane_tree = PaneTree::new_empty();
        let root_pane = self.pane_tree.active_pane();
        for ed in dirty_editors {
            self.pane_tree.open_in_pane(root_pane, ed, false);
        }
        self.prune_auto_save_tasks(cx);

        if let Some(ws) = &self.workspace {
            self.explorer.load_root(ws.as_ref());
        }
        self.workspace_display_name = compute_workspace_display_name(self.workspace.as_deref());
        self.refresh_git_state_async(cx);

        if let Some(store) = self.session_store.clone() {
            let _ = store.record_recent_workspace(&dir);
            self.recent_workspaces = store.recent_workspaces();
            let session = store.load_session(&dir);
            if session != WorkspaceSessionState::default() {
                self.has_explicit_initial_file = false;
                self.apply_loaded_session(&session, window, cx);
            }
        }

        self.refresh_outline(cx);
        self.rebuild_explorer_rows(cx);

        let folder_name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| dir.display().to_string());
        window.set_window_title(&format!("Seef — {folder_name}"));
        self.status_notice = Some(format!("Opened folder {}", dir.display()));
        self.refocus_editor_or_root(window, cx);
        cx.notify();
    }

    pub fn open_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_menu = TopMenu::None;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Folder".into()),
        });
        self._dialog_task = Some(cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(dir) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |view, window, cx| {
                    view.switch_workspace(dir, window, cx);
                });
            }
        }));
    }

    pub fn open_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_menu = TopMenu::None;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open File".into()),
        });
        self._dialog_task = Some(cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(file) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |view, window, cx| {
                    if let Err(err) = view.open_file_tab(file, window, cx) {
                        view.push_toast(ToastLevel::Error, format!("Open failed: {err}"), cx);
                    }
                });
            }
        }));
    }

    pub fn start_inline_prompt(
        &mut self,
        kind: InlinePromptKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.is_none() {
            self.status_notice = Some("Open a folder first to create files or folders".to_string());
            cx.notify();
            return;
        }
        self.dock.left_visible = true;
        self.dock.left_tab = LeftSidebarTab::Explorer;
        self.overlay_mode = OverlayMode::None;
        self.active_menu = TopMenu::None;
        self.explorer_context_menu = None;
        self.terminal_focused = false;
        let base_dir = self.selected_dir.clone();
        let target = match kind {
            InlinePromptKind::NewFile => PromptTarget::NewFile { base_dir },
            InlinePromptKind::NewFolder => PromptTarget::NewFolder { base_dir },
        };
        self.inline_prompt = Some(InlinePrompt {
            target,
            query: String::new(),
            error: None,
        });
        window.focus(&self.focus_handle);
        cx.notify();
    }

    fn start_rename_prompt(
        &mut self,
        from_rel: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial_name = from_rel
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.dock.left_visible = true;
        self.dock.left_tab = LeftSidebarTab::Explorer;
        self.explorer_context_menu = None;
        self.inline_prompt = Some(InlinePrompt {
            target: PromptTarget::Rename { from_rel },
            query: initial_name,
            error: None,
        });
        window.focus(&self.focus_handle);
        cx.notify();
    }

    pub fn submit_inline_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.inline_prompt.clone() else {
            return;
        };
        let Some(ws) = self.workspace.clone() else {
            self.inline_prompt = None;
            cx.notify();
            return;
        };

        let raw_name = prompt.query.trim();
        if raw_name.is_empty() {
            if let Some(active) = &mut self.inline_prompt {
                active.error = Some("Name cannot be empty".to_string());
            }
            cx.notify();
            return;
        }

        match prompt.target {
            PromptTarget::NewFile { base_dir } => {
                let rel_path = match &base_dir {
                    Some(base) => base.join(raw_name),
                    None => PathBuf::from(raw_name),
                };
                match ws.create_file(&rel_path) {
                    Ok(full_path) => {
                        self.inline_prompt = None;
                        self.explorer.expand_ancestors(ws.as_ref(), &rel_path);
                        self.refresh_sidebar_with_diags(cx);
                        self.status_notice = Some(format!("Created {}", rel_path.display()));
                        if let Err(err) = self.open_file_tab(full_path, window, cx) {
                            self.push_toast(
                                ToastLevel::Error,
                                format!("Created file, open failed: {err}"),
                                cx,
                            );
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        if let Some(active) = &mut self.inline_prompt {
                            active.error = Some(err.to_string());
                        }
                        cx.notify();
                    }
                }
            }
            PromptTarget::NewFolder { base_dir } => {
                let rel_path = match &base_dir {
                    Some(base) => base.join(raw_name),
                    None => PathBuf::from(raw_name),
                };
                match ws.create_dir(&rel_path) {
                    Ok(_) => {
                        self.inline_prompt = None;
                        self.explorer.expand_ancestors(ws.as_ref(), &rel_path);
                        self.explorer.expand_dir(ws.as_ref(), &rel_path);
                        self.selected_dir = Some(rel_path.clone());
                        self.refresh_sidebar_with_diags(cx);
                        self.status_notice =
                            Some(format!("Created folder {}", rel_path.display()));
                        self.refocus_editor_or_root(window, cx);
                        cx.notify();
                    }
                    Err(err) => {
                        if let Some(active) = &mut self.inline_prompt {
                            active.error = Some(err.to_string());
                        }
                        cx.notify();
                    }
                }
            }
            PromptTarget::Rename { from_rel } => {
                let to_rel = match from_rel.parent().filter(|p| !p.as_os_str().is_empty()) {
                    Some(parent) => parent.join(raw_name),
                    None => PathBuf::from(raw_name),
                };
                match ws.rename_path(&from_rel, &to_rel) {
                    Ok(_) => {
                        self.inline_prompt = None;
                        self.refresh_sidebar_with_diags(cx);
                        self.status_notice = Some(format!(
                            "Renamed {} -> {}",
                            from_rel.display(),
                            to_rel.display()
                        ));
                        self.refocus_editor_or_root(window, cx);
                        cx.notify();
                    }
                    Err(err) => {
                        if let Some(active) = &mut self.inline_prompt {
                            active.error = Some(err.to_string());
                        }
                        cx.notify();
                    }
                }
            }
        }
    }

    pub fn toggle_split_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let leaf_ids = self.pane_tree.leaf_ids();
        if leaf_ids.len() > 1 {
            let primary_pane = leaf_ids[0];
            for secondary_id in leaf_ids.into_iter().skip(1) {
                while let Some(leaf) = self.pane_tree.leaf(secondary_id) {
                    if leaf.tabs.is_empty() {
                        break;
                    }
                    let is_dirty = leaf.tabs[0].editor.read(cx).buffer().is_dirty();
                    if is_dirty {
                        self.pane_tree
                            .dock_tab_to_zone(secondary_id, 0, primary_pane, DropZone::Center);
                    } else {
                        let _ = self.pane_tree.close_tab(secondary_id, 0, true, cx);
                    }
                    if self.pane_tree.leaf(secondary_id).is_none() {
                        break;
                    }
                }
            }
            self.pane_tree.set_active_pane(primary_pane);
            self.save_current_session(cx);
            cx.notify();
            return;
        }

        if let Some(active) = self.active_editor() {
            let buf = active.read(cx).buffer().clone();
            let split = cx.new(|cx| {
                let mut ed = EditorView::with_providers(
                    buf,
                    self.config.clone(),
                    self.theme.clone(),
                    Arc::clone(&self.event_bus),
                    Arc::clone(&self.commands),
                    self.syntax.clone(),
                    self.lsp.clone(),
                    self.git.clone(),
                    window,
                    cx,
                );
                ed.set_show_status_bar(false);
                ed
            });
            let active_pane = self.pane_tree.active_pane();
            self.pane_tree
                .split_pane(active_pane, SplitAxis::Horizontal, split);
            self.save_current_session(cx);
        }
        cx.notify();
    }

    fn cancel_fuzzy_stream(&mut self) {
        if let Some(cancel) = self.fuzzy_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self._fuzzy_task = None;
    }

    pub fn open_overlay(&mut self, mode: OverlayMode, cx: &mut Context<Self>) {
        self.cancel_fuzzy_stream();
        self.overlay_mode = if self.overlay_mode == mode {
            OverlayMode::None
        } else {
            mode
        };
        self.overlay_query.clear();
        self.overlay_selected = 0;
        self.inline_prompt = None;
        self.active_menu = TopMenu::None;
        self.terminal_focused = false;
        self.sidebar_search_focused = false;
        self.git_commit_focused = false;
        self.extensions_search_focused = false;
        self.refresh_overlay_results(cx);
        cx.notify();
    }

    pub fn open_overlay_focused(
        &mut self,
        mode: OverlayMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_overlay(mode, cx);
        if self.overlay_mode != OverlayMode::None {
            window.focus(&self.focus_handle);
        } else {
            self.refocus_editor_or_root(window, cx);
        }
    }

    pub fn set_overlay_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.overlay_query = query;
        self.overlay_selected = 0;
        self.refresh_overlay_results(cx);
        cx.notify();
    }

    fn refresh_overlay_results(&mut self, cx: &mut Context<Self>) {
        self.cancel_fuzzy_stream();
        match self.overlay_mode {
            OverlayMode::None => {}
            OverlayMode::CommandPalette => {
                let q = self.overlay_query.to_ascii_lowercase();
                self.palette_results = self
                    .commands
                    .list_commands()
                    .into_iter()
                    .filter(|c| q.is_empty() || c.to_ascii_lowercase().contains(&q))
                    .map(str::to_string)
                    .collect();
            }
            OverlayMode::FuzzyFinder => {
                self.fuzzy_results.clear();
                if let Some(ws) = &self.workspace {
                    let (rx, cancel) = ws.stream_fuzzy_find(&self.overlay_query, 50);
                    while let Ok(batch) = rx.try_recv() {
                        if !cancel.load(Ordering::Relaxed) {
                            self.fuzzy_results.extend(batch);
                        }
                    }
                    self.fuzzy_results.truncate(50);
                    self.fuzzy_cancel = Some(Arc::clone(&cancel));
                    self._fuzzy_task = Some(cx.spawn(async move |this, cx| {
                        while let Ok(batch) = rx.recv_async().await {
                            if cancel.load(Ordering::Relaxed) {
                                break;
                            }
                            let keep = this.update(cx, |view, cx| {
                                if view.overlay_mode != OverlayMode::FuzzyFinder
                                    || cancel.load(Ordering::Relaxed)
                                {
                                    return false;
                                }
                                view.fuzzy_results.extend(batch);
                                view.fuzzy_results.truncate(50);
                                cx.notify();
                                true
                            });
                            if !matches!(keep, Ok(true)) {
                                break;
                            }
                        }
                    }));
                }
            }
            OverlayMode::ProjectSearch => {
                if let Some(ws) = &self.workspace
                    && !self.overlay_query.is_empty()
                {
                    self.search_results =
                        ws.search_text(&self.overlay_query, 100).unwrap_or_default();
                } else {
                    self.search_results.clear();
                }
            }
        }
        let count = self.overlay_result_count();
        if count == 0 {
            self.overlay_selected = 0;
        } else if self.overlay_selected >= count {
            self.overlay_selected = count - 1;
        }
    }

    pub fn overlay_result_count(&self) -> usize {
        match self.overlay_mode {
            OverlayMode::None => 0,
            OverlayMode::CommandPalette => self.palette_results.len(),
            OverlayMode::FuzzyFinder => self.fuzzy_results.len(),
            OverlayMode::ProjectSearch => self.search_results.len(),
        }
    }

    fn activate_overlay_item(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.overlay_mode {
            OverlayMode::None => {}
            OverlayMode::CommandPalette => {
                let Some(cmd_id) = self.palette_results.get(index).cloned() else {
                    return;
                };
                self.overlay_mode = OverlayMode::None;
                let mapped = action_for_command_id(&cmd_id);
                match mapped {
                    EditorAction::DispatchCommand(id) => {
                        if id == "git.commit" {
                            self.commit_staged_changes(cx);
                        } else if id == "extensions.open" {
                            self.dock.left_visible = true;
                            self.dock.left_tab = LeftSidebarTab::Extensions;
                            if let Some(provider) = &self.language_packs {
                                self.extensions_panel
                                    .set_packs(provider.list_packs(), provider.is_offline_mode());
                            }
                            self.save_current_session(cx);
                        } else if id == "extensions.refresh_registry" {
                            self.refresh_extensions_registry(cx);
                        } else {
                            let _ = self.commands.dispatch_default(&id);
                        }
                        self.refocus_editor_or_root(window, cx);
                    }
                    other => self.handle_workspace_action(other, window, cx),
                }
                cx.notify();
            }
            OverlayMode::FuzzyFinder => {
                let Some(entry) = self.fuzzy_results.get(index).cloned() else {
                    return;
                };
                self.cancel_fuzzy_stream();
                self.overlay_mode = OverlayMode::None;
                if let Err(err) = self.open_file_tab(entry.path, window, cx) {
                    self.push_toast(ToastLevel::Error, format!("Open failed: {err}"), cx);
                }
                cx.notify();
            }
            OverlayMode::ProjectSearch => {
                let Some(hit) = self.search_results.get(index).cloned() else {
                    return;
                };
                self.overlay_mode = OverlayMode::None;
                let pos = Position {
                    line: hit.line,
                    col: hit.col,
                };
                if let Err(err) = self.open_file_at_position(hit.path, pos, window, cx) {
                    self.push_toast(ToastLevel::Error, format!("Open failed: {err}"), cx);
                }
                cx.notify();
            }
        }
    }

    fn ensure_terminal_started(&mut self, cx: &mut Context<Self>) {
        if self.terminal.is_none()
            && let Some(factory) = &self.terminal_factory
        {
            let cwd = self
                .workspace
                .as_ref()
                .map(|w| w.root().to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."));
            match factory(&cwd) {
                Ok(term) => {
                    self.terminal = Some(term);
                    self.terminal_error = None;
                }
                Err(err) => {
                    self.terminal_error = Some(err.to_string());
                }
            }
        }

        if self.terminal.is_some() && self._terminal_poll_task.is_none() {
            self._terminal_poll_task = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let keep_polling = this.update(cx, |view, cx| {
                        if !view.terminal_visible() {
                            view._terminal_poll_task = None;
                            return false;
                        }
                        cx.notify();
                        true
                    });
                    match keep_polling {
                        Ok(true) => {}
                        _ => break,
                    }
                }
            }));
        }
    }

    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dock.bottom_visible || self.dock.bottom_tab != BottomDockTab::Terminal {
            self.dock.bottom_visible = true;
            self.dock.bottom_tab = BottomDockTab::Terminal;
            self.inline_prompt = None;
            self.overlay_mode = OverlayMode::None;
            self.ensure_terminal_started(cx);
            self.terminal_focused = true;
            window.focus(&self.focus_handle);
        } else {
            self.dock.bottom_visible = false;
            self.dock.bottom_maximized = false;
            self.terminal_focused = false;
            self._terminal_poll_task = None;
            self.refocus_editor_or_root(window, cx);
        }
        self.save_current_session(cx);
        cx.notify();
    }

    pub fn handle_workspace_action(
        &mut self,
        action: EditorAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            EditorAction::ToggleCommandPalette => {
                self.open_overlay_focused(OverlayMode::CommandPalette, window, cx);
            }
            EditorAction::ToggleFuzzyFinder => {
                self.open_overlay_focused(OverlayMode::FuzzyFinder, window, cx);
            }
            EditorAction::ToggleProjectSearch => {
                self.open_overlay_focused(OverlayMode::ProjectSearch, window, cx);
            }
            EditorAction::ToggleSidebar => {
                self.toggle_left_sidebar(cx);
            }
            EditorAction::ToggleRightSidebar => {
                self.toggle_right_sidebar(cx);
            }
            EditorAction::ToggleBottomDock => {
                self.toggle_bottom_dock(window, cx);
            }
            EditorAction::ToggleZenMode => {
                self.toggle_zen_mode(window, cx);
            }
            EditorAction::ToggleMinimap => {
                self.toggle_minimap(cx);
            }
            EditorAction::ToggleCompactFolders => {
                self.toggle_compact_folders(cx);
            }
            EditorAction::SplitPane => {
                self.toggle_split_pane(window, cx);
            }
            EditorAction::ToggleTerminal => {
                self.toggle_terminal(window, cx);
            }
            EditorAction::OpenFolder => {
                self.open_folder_dialog(window, cx);
            }
            EditorAction::OpenFile => {
                self.open_file_dialog(window, cx);
            }
            EditorAction::NewFile => {
                self.start_inline_prompt(InlinePromptKind::NewFile, window, cx);
            }
            EditorAction::NewFolder => {
                self.start_inline_prompt(InlinePromptKind::NewFolder, window, cx);
            }
            EditorAction::CloseTab => {
                let pane_id = self.pane_tree.active_pane();
                if let Some(leaf) = self.pane_tree.leaf(pane_id)
                    && !leaf.tabs.is_empty()
                {
                    let idx = leaf.active_tab;
                    self.close_tab_in_pane(pane_id, idx, false, window, cx);
                }
            }
            other => {
                if let Some(active) = self.active_editor().cloned() {
                    active.update(cx, |editor, cx| editor.handle_action(other, cx));
                }
            }
        }
    }

    fn execute_explorer_context_action(
        &mut self,
        row: ExplorerRow,
        action: ExplorerContextAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.explorer_context_menu = None;
        let Some(ws) = self.workspace.clone() else {
            return;
        };
        let parent_dir = if row.is_dir {
            Some(row.relative_path.clone())
        } else {
            row.relative_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
        };

        match action {
            ExplorerContextAction::NewFile => {
                self.selected_dir = parent_dir;
                self.start_inline_prompt(InlinePromptKind::NewFile, window, cx);
            }
            ExplorerContextAction::NewFolder => {
                self.selected_dir = parent_dir;
                self.start_inline_prompt(InlinePromptKind::NewFolder, window, cx);
            }
            ExplorerContextAction::Rename => {
                self.start_rename_prompt(row.relative_path, window, cx);
            }
            ExplorerContextAction::Duplicate => match ws.duplicate_path(&row.relative_path) {
                Ok(new_path) => {
                    self.refresh_sidebar_with_diags(cx);
                    self.status_notice = Some(format!("Duplicated to {}", new_path.display()));
                }
                Err(err) => {
                    self.push_toast(ToastLevel::Error, format!("Duplicate failed: {err}"), cx);
                }
            },
            ExplorerContextAction::DeleteToTrash => match ws.trash_path(&row.relative_path) {
                Ok(()) => {
                    self.refresh_sidebar_with_diags(cx);
                    self.status_notice =
                        Some(format!("Moved {} to trash", row.relative_path.display()));
                }
                Err(err) => {
                    self.push_toast(ToastLevel::Error, format!("Trash failed: {err}"), cx);
                }
            },
            ExplorerContextAction::RevealInOs => {
                if let Err(err) = ws.reveal_in_os(&row.relative_path) {
                    self.push_toast(ToastLevel::Error, format!("Reveal failed: {err}"), cx);
                }
            }
        }
        cx.notify();
    }

    fn execute_tab_context_action(
        &mut self,
        pane_id: PaneId,
        tab_index: usize,
        action: TabContextAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab_context_menu = None;
        let ws_root = self.workspace_root();
        let (prompt, copied) = self.pane_tree.apply_tab_context_action(
            pane_id,
            tab_index,
            action,
            ws_root.as_deref(),
            cx,
        );
        if let Some(text) = copied {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            self.status_notice = Some(format!("Copied {text}"));
        }
        if let Some(pending) = prompt {
            self.pending_close_prompt = Some(pending);
        }
        self.prune_auto_save_tasks(cx);
        self.refresh_outline(cx);
        self.rebuild_explorer_rows(cx);
        self.save_current_session(cx);
        self.refocus_editor_or_root(window, cx);
        cx.notify();
    }

    pub fn stage_git_path(&mut self, rel_path: PathBuf, cx: &mut Context<Self>) {
        let Some(git) = self.git.clone() else {
            return;
        };
        let bg = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let res = bg.spawn(async move { git.stage_path(&rel_path) }).await;
            let _ = this.update(cx, |view, cx| {
                match res {
                    Ok(()) => {
                        view.git_panel.last_error = None;
                        view.refresh_git_state_async(cx);
                    }
                    Err(err) => {
                        view.git_panel.last_error = Some(err.to_string());
                        view.push_toast(ToastLevel::Error, format!("Stage failed: {err}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn unstage_git_path(&mut self, rel_path: PathBuf, cx: &mut Context<Self>) {
        let Some(git) = self.git.clone() else {
            return;
        };
        let bg = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let res = bg.spawn(async move { git.unstage_path(&rel_path) }).await;
            let _ = this.update(cx, |view, cx| {
                match res {
                    Ok(()) => {
                        view.git_panel.last_error = None;
                        view.refresh_git_state_async(cx);
                    }
                    Err(err) => {
                        view.git_panel.last_error = Some(err.to_string());
                        view.push_toast(ToastLevel::Error, format!("Unstage failed: {err}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn commit_staged_changes(&mut self, cx: &mut Context<Self>) {
        if self.git_commit_in_flight {
            return;
        }
        let Some(git) = self.git.clone() else {
            self.push_toast(ToastLevel::Warning, "No Git repository active".to_string(), cx);
            return;
        };
        self.git_commit_in_flight = true;
        let message = self.git_panel.commit_message.clone();
        let bg = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let res = bg.spawn(async move { git.commit_staged(&message) }).await;
            let _ = this.update(cx, |view, cx| {
                view.git_commit_in_flight = false;
                match res {
                    Ok(oid) => {
                        view.git_panel.commit_message.clear();
                        view.git_panel.last_error = None;
                        view.git_commit_focused = false;
                        view.refresh_git_state_async(cx);
                        let short = &oid[..oid.len().min(7)];
                        view.push_toast(ToastLevel::Info, format!("Committed {short}"), cx);
                    }
                    Err(err) => {
                        view.git_panel.last_error = Some(err.to_string());
                        view.push_toast(ToastLevel::Error, format!("Commit failed: {err}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_sidebar_search(&mut self) {
        if let Some(ws) = &self.workspace
            && !self.sidebar_search_query.is_empty()
        {
            self.sidebar_search_results = ws
                .search_text(&self.sidebar_search_query, 150)
                .unwrap_or_default();
        } else {
            self.sidebar_search_results.clear();
        }
    }

    fn collect_problems(&self, cx: &App) -> Vec<ProblemEntry> {
        let mut path_by_buf: HashMap<BufferId, Option<PathBuf>> = HashMap::new();
        for (_, _, editor) in self.pane_tree.all_editors() {
            let buf = editor.read(cx).buffer();
            path_by_buf.insert(buf.id(), buf.path().cloned());
        }

        let all_diags = if let Some(lsp) = &self.lsp {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lsp.all_diagnostics()))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let mut problems = Vec::new();
        for (buf_id, diags) in all_diags {
            let path = path_by_buf.get(&buf_id).cloned().flatten();
            let display = path
                .as_ref()
                .and_then(|p| {
                    self.workspace_root()
                        .and_then(|r| p.strip_prefix(r).ok().map(Path::to_path_buf))
                        .or_else(|| Some(p.clone()))
                })
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|| format!("buffer#{}", buf_id.0));
            for diagnostic in diags {
                problems.push(ProblemEntry {
                    path: path.clone(),
                    buffer_id: buf_id,
                    display_label: display.clone(),
                    diagnostic,
                });
            }
        }

        // Also include diagnostics cached directly on open editors if not returned by LSP list.
        if problems.is_empty() {
            for (_, _, editor) in self.pane_tree.all_editors() {
                let ed = editor.read(cx);
                let buf = ed.buffer();
                let path = buf.path().cloned();
                let display = path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("buffer#{}", buf.id().0));
                for diagnostic in ed.diagnostics().iter().cloned() {
                    problems.push(ProblemEntry {
                        path: path.clone(),
                        buffer_id: buf.id(),
                        display_label: display.clone(),
                        diagnostic,
                    });
                }
            }
        }
        problems
    }

    fn handle_inline_prompt_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => {
                self.inline_prompt = None;
                self.refocus_editor_or_root(window, cx);
                cx.notify();
            }
            "enter" => {
                self.submit_inline_prompt(window, cx);
            }
            "backspace" => {
                if let Some(prompt) = &mut self.inline_prompt {
                    prompt.query.pop();
                    prompt.error = None;
                }
                cx.notify();
            }
            _ => {
                if let Some(ch) = extract_printable_char(&event.keystroke)
                    && let Some(prompt) = &mut self.inline_prompt
                {
                    prompt.query.push_str(&ch);
                    prompt.error = None;
                    cx.notify();
                }
            }
        }
        cx.stop_propagation();
    }

    fn handle_overlay_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => {
                self.cancel_fuzzy_stream();
                self.overlay_mode = OverlayMode::None;
                self.refocus_editor_or_root(window, cx);
                cx.notify();
            }
            "up" => {
                self.overlay_selected = self.overlay_selected.saturating_sub(1);
                cx.notify();
            }
            "down" => {
                let count = self.overlay_result_count();
                if count > 0 {
                    self.overlay_selected = (self.overlay_selected + 1).min(count - 1);
                }
                cx.notify();
            }
            "enter" => {
                self.activate_overlay_item(self.overlay_selected, window, cx);
            }
            "backspace" => {
                self.overlay_query.pop();
                self.overlay_selected = 0;
                self.refresh_overlay_results(cx);
                cx.notify();
            }
            _ => {
                if let Some(ch) = extract_printable_char(&event.keystroke) {
                    self.overlay_query.push_str(&ch);
                    self.overlay_selected = 0;
                    self.refresh_overlay_results(cx);
                    cx.notify();
                }
            }
        }
        cx.stop_propagation();
    }

    fn handle_sidebar_search_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => {
                self.sidebar_search_focused = false;
                self.refocus_editor_or_root(window, cx);
                cx.notify();
            }
            "enter" => {
                self.refresh_sidebar_search();
                cx.notify();
            }
            "backspace" => {
                self.sidebar_search_query.pop();
                self.refresh_sidebar_search();
                cx.notify();
            }
            _ => {
                if let Some(ch) = extract_printable_char(&event.keystroke) {
                    self.sidebar_search_query.push_str(&ch);
                    self.refresh_sidebar_search();
                    cx.notify();
                }
            }
        }
        cx.stop_propagation();
    }

    fn handle_git_commit_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mods = to_api_modifiers(&event.keystroke.modifiers);
        if mods.matches_primary() && event.keystroke.key == "enter" {
            self.commit_staged_changes(cx);
            cx.stop_propagation();
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                self.git_commit_focused = false;
                self.refocus_editor_or_root(window, cx);
                cx.notify();
            }
            "enter" => {
                self.commit_staged_changes(cx);
            }
            "backspace" => {
                self.git_panel.commit_message.pop();
                cx.notify();
            }
            _ => {
                if let Some(ch) = extract_printable_char(&event.keystroke) {
                    self.git_panel.commit_message.push_str(&ch);
                    cx.notify();
                }
            }
        }
        cx.stop_propagation();
    }

    fn handle_extensions_search_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => {
                self.extensions_search_focused = false;
                self.refocus_editor_or_root(window, cx);
                cx.notify();
            }
            "enter" => {
                cx.notify();
            }
            "backspace" => {
                self.extensions_panel.search_query.pop();
                cx.notify();
            }
            _ => {
                if let Some(ch) = extract_printable_char(&event.keystroke) {
                    self.extensions_panel.search_query.push_str(&ch);
                    cx.notify();
                }
            }
        }
        cx.stop_propagation();
    }

    fn handle_terminal_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" {
            self.terminal_focused = false;
            self.refocus_editor_or_root(window, cx);
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if let Some(term) = &self.terminal {
            let mods = to_api_modifiers(&event.keystroke.modifiers);
            if mods.ctrl && !mods.alt && !mods.meta && event.keystroke.key == "c" {
                let _ = term.write_input(b"\x03");
                cx.notify();
                cx.stop_propagation();
                return;
            }
            match event.keystroke.key.as_str() {
                "enter" => {
                    let _ = term.write_input(b"\r\n");
                }
                "backspace" => {
                    let _ = term.write_input(b"\x7f");
                }
                "tab" => {
                    let _ = term.write_input(b"\t");
                }
                "up" => {
                    let _ = term.write_input(b"\x1b[A");
                }
                "down" => {
                    let _ = term.write_input(b"\x1b[B");
                }
                "right" => {
                    let _ = term.write_input(b"\x1b[C");
                }
                "left" => {
                    let _ = term.write_input(b"\x1b[D");
                }
                _ => {
                    if let Some(ch) = extract_printable_char(&event.keystroke) {
                        let _ = term.write_input(ch.as_bytes());
                    }
                }
            }
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_k_chord {
            self.pending_k_chord = false;
            let mods = to_api_modifiers(&event.keystroke.modifiers);
            if event.keystroke.key.eq_ignore_ascii_case("z") && !mods.alt && !mods.shift {
                self.status_notice = None;
                self.toggle_zen_mode(window, cx);
            } else {
                self.status_notice = None;
                cx.notify();
            }
            cx.stop_propagation();
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_close_prompt.is_some() {
            if event.keystroke.key == "escape" {
                self.pending_close_prompt = None;
                self.refocus_editor_or_root(window, cx);
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }

        if self.inline_prompt.is_some() {
            self.handle_inline_prompt_key(event, window, cx);
            return;
        }

        if self.overlay_mode != OverlayMode::None {
            self.handle_overlay_key(event, window, cx);
            return;
        }

        if event.keystroke.key == "escape"
            && (self.active_menu != TopMenu::None
                || self.tab_context_menu.is_some()
                || self.explorer_context_menu.is_some()
                || self.tab_overflow_pane.is_some())
        {
            self.active_menu = TopMenu::None;
            self.tab_context_menu = None;
            self.explorer_context_menu = None;
            self.tab_overflow_pane = None;
            cx.notify();
            cx.stop_propagation();
            return;
        }

        let mods = to_api_modifiers(&event.keystroke.modifiers);
        if mods.matches_primary()
            && !mods.alt
            && !mods.shift
            && event.keystroke.key.eq_ignore_ascii_case("k")
        {
            self.pending_k_chord = true;
            self.status_notice = Some("Chord: K pressed — press Z for Zen Mode".to_string());
            cx.notify();
            cx.stop_propagation();
            return;
        }

        if let Some(action) = map_keystroke_with_keymaps(
            &event.keystroke,
            self.config.editor.tab_size,
            self.config.editor.insert_spaces,
            &self.config.keymaps,
        ) && action.is_workspace_action()
        {
            self.handle_workspace_action(action, window, cx);
            cx.stop_propagation();
            return;
        }

        if self.dock.left_visible
            && self.dock.left_tab == LeftSidebarTab::Search
            && self.sidebar_search_focused
        {
            self.handle_sidebar_search_key(event, window, cx);
            return;
        }

        if self.dock.left_visible
            && self.dock.left_tab == LeftSidebarTab::SourceControl
            && self.git_commit_focused
        {
            self.handle_git_commit_key(event, window, cx);
            return;
        }

        if self.dock.left_visible
            && self.dock.left_tab == LeftSidebarTab::Extensions
            && self.extensions_search_focused
        {
            self.handle_extensions_search_key(event, window, cx);
            return;
        }

        if self.terminal_visible() && self.terminal_focused {
            self.handle_terminal_key(event, window, cx);
        }
    }

    fn begin_sash_drag(
        &mut self,
        target: SashTarget,
        ev: &MouseDownEvent,
    ) {
        let (start_size, start_ratios, container_extent) = match &target {
            SashTarget::LeftSidebar => (self.dock.left_width, Vec::new(), 1.0),
            SashTarget::RightSidebar => (self.dock.right_width, Vec::new(), 1.0),
            SashTarget::BottomDock => (self.dock.bottom_height, Vec::new(), 1.0),
            SashTarget::PaneSplit { path, .. } => {
                let ratios = self.pane_tree.split_ratios(path).unwrap_or_default();
                let extent = self
                    .split_extents
                    .borrow()
                    .get(path)
                    .copied()
                    .unwrap_or(600.0)
                    .max(120.0);
                (0.0, ratios, extent)
            }
        };
        self.sash_drag_start = Some(SashDragStart {
            target,
            start_x: f32::from(ev.position.x),
            start_y: f32::from(ev.position.y),
            start_size,
            start_ratios,
            container_extent,
        });
    }

    fn handle_sash_drag_move(
        &mut self,
        ev: &DragMoveEvent<SashTarget>,
        cx: &mut Context<Self>,
    ) {
        let Some(origin) = self.sash_drag_start.clone() else {
            return;
        };
        let cur_x = f32::from(ev.event.position.x);
        let cur_y = f32::from(ev.event.position.y);
        match &origin.target {
            SashTarget::LeftSidebar => {
                self.resize_left_sidebar(origin.start_size + (cur_x - origin.start_x), cx);
            }
            SashTarget::RightSidebar => {
                self.resize_right_sidebar(origin.start_size - (cur_x - origin.start_x), cx);
            }
            SashTarget::BottomDock => {
                self.resize_bottom_dock(origin.start_size - (cur_y - origin.start_y), cx);
            }
            SashTarget::PaneSplit {
                path,
                divider_idx,
                axis,
            } => {
                if origin.start_ratios.len() > *divider_idx + 1 {
                    let delta_px = match axis {
                        SplitAxis::Horizontal => cur_x - origin.start_x,
                        SplitAxis::Vertical => cur_y - origin.start_y,
                    };
                    let delta_ratio = delta_px / origin.container_extent.max(120.0);
                    let mut next_ratios = origin.start_ratios;
                    adjust_split_ratios(&mut next_ratios, *divider_idx, delta_ratio);
                    self.pane_tree.set_split_ratios(path, next_ratios);
                    cx.notify();
                }
            }
        }
    }

    pub fn workspace_display_name(&self) -> &str {
        &self.workspace_display_name
    }

    fn render_top_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let accent = to_gpui_rgba(self.theme.colors.accent);
        let bg = to_gpui_rgba(self.theme.colors.background);
        let primary_label = primary_key_label();

        let ws_name = self.workspace_display_name().to_string();
        let branch_label = self
            .cached_git_branch
            .clone()
            .unwrap_or_else(|| "no-git".to_string());

        let menu_btn = |id: &'static str, label: &'static str, menu: TopMenu| {
            let active = self.active_menu == menu;
            div()
                .id(id)
                .px_2()
                .py_1()
                .rounded_sm()
                .cursor_pointer()
                .bg(if active { active_line_bg } else { sidebar_bg })
                .text_xs()
                .text_color(if active { accent } else { fg })
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    cx.stop_propagation();
                    this.tab_context_menu = None;
                    this.explorer_context_menu = None;
                    this.tab_overflow_pane = None;
                    this.active_menu = if this.active_menu == menu {
                        TopMenu::None
                    } else {
                        menu
                    };
                    cx.notify();
                }))
                .child(label)
        };

        div()
            .id("workbench-top-bar")
            .h(px(36.0))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .bg(sidebar_bg)
            .border_b_1()
            .border_color(border_color)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(menu_btn("top-menu-file", "File", TopMenu::File))
                    .child(menu_btn("top-menu-edit", "Edit", TopMenu::Edit))
                    .child(menu_btn("top-menu-view", "View", TopMenu::View))
                    .child(
                        div()
                            .id("top-ws-switcher")
                            .ml_1()
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1()
                            .bg(if self.active_menu == TopMenu::WorkspaceSwitcher {
                                active_line_bg
                            } else {
                                bg
                            })
                            .border_1()
                            .border_color(border_color)
                            .text_xs()
                            .text_color(fg)
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                cx.stop_propagation();
                                this.active_menu = if this.active_menu == TopMenu::WorkspaceSwitcher
                                {
                                    TopMenu::None
                                } else {
                                    TopMenu::WorkspaceSwitcher
                                };
                                cx.notify();
                            }))
                            .child(render_icon(IconName::FolderOpen, 13.0, accent))
                            .child(ws_name.clone())
                            .child(render_icon(IconName::ChevronDown, 11.0, muted_fg)),
                    ),
            )
            .child(
                div()
                    .id("top-quick-open-pill")
                    .flex_1()
                    .max_w(px(360.0))
                    .h(px(24.0))
                    .px_2()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(bg)
                    .border_1()
                    .border_color(border_color)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .text_xs()
                    .text_color(muted_fg)
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.open_overlay_focused(OverlayMode::FuzzyFinder, window, cx);
                    }))
                    .child(render_icon(IconName::Search, 12.0, muted_fg))
                    .child(format!("{ws_name} — Quick Open ({primary_label}+P)")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("top-git-branch-pill")
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(bg)
                            .border_1()
                            .border_color(border_color)
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .text_color(fg)
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.set_left_sidebar_tab(LeftSidebarTab::SourceControl, cx);
                            }))
                            .child(render_icon(IconName::GitBranch, 12.0, accent))
                            .child(branch_label),
                    )
                    .child(
                        div()
                            .id("top-toggle-left")
                            .p_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if self.dock.left_visible {
                                active_line_bg
                            } else {
                                sidebar_bg
                            })
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.toggle_left_sidebar(cx);
                            }))
                            .child(render_icon(
                                IconName::PanelLeft,
                                15.0,
                                if self.dock.left_visible {
                                    accent
                                } else {
                                    muted_fg
                                },
                            )),
                    )
                    .child(
                        div()
                            .id("top-toggle-bottom")
                            .p_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if self.dock.bottom_visible {
                                active_line_bg
                            } else {
                                sidebar_bg
                            })
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.toggle_bottom_dock(window, cx);
                            }))
                            .child(render_icon(
                                IconName::PanelBottom,
                                15.0,
                                if self.dock.bottom_visible {
                                    accent
                                } else {
                                    muted_fg
                                },
                            )),
                    )
                    .child(
                        div()
                            .id("top-toggle-right")
                            .p_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if self.dock.right_visible {
                                active_line_bg
                            } else {
                                sidebar_bg
                            })
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.toggle_right_sidebar(cx);
                            }))
                            .child(render_icon(
                                IconName::PanelRight,
                                15.0,
                                if self.dock.right_visible {
                                    accent
                                } else {
                                    muted_fg
                                },
                            )),
                    )
                    .child(
                        div()
                            .id("top-toggle-zen")
                            .p_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if self.dock.zen_mode {
                                active_line_bg
                            } else {
                                sidebar_bg
                            })
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.toggle_zen_mode(window, cx);
                            }))
                            .child(render_icon(
                                IconName::Zen,
                                15.0,
                                if self.dock.zen_mode {
                                    accent
                                } else {
                                    muted_fg
                                },
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_activity_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let accent = to_gpui_rgba(self.theme.colors.accent);

        let mut bar = div()
            .id("workbench-activity-bar")
            .w(px(44.0))
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .py_2()
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(border_color);

        let mut top_icons = div().flex().flex_col().items_center().gap_1p5();
        for (idx, tab) in LeftSidebarTab::ALL.into_iter().enumerate() {
            let is_active = self.dock.left_visible && self.dock.left_tab == tab;
            let badge_count = if tab == LeftSidebarTab::SourceControl {
                self.git_panel.statuses.len()
            } else {
                0
            };

            let mut item = div()
                .id(("act-tab", idx))
                .w(px(36.0))
                .h(px(34.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .cursor_pointer()
                .bg(if is_active {
                    active_line_bg
                } else {
                    sidebar_bg
                })
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    this.set_left_sidebar_tab(tab, cx);
                }))
                .child(render_icon(
                    tab.icon(),
                    18.0,
                    if is_active { accent } else { muted_fg },
                ));

            if is_active {
                item = item.border_l_2().border_color(accent);
            }
            if badge_count > 0 {
                item = item.child(
                    div()
                        .ml_0p5()
                        .text_xs()
                        .text_color(accent)
                        .child(format!("{badge_count}")),
                );
            }
            top_icons = top_icons.child(item);
        }

        let bottom_icons = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .id("act-terminal")
                    .w(px(36.0))
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if self.terminal_visible() {
                        active_line_bg
                    } else {
                        sidebar_bg
                    })
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.toggle_terminal(window, cx);
                    }))
                    .child(render_icon(
                        IconName::Terminal,
                        17.0,
                        if self.terminal_visible() {
                            accent
                        } else {
                            muted_fg
                        },
                    )),
            )
            .child(
                div()
                    .id("act-open-folder")
                    .w(px(36.0))
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.open_folder_dialog(window, cx);
                    }))
                    .child(render_icon(IconName::FolderOpen, 17.0, muted_fg)),
            );

        bar = bar.child(top_icons).child(bottom_icons);
        bar.into_any_element()
    }

    fn render_left_sidebar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.dock.left_visible || self.dock.zen_mode {
            return None;
        }
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let border_color = to_gpui_rgba(self.theme.colors.border);

        let body: AnyElement = match self.dock.left_tab {
            LeftSidebarTab::Explorer => self.render_explorer_panel(cx),
            LeftSidebarTab::Search => self.render_search_panel(cx),
            LeftSidebarTab::SourceControl => self.render_git_panel(cx),
            LeftSidebarTab::Debug => self.render_placeholder_panel(
                "RUN & DEBUG",
                "Debugger integration (DAP) is scheduled for Phase C.",
            ),
            LeftSidebarTab::Extensions => self.render_extensions_sidebar(cx),
        };

        let panel = div()
            .id("workbench-left-sidebar")
            .w(px(self.dock.left_width))
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(sidebar_bg)
            .child(body);

        let sash = div()
            .id("sash-left-sidebar")
            .w(px(4.0))
            .h_full()
            .cursor_col_resize()
            .bg(border_color)
            .hover(|s| s.bg(to_gpui_rgba(self.theme.colors.accent)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _window, _cx| {
                    this.begin_sash_drag(SashTarget::LeftSidebar, ev);
                }),
            )
            .on_drag(SashTarget::LeftSidebar, |_, _, _, cx| {
                cx.new(|_| EmptyDragPreview)
            });

        Some(
            div()
                .h_full()
                .flex()
                .overflow_hidden()
                .child(panel)
                .child(sash)
                .into_any_element(),
        )
    }

    fn render_explorer_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let bg = to_gpui_rgba(self.theme.colors.background);
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let accent = to_gpui_rgba(self.theme.colors.accent);
        let error_color = to_gpui_rgba(seef_api::ColorToken::rgb(0xF3, 0x8B, 0xA8));

        let ws_name = self.workspace_display_name().to_uppercase();
        let active_path = self
            .active_editor()
            .and_then(|ed| ed.read(cx).buffer().path().cloned());
        let drag_bg = active_line_bg;
        let drag_fg = fg;
        let drag_border = accent;

        let header = div()
            .id("explorer-header")
            .h(px(28.0))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(border_color)
            .text_xs()
            .text_color(muted_fg)
            .on_drop::<DraggedExplorerPath>(cx.listener(
                |this, dragged: &DraggedExplorerPath, _window, cx| {
                    if let Some(ws) = &this.workspace {
                    match ws.move_path(&dragged.relative_path, Path::new("")) {
                        Ok(_) => this.refresh_sidebar_with_diags(cx),
                        Err(err) => {
                            this.push_toast(ToastLevel::Error, format!("Move failed: {err}"), cx);
                        }
                    }
                }
                cx.notify();
                },
            ))
            .child(format!("EXPLORER · {ws_name}"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("exp-new-file")
                            .p_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.start_inline_prompt(InlinePromptKind::NewFile, window, cx);
                            }))
                            .child(render_icon(IconName::Plus, 13.0, accent)),
                    )
                    .child(
                        div()
                            .id("exp-new-folder")
                            .p_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.start_inline_prompt(InlinePromptKind::NewFolder, window, cx);
                            }))
                            .child(render_icon(IconName::NewFolder, 13.0, fg)),
                    )
                    .child(
                        div()
                            .id("exp-collapse-all")
                            .p_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.explorer.collapse_all();
                                this.rebuild_explorer_rows(cx);
                                cx.notify();
                            }))
                            .child(render_icon(IconName::CollapseAll, 13.0, muted_fg)),
                    )
                    .child(
                        div()
                            .id("exp-refresh")
                            .p_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.refresh_sidebar_with_diags(cx);
                                cx.notify();
                            }))
                            .child(render_icon(IconName::Refresh, 13.0, muted_fg)),
                    ),
            );

        let mode_btn = |id: &'static str, label: &'static str, mode: ExplorerViewMode| {
            let active = self.explorer.view_mode() == mode;
            div()
                .id(id)
                .px_1()
                .py_0p5()
                .rounded_sm()
                .cursor_pointer()
                .bg(if active { active_line_bg } else { sidebar_bg })
                .text_color(if active { accent } else { muted_fg })
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    this.explorer.set_view_mode(mode);
                    this.rebuild_explorer_rows(cx);
                    cx.notify();
                }))
                .child(label)
        };

        let toolbar = div()
            .h(px(26.0))
            .w_full()
            .px_1p5()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(border_color)
            .text_xs()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(mode_btn("exp-mode-tree", "Tree", ExplorerViewMode::ProjectTree))
                    .child(mode_btn(
                        "exp-mode-compact",
                        "Cmp",
                        ExplorerViewMode::CompactFolders,
                    ))
                    .child(mode_btn(
                        "exp-mode-changed",
                        "Chg",
                        ExplorerViewMode::ChangedFiles,
                    ))
                    .child(mode_btn("exp-mode-outline", "Out", ExplorerViewMode::Outline))
                    .child(mode_btn("exp-mode-pkg", "Pkg", ExplorerViewMode::FlatPackage)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(
                        div()
                            .id("exp-toggle-hidden")
                            .px_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if self.explorer.show_hidden {
                                active_line_bg
                            } else {
                                sidebar_bg
                            })
                            .text_color(if self.explorer.show_hidden {
                                accent
                            } else {
                                muted_fg
                            })
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.explorer.show_hidden = !this.explorer.show_hidden;
                                this.refresh_sidebar_with_diags(cx);
                                cx.notify();
                            }))
                            .child(".*"),
                    )
                    .child(
                        div()
                            .id("exp-toggle-ignored")
                            .px_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if self.explorer.show_ignored {
                                active_line_bg
                            } else {
                                sidebar_bg
                            })
                            .text_color(if self.explorer.show_ignored {
                                accent
                            } else {
                                muted_fg
                            })
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.explorer.show_ignored = !this.explorer.show_ignored;
                                this.refresh_sidebar_with_diags(cx);
                                cx.notify();
                            }))
                            .child("ign"),
                    ),
            );

        let mut panel = div()
            .flex_1()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(toolbar);

        // Open Editors section
        let all_open = self.pane_tree.all_editors();
        let open_header = div()
            .id("open-editors-header")
            .h(px(22.0))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .border_b_1()
            .border_color(border_color)
            .text_xs()
            .text_color(muted_fg)
            .on_click(cx.listener(|this, _ev, _window, cx| {
                this.explorer.show_open_editors = !this.explorer.show_open_editors;
                cx.notify();
            }))
            .child(render_icon(
                if self.explorer.show_open_editors {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                11.0,
                muted_fg,
            ))
            .child(format!("OPEN EDITORS ({})", all_open.len()));
        panel = panel.child(open_header);

        if self.explorer.show_open_editors && !all_open.is_empty() {
            let active_pane = self.pane_tree.active_pane();
            let active_tab_idx = self
                .pane_tree
                .leaf(active_pane)
                .map(|l| l.active_tab)
                .unwrap_or(0);
            let mut open_list = div()
                .w_full()
                .max_h(px(130.0))
                .flex()
                .flex_col()
                .overflow_hidden()
                .border_b_1()
                .border_color(border_color);
            for (ix, (pane_id, tab_idx, ed)) in all_open.into_iter().take(6).enumerate() {
                let buf = ed.read(cx).buffer();
                let name = buf
                    .path()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Untitled".to_string());
                let dirty = if buf.is_dirty() { " ●" } else { "" };
                let is_curr = pane_id == active_pane && tab_idx == active_tab_idx;
                open_list = open_list.child(
                    div()
                        .id(("open-editor-row", ix))
                        .h(px(21.0))
                        .w_full()
                        .px_2()
                        .flex()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .bg(if is_curr { active_line_bg } else { sidebar_bg })
                        .text_xs()
                        .text_color(if is_curr { accent } else { fg })
                        .on_click(cx.listener(move |this, _ev, window, cx| {
                            this.pane_tree.set_active_pane(pane_id);
                            if let Some(leaf) = this.pane_tree.leaf_mut(pane_id) {
                                leaf.active_tab = tab_idx;
                            }
                            this.refresh_outline(cx);
                            this.refocus_editor_or_root(window, cx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .overflow_hidden()
                                .child(render_icon(IconName::File, 12.0, muted_fg))
                                .child(format!("{name}{dirty}")),
                        )
                        .child(
                            div()
                                .id(("open-editor-close", ix))
                                .px_1()
                                .on_click(cx.listener(move |this, _ev, window, cx| {
                                    cx.stop_propagation();
                                    this.close_tab_in_pane(pane_id, tab_idx, false, window, cx);
                                }))
                                .child(render_icon(IconName::Close, 10.0, muted_fg)),
                        ),
                );
            }
            panel = panel.child(open_list);
        }

        if let Some(prompt) = &self.inline_prompt {
            let (kind_label, prefix_label) = match &prompt.target {
                PromptTarget::NewFile { base_dir } => (
                    "New file",
                    base_dir
                        .as_ref()
                        .map(|p| format!("{}/", p.to_string_lossy().replace('\\', "/")))
                        .unwrap_or_default(),
                ),
                PromptTarget::NewFolder { base_dir } => (
                    "New folder",
                    base_dir
                        .as_ref()
                        .map(|p| format!("{}/", p.to_string_lossy().replace('\\', "/")))
                        .unwrap_or_default(),
                ),
                PromptTarget::Rename { .. } => ("Rename", String::new()),
            };
            let mut prompt_box = div()
                .w_full()
                .px_2()
                .py_1p5()
                .flex()
                .flex_col()
                .gap_1()
                .bg(bg)
                .border_b_1()
                .border_color(accent)
                .text_xs()
                .child(
                    div()
                        .text_color(muted_fg)
                        .child(format!("{kind_label} (Enter / Esc)")),
                )
                .child(
                    div()
                        .px_1p5()
                        .py_1()
                        .rounded_sm()
                        .bg(active_line_bg)
                        .text_color(fg)
                        .child(format!("{prefix_label}{}|", prompt.query)),
                );
            if let Some(err) = &prompt.error {
                prompt_box = prompt_box.child(div().text_color(error_color).child(err.clone()));
            }
            panel = panel.child(prompt_box);
        }

        let count = self.explorer_rows.len();
        if count == 0 {
            panel = panel.child(
                div()
                    .flex_1()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_xs()
                    .text_color(muted_fg)
                    .child(if self.workspace.is_some() {
                        "No entries in current view."
                    } else {
                        "No folder open."
                    })
                    .child(
                        div()
                            .id("exp-empty-open")
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(active_line_bg)
                            .text_color(accent)
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.open_folder_dialog(window, cx);
                            }))
                            .child("Open Folder..."),
                    ),
            );
        } else {
            let active_path_for_tree = active_path;
            panel = panel.child(
                div().flex_1().overflow_hidden().child(
                    uniform_list(
                        "sidebar-tree",
                        count,
                        cx.processor(move |this, range: Range<usize>, _window, cx| {
                            range
                                .filter_map(|ix| this.explorer_rows.get(ix).map(|r| (ix, r)))
                                .map(|(ix, row)| {
                                    let is_selected_dir = row.is_dir
                                        && this
                                            .selected_dir
                                            .as_ref()
                                            .is_some_and(|d| d == &row.relative_path);
                                    let is_active_file = !row.is_dir
                                        && active_path_for_tree
                                            .as_ref()
                                            .is_some_and(|p| p == &row.path);
                                    let is_active = is_active_file || is_selected_dir;
                                    let row_clone = row.clone();
                                    let row_for_ctx = row.clone();
                                    let row_for_drop = row.clone();
                                    let drag_payload = DraggedExplorerPath {
                                        relative_path: row.relative_path.clone(),
                                        label: row.display_label.clone(),
                                    };

                                    let mut item = render_explorer_row(row, is_active, &this.theme)
                                        .id(("tree-entry", ix))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |view, ev: &ClickEvent, window, cx| {
                                            view.explorer_context_menu = None;
                                            if view.explorer.view_mode() == ExplorerViewMode::Outline
                                            {
                                                if let Some((_, line_col)) = row_clone
                                                    .relative_path
                                                    .to_string_lossy()
                                                    .rsplit_once('@')
                                                    && let Some((l, c)) = line_col.split_once(':')
                                                    && let (Ok(line), Ok(col)) =
                                                        (l.parse::<usize>(), c.parse::<usize>())
                                                    && let Some(active) =
                                                        view.active_editor().cloned()
                                                {
                                                    active.update(cx, |ed, cx| {
                                                        ed.set_cursor_position(
                                                            Position { line, col },
                                                            cx,
                                                        );
                                                    });
                                                    view.refocus_editor_or_root(window, cx);
                                                }
                                                cx.notify();
                                                return;
                                            }
                                            if row_clone.is_dir {
                                                if let Some(ws) = view.workspace.clone() {
                                                    view.explorer.toggle_expand(
                                                        ws.as_ref(),
                                                        &row_clone.relative_path,
                                                    );
                                                    view.selected_dir =
                                                        Some(row_clone.relative_path.clone());
                                                    view.rebuild_explorer_rows(cx);
                                                    view.save_current_session(cx);
                                                }
                                                cx.notify();
                                            } else {
                                                view.selected_dir = row_clone
                                                    .relative_path
                                                    .parent()
                                                    .filter(|p| !p.as_os_str().is_empty())
                                                    .map(Path::to_path_buf);
                                                let as_preview = ev.click_count() < 2;
                                                if let Err(err) = view.open_file_tab_with_preview(
                                                    row_clone.path.clone(),
                                                    as_preview,
                                                    window,
                                                    cx,
                                                ) {
                                                    view.push_toast(
                                                        ToastLevel::Error,
                                                        format!("Open failed: {err}"),
                                                        cx,
                                                    );
                                                }
                                            }
                                        }))
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(move |view, _ev, _window, cx| {
                                                cx.stop_propagation();
                                                view.active_menu = TopMenu::None;
                                                view.tab_context_menu = None;
                                                view.explorer_context_menu =
                                                    Some(ExplorerContextMenuState {
                                                        row: row_for_ctx.clone(),
                                                    });
                                                cx.notify();
                                            }),
                                        )
                                        .on_drag(drag_payload, move |d, _, _, cx| {
                                            cx.new(|_| DragBadge {
                                                label: d.label.clone(),
                                                bg: drag_bg,
                                                fg: drag_fg,
                                                border: drag_border,
                                            })
                                        });

                                    if row_for_drop.is_dir {
                                        item = item.on_drop::<DraggedExplorerPath>(cx.listener(
                                            move |view, dragged: &DraggedExplorerPath, _window, cx| {
                                                if dragged.relative_path
                                                    == row_for_drop.relative_path
                                                {
                                                    return;
                                                }
                                                if let Some(ws) = &view.workspace {
                                                    match ws.move_path(
                                                        &dragged.relative_path,
                                                        &row_for_drop.relative_path,
                                                    ) {
                                                        Ok(_) => {
                                                            view.explorer.expand_dir(
                                                                ws.as_ref(),
                                                                &row_for_drop.relative_path,
                                                            );
                                                            view.refresh_sidebar_with_diags(cx);
                                                        }
                                                        Err(err) => {
                                                            view.push_toast(
                                                                ToastLevel::Error,
                                                                format!("Move failed: {err}"),
                                                                cx,
                                                            );
                                                        }
                                                    }
                                                }
                                                cx.notify();
                                            },
                                        ));
                                    }
                                    item
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .size_full()
                    .track_scroll(self.sidebar_scroll.clone()),
                ),
            );
        }

        panel.into_any_element()
    }

    fn render_search_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let bg = to_gpui_rgba(self.theme.colors.background);
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let accent = to_gpui_rgba(self.theme.colors.accent);
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);

        let count = self.sidebar_search_results.len();
        let ws_root = self.workspace_root();

        let header = div()
            .h(px(28.0))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(border_color)
            .text_xs()
            .text_color(muted_fg)
            .child("SEARCH")
            .child(format!("{count} hits"));

        let query_display = if self.sidebar_search_query.is_empty() && !self.sidebar_search_focused {
            "Click to search project...".to_string()
        } else if self.sidebar_search_focused {
            format!("{}|", self.sidebar_search_query)
        } else {
            self.sidebar_search_query.clone()
        };

        let input_box = div()
            .p_2()
            .border_b_1()
            .border_color(border_color)
            .child(
                div()
                    .id("sidebar-search-input")
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(bg)
                    .border_1()
                    .border_color(if self.sidebar_search_focused {
                        accent
                    } else {
                        border_color
                    })
                    .text_xs()
                    .text_color(if self.sidebar_search_query.is_empty() {
                        muted_fg
                    } else {
                        fg
                    })
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.sidebar_search_focused = true;
                        this.git_commit_focused = false;
                        this.extensions_search_focused = false;
                        this.terminal_focused = false;
                        window.focus(&this.focus_handle);
                        cx.notify();
                    }))
                    .child(query_display),
            );

        let list = if count == 0 {
            div()
                .flex_1()
                .p_3()
                .text_xs()
                .text_color(muted_fg)
                .child(if self.sidebar_search_query.is_empty() {
                    "Type a query to search across workspace files."
                } else {
                    "No matches found."
                })
                .into_any_element()
        } else {
            div()
                .flex_1()
                .overflow_hidden()
                .child(
                    uniform_list(
                        "sidebar-search-results",
                        count,
                        cx.processor(move |this, range: Range<usize>, _window, cx| {
                            range
                                .filter_map(|ix| {
                                    this.sidebar_search_results.get(ix).map(|m| (ix, m))
                                })
                                .map(|(ix, hit)| {
                                    let display_path = ws_root
                                        .as_ref()
                                        .and_then(|r| hit.path.strip_prefix(r).ok())
                                        .unwrap_or(hit.path.as_path())
                                        .to_string_lossy()
                                        .replace('\\', "/");
                                    let path_clone = hit.path.clone();
                                    let pos = Position {
                                        line: hit.line,
                                        col: hit.col,
                                    };
                                    div()
                                        .id(("sidebar-search-hit", ix))
                                        .h(px(36.0))
                                        .w_full()
                                        .px_2()
                                        .py_0p5()
                                        .flex()
                                        .flex_col()
                                        .justify_center()
                                        .cursor_pointer()
                                        .bg(sidebar_bg)
                                        .hover(|s| s.bg(active_line_bg))
                                        .text_xs()
                                        .overflow_hidden()
                                        .on_click(cx.listener(move |view, _ev, window, cx| {
                                            if let Err(err) = view.open_file_at_position(
                                                path_clone.clone(),
                                                pos,
                                                window,
                                                cx,
                                            ) {
                                                view.push_toast(
                                                    ToastLevel::Error,
                                                    format!("Open failed: {err}"),
                                                    cx,
                                                );
                                            }
                                        }))
                                        .child(
                                            div()
                                                .text_color(accent)
                                                .child(format!("{display_path}:{}", hit.line + 1)),
                                        )
                                        .child(div().text_color(fg).child(hit.line_text.clone()))
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .size_full()
                    .track_scroll(self.search_sidebar_scroll.clone()),
                )
                .into_any_element()
        };

        div()
            .flex_1()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(input_box)
            .child(list)
            .into_any_element()
    }

    fn render_git_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let bg = to_gpui_rgba(self.theme.colors.background);
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let accent = to_gpui_rgba(self.theme.colors.accent);
        let error_color = to_gpui_rgba(seef_api::ColorToken::rgb(0xF3, 0x8B, 0xA8));

        let branch = self
            .cached_git_branch
            .as_deref()
            .unwrap_or("detached");
        let staged: Vec<GitFileStatus> = self
            .git_panel
            .staged_entries()
            .into_iter()
            .cloned()
            .collect();
        let changes: Vec<GitFileStatus> = self
            .git_panel
            .worktree_entries()
            .into_iter()
            .cloned()
            .collect();

        let header = div()
            .h(px(28.0))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(border_color)
            .text_xs()
            .text_color(muted_fg)
            .child(format!("SOURCE CONTROL · {branch}"))
            .child(
                div()
                    .id("git-refresh")
                    .p_0p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.refresh_git_state_async(cx);
                    }))
                    .child(render_icon(IconName::Refresh, 13.0, muted_fg)),
            );

        let commit_display =
            if self.git_panel.commit_message.is_empty() && !self.git_commit_focused {
                "Commit message (click to edit)...".to_string()
            } else if self.git_commit_focused {
                format!("{}|", self.git_panel.commit_message)
            } else {
                self.git_panel.commit_message.clone()
            };

        let mut commit_box = div()
            .p_2()
            .flex()
            .flex_col()
            .gap_1p5()
            .border_b_1()
            .border_color(border_color)
            .child(
                div()
                    .id("git-commit-input")
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(bg)
                    .border_1()
                    .border_color(if self.git_commit_focused {
                        accent
                    } else {
                        border_color
                    })
                    .text_xs()
                    .text_color(if self.git_panel.commit_message.is_empty() {
                        muted_fg
                    } else {
                        fg
                    })
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.git_commit_focused = true;
                        this.sidebar_search_focused = false;
                        this.extensions_search_focused = false;
                        this.terminal_focused = false;
                        window.focus(&this.focus_handle);
                        cx.notify();
                    }))
                    .child(commit_display),
            )
            .child(
                div()
                    .id("git-commit-btn")
                    .h(px(24.0))
                    .px_2()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(active_line_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .text_xs()
                    .text_color(accent)
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.commit_staged_changes(cx);
                    }))
                    .child(render_icon(IconName::Check, 12.0, accent))
                    .child(format!("Commit ({})", staged.len())),
            );

        if let Some(err) = &self.git_panel.last_error {
            commit_box = commit_box.child(div().text_xs().text_color(error_color).child(err.clone()));
        }

        let mut list = div().flex_1().flex().flex_col().overflow_hidden().p_1();

        if self.git.is_none() {
            list = list.child(
                div()
                    .p_2()
                    .text_xs()
                    .text_color(muted_fg)
                    .child("Open a Git workspace to view changes."),
            );
        } else {
            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(muted_fg)
                    .child(format!("STAGED CHANGES ({})", staged.len())),
            );
            for (ix, entry) in staged.iter().enumerate() {
                let rel_for_open = entry.relative_path.clone();
                let rel_for_unstage = entry.relative_path.clone();
                list = list.child(
                    div()
                        .id(("git-staged-row", ix))
                        .flex()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _ev, window, cx| {
                            this.open_git_diff_for_entry(&rel_for_open, window, cx);
                        }))
                        .child(div().flex_1().overflow_hidden().child(render_git_status_row(
                            entry,
                            true,
                            &self.theme,
                        )))
                        .child(
                            div()
                                .id(("git-unstage-btn", ix))
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(active_line_bg)
                                .text_xs()
                                .text_color(fg)
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    cx.stop_propagation();
                                    this.unstage_git_path(rel_for_unstage.clone(), cx);
                                }))
                                .child("-"),
                        ),
                );
            }

            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(muted_fg)
                    .child(format!("CHANGES ({})", changes.len())),
            );
            for (ix, entry) in changes.iter().enumerate() {
                let rel_for_open = entry.relative_path.clone();
                let rel_for_stage = entry.relative_path.clone();
                list = list.child(
                    div()
                        .id(("git-worktree-row", ix))
                        .flex()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _ev, window, cx| {
                            this.open_git_diff_for_entry(&rel_for_open, window, cx);
                        }))
                        .child(div().flex_1().overflow_hidden().child(render_git_status_row(
                            entry,
                            false,
                            &self.theme,
                        )))
                        .child(
                            div()
                                .id(("git-stage-btn", ix))
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(active_line_bg)
                                .text_xs()
                                .text_color(accent)
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    cx.stop_propagation();
                                    this.stage_git_path(rel_for_stage.clone(), cx);
                                }))
                                .child("+"),
                        ),
                );
            }
        }

        div()
            .flex_1()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(commit_box)
            .child(list)
            .into_any_element()
    }

    fn render_extensions_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let bg = to_gpui_rgba(self.theme.colors.background);
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let accent = to_gpui_rgba(self.theme.colors.accent);
        let error_color = to_gpui_rgba(seef_api::ColorToken::rgb(0xF3, 0x8B, 0xA8));

        let offline_mode = self.extensions_panel.offline_mode;
        let refreshing = self.extensions_panel.refreshing;

        let mut header_right = div().flex().items_center().gap_1();
        if offline_mode {
            header_right = header_right.child(
                div()
                    .px_1()
                    .py_0p5()
                    .rounded_sm()
                    .bg(active_line_bg)
                    .text_color(error_color)
                    .child("OFFLINE"),
            );
        }
        header_right = header_right.child(
            div()
                .id("extensions-refresh")
                .p_0p5()
                .rounded_sm()
                .cursor_pointer()
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.refresh_extensions_registry(cx);
                }))
                .child(render_icon(
                    IconName::Refresh,
                    13.0,
                    if refreshing { accent } else { muted_fg },
                )),
        );

        let header = div()
            .h(px(28.0))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(border_color)
            .text_xs()
            .text_color(muted_fg)
            .child("EXTENSIONS")
            .child(header_right);

        let query_display = if self.extensions_panel.search_query.is_empty()
            && !self.extensions_search_focused
        {
            "Filter language packs...".to_string()
        } else if self.extensions_search_focused {
            format!("{}|", self.extensions_panel.search_query)
        } else {
            self.extensions_panel.search_query.clone()
        };

        let search_box = div()
            .p_2()
            .border_b_1()
            .border_color(border_color)
            .child(
                div()
                    .id("extensions-search-input")
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(bg)
                    .border_1()
                    .border_color(if self.extensions_search_focused {
                        accent
                    } else {
                        border_color
                    })
                    .text_xs()
                    .text_color(if self.extensions_panel.search_query.is_empty() {
                        muted_fg
                    } else {
                        fg
                    })
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.extensions_search_focused = true;
                        this.sidebar_search_focused = false;
                        this.git_commit_focused = false;
                        this.terminal_focused = false;
                        window.focus(&this.focus_handle);
                        cx.notify();
                    }))
                    .child(query_display),
            );

        let tab_btn = |id: &'static str, label: &'static str, tab: ExtensionsFilterTab| {
            let active = self.extensions_panel.filter_tab == tab;
            div()
                .id(id)
                .px_2()
                .py_0p5()
                .rounded_sm()
                .cursor_pointer()
                .bg(if active { active_line_bg } else { sidebar_bg })
                .text_color(if active { accent } else { muted_fg })
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    this.extensions_panel.filter_tab = tab;
                    cx.notify();
                }))
                .child(label)
        };

        let filter_tabs = div()
            .h(px(26.0))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .border_b_1()
            .border_color(border_color)
            .text_xs()
            .child(tab_btn("ext-tab-all", "All", ExtensionsFilterTab::All))
            .child(tab_btn(
                "ext-tab-installed",
                "Installed",
                ExtensionsFilterTab::Installed,
            ))
            .child(tab_btn(
                "ext-tab-available",
                "Available",
                ExtensionsFilterTab::Available,
            ));

        let filtered: Vec<LanguagePackInfo> = self
            .extensions_panel
            .filtered_packs()
            .into_iter()
            .cloned()
            .collect();
        let count = filtered.len();

        let body: AnyElement = if self.language_packs.is_none() {
            div()
                .flex_1()
                .p_3()
                .text_xs()
                .text_color(muted_fg)
                .child("Language packs disabled in this build.")
                .into_any_element()
        } else if count == 0 {
            div()
                .flex_1()
                .p_3()
                .text_xs()
                .text_color(muted_fg)
                .child("No matching language packs.")
                .into_any_element()
        } else {
            let filtered_rc = Rc::new(filtered);
            div()
                .flex_1()
                .overflow_hidden()
                .child(
                    uniform_list(
                        "extensions-list",
                        count,
                        cx.processor(move |this, range: Range<usize>, _window, cx| {
                            range
                                .filter_map(|ix| filtered_rc.get(ix).map(|p| (ix, p)))
                                .map(|(ix, pack)| {
                                    let pack_id = pack.id.clone();
                                    let row_card =
                                        render_extension_row(pack, offline_mode, &this.theme);

                                    let mut actions = div()
                                        .pr_2()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .text_xs()
                                        .flex_shrink_0();

                                    match pack.state {
                                        PackInstallState::Builtin => {
                                            actions = actions.child(
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded_sm()
                                                    .bg(active_line_bg)
                                                    .text_color(muted_fg)
                                                    .child("Built-in"),
                                            );
                                        }
                                        PackInstallState::Installing => {
                                            actions = actions.child(
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded_sm()
                                                    .bg(active_line_bg)
                                                    .text_color(accent)
                                                    .child("Installing..."),
                                            );
                                        }
                                        PackInstallState::Available | PackInstallState::Failed => {
                                            let label = if pack.state == PackInstallState::Failed {
                                                "Retry"
                                            } else {
                                                "Install"
                                            };
                                            let id_for_click = pack_id.clone();
                                            let mut btn = div()
                                                .id(("ext-install-btn", ix))
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(active_line_bg)
                                                .text_color(if offline_mode {
                                                    muted_fg
                                                } else {
                                                    accent
                                                })
                                                .child(label);
                                            if !offline_mode {
                                                btn = btn.cursor_pointer().on_click(cx.listener(
                                                    move |view, _ev, _window, cx| {
                                                        cx.stop_propagation();
                                                        view.trigger_pack_install(
                                                            id_for_click.clone(),
                                                            cx,
                                                        );
                                                    },
                                                ));
                                            }
                                            actions = actions.child(btn);
                                        }
                                        PackInstallState::Installed => {
                                            let id_for_click = pack_id.clone();
                                            actions = actions.child(
                                                div()
                                                    .id(("ext-uninstall-btn", ix))
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded_sm()
                                                    .cursor_pointer()
                                                    .bg(active_line_bg)
                                                    .text_color(muted_fg)
                                                    .on_click(cx.listener(
                                                        move |view, _ev, _window, cx| {
                                                            cx.stop_propagation();
                                                            view.trigger_pack_uninstall(
                                                                id_for_click.clone(),
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child("Uninstall"),
                                            );
                                        }
                                        PackInstallState::UpdateAvailable => {
                                            let id_for_update = pack_id.clone();
                                            let id_for_uninstall = pack_id;
                                            let mut update_btn = div()
                                                .id(("ext-update-btn", ix))
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(active_line_bg)
                                                .text_color(if offline_mode {
                                                    muted_fg
                                                } else {
                                                    accent
                                                })
                                                .child("Update");
                                            if !offline_mode {
                                                update_btn = update_btn.cursor_pointer().on_click(
                                                    cx.listener(move |view, _ev, _window, cx| {
                                                        cx.stop_propagation();
                                                        view.trigger_pack_update(
                                                            id_for_update.clone(),
                                                            cx,
                                                        );
                                                    }),
                                                );
                                            }
                                            actions = actions.child(update_btn).child(
                                                div()
                                                    .id(("ext-uninstall-upd-btn", ix))
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded_sm()
                                                    .cursor_pointer()
                                                    .bg(active_line_bg)
                                                    .text_color(muted_fg)
                                                    .on_click(cx.listener(
                                                        move |view, _ev, _window, cx| {
                                                            cx.stop_propagation();
                                                            view.trigger_pack_uninstall(
                                                                id_for_uninstall.clone(),
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child("Uninstall"),
                                            );
                                        }
                                    }

                                    div()
                                        .id(("extension-row", ix))
                                        .h(px(62.0))
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .border_b_1()
                                        .border_color(border_color)
                                        .bg(sidebar_bg)
                                        .child(div().flex_1().overflow_hidden().child(row_card))
                                        .child(actions)
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .size_full()
                    .track_scroll(self.extensions_scroll.clone()),
                )
                .into_any_element()
        };

        div()
            .flex_1()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(search_box)
            .child(filter_tabs)
            .child(body)
            .into_any_element()
    }

    fn render_placeholder_panel(&self, title: &str, message: &str) -> AnyElement {
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);

        div()
            .flex_1()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(28.0))
                    .w_full()
                    .px_2()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(border_color)
                    .text_xs()
                    .text_color(muted_fg)
                    .child(title.to_string()),
            )
            .child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(muted_fg)
                    .child(message.to_string()),
            )
            .into_any_element()
    }

    fn render_pane_node(
        &self,
        node: &PaneNode,
        path: Vec<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            PaneNode::Leaf(pane_id) => self.render_pane_leaf(*pane_id, cx),
            PaneNode::Split {
                axis,
                ratios,
                children,
            } => {
                let border_color = to_gpui_rgba(self.theme.colors.border);
                let accent = to_gpui_rgba(self.theme.colors.accent);
                let is_horiz = *axis == SplitAxis::Horizontal;

                let mut container = div()
                    .relative()
                    .flex_1()
                    .size_full()
                    .flex()
                    .overflow_hidden();
                if !is_horiz {
                    container = container.flex_col();
                }

                // Zero-hitbox bounds tracker for accurate ratio resizing during sash drags.
                let extents_ref = Rc::clone(&self.split_extents);
                let path_for_measure = path.clone();
                container = container.child(
                    div().absolute().inset_0().child(
                        canvas(
                            move |bounds, _window, _cx| {
                                let extent = if is_horiz {
                                    f32::from(bounds.size.width)
                                } else {
                                    f32::from(bounds.size.height)
                                };
                                extents_ref
                                    .borrow_mut()
                                    .insert(path_for_measure.clone(), extent);
                            },
                            |_, _, _, _| {},
                        )
                        .size_full(),
                    ),
                );

                for (idx, child) in children.iter().enumerate() {
                    if idx > 0 {
                        let divider_idx = idx - 1;
                        let target = SashTarget::PaneSplit {
                            path: path.clone(),
                            divider_idx,
                            axis: *axis,
                        };
                        let target_for_drag = target.clone();
                        let sash_id: gpui::SharedString = format!(
                            "pane-sash-{}-{}",
                            path.iter()
                                .map(|i| i.to_string())
                                .collect::<Vec<_>>()
                                .join("_"),
                            divider_idx
                        )
                        .into();
                        let mut sash = div()
                            .id(sash_id)
                            .bg(border_color)
                            .hover(|s| s.bg(accent))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &MouseDownEvent, _window, _cx| {
                                    this.begin_sash_drag(target.clone(), ev);
                                }),
                            )
                            .on_drag(target_for_drag, |_, _, _, cx| {
                                cx.new(|_| EmptyDragPreview)
                            });
                        if is_horiz {
                            sash = sash.w(px(4.0)).h_full().cursor_col_resize();
                        } else {
                            sash = sash.h(px(4.0)).w_full().cursor_row_resize();
                        }
                        container = container.child(sash);
                    }

                    let ratio = ratios
                        .get(idx)
                        .copied()
                        .unwrap_or(1.0 / children.len().max(1) as f32);
                    let mut child_path = path.clone();
                    child_path.push(idx);
                    let child_el = self.render_pane_node(child, child_path, cx);
                    container = container.child(
                        div()
                            .flex_basis(relative(ratio))
                            .flex_grow()
                            .flex_shrink()
                            .overflow_hidden()
                            .flex()
                            .child(child_el),
                    );
                }

                container.into_any_element()
            }
        }
    }

    fn render_pane_leaf(&self, pane_id: PaneId, cx: &mut Context<Self>) -> AnyElement {
        let bg = to_gpui_rgba(self.theme.colors.background);
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let accent = to_gpui_rgba(self.theme.colors.accent);
        let primary_label = primary_key_label();
        let drop_highlight = gpui::Rgba { a: 0.22, ..accent };

        let Some(leaf) = self.pane_tree.leaf(pane_id) else {
            return div().flex_1().into_any_element();
        };
        let is_focused_pane = self.pane_tree.active_pane() == pane_id;

        // Tab Bar
        let mut tabs_row = div().flex_1().h_full().flex().items_center().overflow_hidden();
        for (idx, tab) in leaf.tabs.iter().enumerate() {
            let buf = tab.editor.read(cx).buffer();
            let name = buf
                .path()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Untitled".to_string());
            let dirty = if buf.is_dirty() { " ●" } else { "" };
            let pin_prefix = if tab.is_pinned { "📌 " } else { "" };
            let active = idx == leaf.active_tab;
            let is_preview = tab.is_preview;
            let tab_label_text = format!("{pin_prefix}{name}{dirty}");
            let drag_payload = DraggedTab {
                pane_id,
                tab_index: idx,
                label: name.clone(),
            };
            let drag_bg = active_line_bg;
            let drag_fg = fg;
            let drag_border = accent;

            let file_icon = if name.ends_with(".rs")
                || name.ends_with(".ts")
                || name.ends_with(".py")
                || name.ends_with(".js")
            {
                IconName::FileCode
            } else {
                IconName::File
            };

            let mut tab_el = div()
                .id(("tab", (pane_id.0 as usize) * 10_000 + idx))
                .px_2p5()
                .h_full()
                .flex()
                .items_center()
                .gap_1p5()
                .cursor_pointer()
                .text_xs()
                .bg(if active { bg } else { sidebar_bg })
                .text_color(if active {
                    if is_preview { accent } else { fg }
                } else {
                    muted_fg
                })
                .border_r_1()
                .border_color(border_color)
                .on_click(cx.listener(move |view, ev: &ClickEvent, window, cx| {
                    view.tab_context_menu = None;
                    view.pane_tree.set_active_pane(pane_id);
                    if let Some(leaf) = view.pane_tree.leaf_mut(pane_id) {
                        leaf.active_tab = idx;
                    }
                    if ev.click_count() >= 2 {
                        view.pane_tree.promote_preview(pane_id, idx);
                    }
                    view.terminal_focused = false;
                    view.refresh_outline(cx);
                    view.refocus_editor_or_root(window, cx);
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, _ev, _window, cx| {
                        cx.stop_propagation();
                        view.active_menu = TopMenu::None;
                        view.explorer_context_menu = None;
                        view.tab_context_menu = Some(TabContextMenuState {
                            pane_id,
                            tab_index: idx,
                        });
                        cx.notify();
                    }),
                )
                .on_drag(drag_payload, move |d, _, _, cx| {
                    cx.new(|_| DragBadge {
                        label: d.label.clone(),
                        bg: drag_bg,
                        fg: drag_fg,
                        border: drag_border,
                    })
                });

            if active && is_focused_pane {
                tab_el = tab_el.border_t_2().border_color(accent);
            }

            tab_el = tab_el
                .child(render_icon(
                    file_icon,
                    12.0,
                    if active { accent } else { muted_fg },
                ))
                .child(tab_label_text)
                .child(
                    div()
                        .id(("tab-close", (pane_id.0 as usize) * 10_000 + idx))
                        .p_0p5()
                        .rounded_sm()
                        .on_click(cx.listener(move |view, _ev, window, cx| {
                            cx.stop_propagation();
                            view.close_tab_in_pane(pane_id, idx, false, window, cx);
                        }))
                        .child(render_icon(IconName::Close, 10.0, muted_fg)),
                );

            tabs_row = tabs_row.child(tab_el);
        }

        let tab_bar = div()
            .h(px(34.0))
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .bg(sidebar_bg)
            .border_b_1()
            .border_color(border_color)
            .child(tabs_row)
            .child(
                div()
                    .px_1p5()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .child(
                        div()
                            .id(("tabbar-overflow", pane_id.0 as usize))
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(active_line_bg)
                            .text_color(muted_fg)
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                cx.stop_propagation();
                                this.tab_overflow_pane = if this.tab_overflow_pane == Some(pane_id)
                                {
                                    None
                                } else {
                                    Some(pane_id)
                                };
                                cx.notify();
                            }))
                            .child("▾"),
                    )
                    .child(
                        div()
                            .id(("tabbar-new-file", pane_id.0 as usize))
                            .p_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(active_line_bg)
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.start_inline_prompt(InlinePromptKind::NewFile, window, cx);
                            }))
                            .child(render_icon(IconName::Plus, 12.0, fg)),
                    )
                    .child(
                        div()
                            .id(("tabbar-split", pane_id.0 as usize))
                            .p_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(active_line_bg)
                            .on_click(cx.listener(move |this, _ev, window, cx| {
                                this.pane_tree.set_active_pane(pane_id);
                                this.toggle_split_pane(window, cx);
                            }))
                            .child(render_icon(
                                IconName::Split,
                                12.0,
                                if self.has_split_pane() {
                                    accent
                                } else {
                                    muted_fg
                                },
                            )),
                    ),
            );

        let active_tab_editor = leaf.tabs.get(leaf.active_tab).map(|t| t.editor.clone());
        let active_path = active_tab_editor
            .as_ref()
            .and_then(|ed| ed.read(cx).buffer().path().cloned());

        let breadcrumb = active_path.as_ref().map(|path| {
            let rel = self
                .workspace
                .as_ref()
                .and_then(|w| path.strip_prefix(w.root()).ok())
                .unwrap_or(path.as_path());
            let crumb = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("  ›  ");
            div()
                .h(px(22.0))
                .w_full()
                .px_3()
                .flex()
                .items_center()
                .bg(bg)
                .border_b_1()
                .border_color(border_color)
                .text_xs()
                .text_color(muted_fg)
                .child(crumb)
        });

        let make_drop_strip = |id: (&'static str, usize), zone: DropZone| {
            div()
                .id(id)
                .drag_over::<DraggedTab>(move |style, _, _, _| style.bg(drop_highlight))
                .on_drop::<DraggedTab>(cx.listener(
                    move |this, dragged: &DraggedTab, window, cx| {
                        this.pane_tree.dock_tab_to_zone(
                            dragged.pane_id,
                            dragged.tab_index,
                            pane_id,
                            zone,
                        );
                        this.refresh_outline(cx);
                        this.save_current_session(cx);
                        this.refocus_editor_or_root(window, cx);
                        cx.notify();
                    },
                ))
        };

        let body_content: AnyElement = if let Some(ed) = active_tab_editor {
            div()
                .relative()
                .flex_1()
                .size_full()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _ev, _window, cx| {
                        if this.pane_tree.active_pane() != pane_id {
                            this.pane_tree.set_active_pane(pane_id);
                            this.refresh_outline(cx);
                            cx.notify();
                        }
                    }),
                )
                .child(div().size_full().child(ed))
                .drag_over::<DraggedTab>(move |style, _, _, _| {
                    style.border_2().border_color(accent)
                })
                .on_drop::<DraggedTab>(cx.listener(
                    move |this, dragged: &DraggedTab, window, cx| {
                        this.pane_tree.dock_tab_to_zone(
                            dragged.pane_id,
                            dragged.tab_index,
                            pane_id,
                            DropZone::Center,
                        );
                        this.refresh_outline(cx);
                        this.save_current_session(cx);
                        this.refocus_editor_or_root(window, cx);
                        cx.notify();
                    },
                ))
                .child(
                    make_drop_strip(("drop-left", pane_id.0 as usize), DropZone::Left)
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(24.0)),
                )
                .child(
                    make_drop_strip(("drop-right", pane_id.0 as usize), DropZone::Right)
                        .absolute()
                        .right_0()
                        .top_0()
                        .bottom_0()
                        .w(px(24.0)),
                )
                .child(
                    make_drop_strip(("drop-top", pane_id.0 as usize), DropZone::Top)
                        .absolute()
                        .left_0()
                        .right_0()
                        .top_0()
                        .h(px(20.0)),
                )
                .child(
                    make_drop_strip(("drop-bottom", pane_id.0 as usize), DropZone::Bottom)
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(20.0)),
                )
                .into_any_element()
        } else {
            let ws_path_label = self
                .workspace
                .as_ref()
                .map(|w| w.root().display().to_string())
                .unwrap_or_else(|| "No folder open".to_string());
            div()
                .flex_1()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .bg(bg)
                .child(div().text_lg().text_color(fg).child("Seef IDE"))
                .child(
                    div()
                        .text_xs()
                        .text_color(muted_fg)
                        .child(format!("Workspace: {ws_path_label}")),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .id("welcome-open-folder")
                                .px_3()
                                .py_1p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .bg(active_line_bg)
                                .text_color(accent)
                                .on_click(cx.listener(|this, _ev, window, cx| {
                                    this.open_folder_dialog(window, cx);
                                }))
                                .child(format!("Open Folder ({primary_label}+O)")),
                        )
                        .child(
                            div()
                                .id("welcome-new-file")
                                .px_3()
                                .py_1p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .bg(active_line_bg)
                                .text_color(fg)
                                .on_click(cx.listener(|this, _ev, window, cx| {
                                    this.start_inline_prompt(
                                        InlinePromptKind::NewFile,
                                        window,
                                        cx,
                                    );
                                }))
                                .child(format!("New File ({primary_label}+N)")),
                        )
                        .child(
                            div()
                                .id("welcome-quick-open")
                                .px_3()
                                .py_1p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .bg(active_line_bg)
                                .text_color(fg)
                                .on_click(cx.listener(|this, _ev, window, cx| {
                                    this.open_overlay_focused(
                                        OverlayMode::FuzzyFinder,
                                        window,
                                        cx,
                                    );
                                }))
                                .child(format!("Quick Open ({primary_label}+P)")),
                        ),
                )
                .into_any_element()
        };

        let mut leaf_col = div()
            .flex_1()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(tab_bar);

        if let Some(crumb) = breadcrumb {
            leaf_col = leaf_col.child(crumb);
        }

        leaf_col.child(body_content).into_any_element()
    }

    fn render_right_sidebar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.dock.right_visible || self.dock.zen_mode {
            return None;
        }
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let accent = to_gpui_rgba(self.theme.colors.accent);

        let sash = div()
            .id("sash-right-sidebar")
            .w(px(4.0))
            .h_full()
            .cursor_col_resize()
            .bg(border_color)
            .hover(|s| s.bg(accent))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _window, _cx| {
                    this.begin_sash_drag(SashTarget::RightSidebar, ev);
                }),
            )
            .on_drag(SashTarget::RightSidebar, |_, _, _, cx| {
                cx.new(|_| EmptyDragPreview)
            });

        let mut header_tabs = div().flex().items_center().gap_1();
        for (idx, tab) in RightSidebarTab::ALL.into_iter().enumerate() {
            let active = self.dock.right_tab == tab;
            header_tabs = header_tabs.child(
                div()
                    .id(("right-tab", idx))
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if active { active_line_bg } else { sidebar_bg })
                    .text_color(if active { accent } else { muted_fg })
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.set_right_sidebar_tab(tab, cx);
                    }))
                    .child(tab.label()),
            );
        }

        let header = div()
            .h(px(28.0))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(border_color)
            .text_xs()
            .child(header_tabs)
            .child(
                div()
                    .id("right-sidebar-close")
                    .p_0p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.toggle_right_sidebar(cx);
                    }))
                    .child(render_icon(IconName::Close, 12.0, muted_fg)),
            );

        let content: AnyElement = match self.dock.right_tab {
            RightSidebarTab::Outline => {
                let rows = self.outline_panel.flattened_rows();
                let cursor_line = self
                    .active_editor()
                    .map(|e| e.read(cx).buffer().primary_position().line);
                if rows.is_empty() {
                    let msg = if self
                        .active_editor()
                        .is_some_and(|e| e.read(cx).file_tier() != LargeFileTier::Full)
                    {
                        "Outline disabled for large/streaming file tier."
                    } else {
                        "No symbols found in active buffer."
                    };
                    div()
                        .flex_1()
                        .p_3()
                        .text_xs()
                        .text_color(muted_fg)
                        .child(msg)
                        .into_any_element()
                } else {
                    let count = rows.len();
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .child(
                            uniform_list(
                                "right-outline-list",
                                count,
                                cx.processor(move |this, range: Range<usize>, _window, cx| {
                                    let all_rows = this.outline_panel.flattened_rows();
                                    range
                                        .filter_map(|ix| all_rows.get(ix).map(|r| (ix, r)))
                                        .map(|(ix, row)| {
                                            let is_active = cursor_line == Some(row.line);
                                            let pos = Position {
                                                line: row.line,
                                                col: row.col,
                                            };
                                            render_outline_row(row, is_active, &this.theme)
                                                .id(("outline-row", ix))
                                                .cursor_pointer()
                                                .on_click(cx.listener(
                                                    move |view, _ev, window, cx| {
                                                        if let Some(active) =
                                                            view.active_editor().cloned()
                                                        {
                                                            active.update(cx, |ed, cx| {
                                                                ed.set_cursor_position(pos, cx);
                                                            });
                                                            view.refocus_editor_or_root(window, cx);
                                                        }
                                                    },
                                                ))
                                        })
                                        .collect::<Vec<_>>()
                                }),
                            )
                            .size_full()
                            .track_scroll(self.right_scroll.clone()),
                        )
                        .into_any_element()
                }
            }
            RightSidebarTab::Inspector => {
                let mut info = div()
                    .flex_1()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_xs()
                    .text_color(fg);
                if let Some(active) = self.active_editor() {
                    let ed = active.read(cx);
                    let buf = ed.buffer();
                    let path_str = buf
                        .path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "[untitled]".to_string());
                    let tier_str = match buf.file_tier() {
                        LargeFileTier::Full => "Full (< 5 MB)",
                        LargeFileTier::LargeEditable => "Large Editable (5-50 MB)",
                        LargeFileTier::ReadOnlyStreaming => "Read-Only Streaming (>= 50 MB)",
                    };
                    let le_str = match buf.line_ending() {
                        LineEnding::Lf => "LF",
                        LineEnding::CrLf => "CRLF",
                    };
                    info = info
                        .child(div().text_color(muted_fg).child("FILE INSPECTOR"))
                        .child(format!("Path: {path_str}"))
                        .child(format!("Bytes: {}", buf.len_bytes()))
                        .child(format!("Lines: {}", buf.total_lines_tiered()))
                        .child(format!("Tier: {tier_str}"))
                        .child(format!("Encoding: UTF-8 ({le_str})"))
                        .child(format!("Language: {}", ed.language_label()))
                        .child(format!("Diagnostics: {}", ed.diagnostics().len()))
                        .child(
                            div()
                                .mt_2()
                                .pt_2()
                                .border_t_1()
                                .border_color(border_color)
                                .text_color(muted_fg)
                                .child("Phase 2 AI context slot ready."),
                        );
                } else {
                    info = info
                        .text_color(muted_fg)
                        .child("Select a file tab to inspect metadata.");
                }
                info.into_any_element()
            }
        };

        let panel = div()
            .id("workbench-right-sidebar")
            .w(px(self.dock.right_width))
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(sidebar_bg)
            .child(header)
            .child(content);

        Some(
            div()
                .h_full()
                .flex()
                .overflow_hidden()
                .child(sash)
                .child(panel)
                .into_any_element(),
        )
    }

    fn render_bottom_dock(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.dock.bottom_visible || self.dock.zen_mode {
            return None;
        }
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let accent = to_gpui_rgba(self.theme.colors.accent);
        let error_color = to_gpui_rgba(seef_api::ColorToken::rgb(0xF3, 0x8B, 0xA8));
        let font_family = self.config.editor.font_family.clone();

        let problems = self.collect_problems(cx);
        let prob_count = problems.len();

        let sash = div()
            .id("sash-bottom-dock")
            .h(px(4.0))
            .w_full()
            .cursor_row_resize()
            .bg(border_color)
            .hover(|s| s.bg(accent))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _window, _cx| {
                    this.begin_sash_drag(SashTarget::BottomDock, ev);
                }),
            )
            .on_drag(SashTarget::BottomDock, |_, _, _, cx| {
                cx.new(|_| EmptyDragPreview)
            });

        let mut tab_strip = div().flex().items_center().gap_1();
        for (idx, tab) in BottomDockTab::ALL.into_iter().enumerate() {
            let active = self.dock.bottom_tab == tab;
            let label = if tab == BottomDockTab::Problems && prob_count > 0 {
                format!("Problems ({prob_count})")
            } else {
                tab.label().to_string()
            };
            tab_strip = tab_strip.child(
                div()
                    .id(("bottom-tab", idx))
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if active { active_line_bg } else { sidebar_bg })
                    .text_color(if active { accent } else { muted_fg })
                    .on_click(cx.listener(move |this, _ev, window, cx| {
                        this.set_bottom_dock_tab(tab, window, cx);
                    }))
                    .child(label),
            );
        }

        let header = div()
            .h(px(28.0))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(border_color)
            .text_xs()
            .child(tab_strip)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("bottom-maximize")
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if self.dock.bottom_maximized {
                                active_line_bg
                            } else {
                                sidebar_bg
                            })
                            .text_color(muted_fg)
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                cx.stop_propagation();
                                this.toggle_bottom_dock_maximized(cx);
                            }))
                            .child(if self.dock.bottom_maximized {
                                "Restore"
                            } else {
                                "Max"
                            }),
                    )
                    .child(
                        div()
                            .id("bottom-close")
                            .p_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                cx.stop_propagation();
                                this.toggle_bottom_dock(window, cx);
                            }))
                            .child(render_icon(IconName::Close, 12.0, muted_fg)),
                    ),
            );

        let body: AnyElement = match self.dock.bottom_tab {
            BottomDockTab::Terminal => {
                let term_lines: Vec<String> = if let Some(term) = &self.terminal {
                    let raw: Vec<String> = term
                        .snapshot_grid()
                        .lines
                        .into_iter()
                        .map(|row| {
                            row.cells
                                .into_iter()
                                .map(|c| c.ch)
                                .collect::<String>()
                                .trim_end()
                                .to_string()
                        })
                        .collect();
                    let last_non_empty = raw
                        .iter()
                        .rposition(|l| !l.is_empty())
                        .map(|i| i + 1)
                        .unwrap_or(1);
                    let start = last_non_empty.saturating_sub(14);
                    raw[start..last_non_empty].to_vec()
                } else if let Some(err) = &self.terminal_error {
                    vec![format!("Terminal failed to start: {err}")]
                } else {
                    vec!["Terminal disabled".to_string()]
                };

                let mut term_body = div()
                    .id("seef-terminal-panel")
                    .flex_1()
                    .w_full()
                    .px_3()
                    .py_1()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .font_family(font_family)
                    .text_xs()
                    .text_color(fg)
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.terminal_focused = true;
                        this.sidebar_search_focused = false;
                        this.git_commit_focused = false;
                        this.extensions_search_focused = false;
                        window.focus(&this.focus_handle);
                        cx.notify();
                    }));
                for line in term_lines {
                    term_body = term_body.child(div().h(px(16.0)).child(line));
                }
                term_body.into_any_element()
            }
            BottomDockTab::Problems => {
                if problems.is_empty() {
                    div()
                        .flex_1()
                        .p_3()
                        .text_xs()
                        .text_color(muted_fg)
                        .child("No workspace problems detected.")
                        .into_any_element()
                } else {
                    let count = problems.len();
                    let problems_rc = Rc::new(problems);
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .child(
                            uniform_list(
                                "bottom-problems-list",
                                count,
                                cx.processor(move |_this, range: Range<usize>, _window, cx| {
                                    range
                                        .filter_map(|ix| problems_rc.get(ix).map(|p| (ix, p)))
                                        .map(|(ix, item)| {
                                            let is_err = item.diagnostic.severity
                                                == DiagnosticSeverity::Error;
                                            let icon = if is_err {
                                                IconName::Error
                                            } else {
                                                IconName::Warning
                                            };
                                            let icon_color =
                                                if is_err { error_color } else { accent };
                                            let path_opt = item.path.clone();
                                            let buf_id = item.buffer_id;
                                            let pos = item.diagnostic.range.start;
                                            let loc_label = format!(
                                                "{}:{}:{}",
                                                item.display_label,
                                                pos.line + 1,
                                                pos.col + 1
                                            );
                                            div()
                                                .id(("problem-row", ix))
                                                .h(px(24.0))
                                                .w_full()
                                                .px_2()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(active_line_bg))
                                                .text_xs()
                                                .on_click(cx.listener(
                                                    move |view, _ev, window, cx| {
                                                        if let Some(p) = path_opt.clone() {
                                                            if let Err(err) = view
                                                                .open_file_at_position(
                                                                    p, pos, window, cx,
                                                                )
                                                            {
                                                                view.push_toast(
                                                                    ToastLevel::Error,
                                                                    format!(
                                                                        "Jump failed: {err}"
                                                                    ),
                                                                    cx,
                                                                );
                                                            }
                                                        } else {
                                                            for (p_id, t_ix, ed) in
                                                                view.pane_tree.all_editors()
                                                            {
                                                                if ed.read(cx).buffer().id()
                                                                    == buf_id
                                                                {
                                                                    view.pane_tree
                                                                        .set_active_pane(p_id);
                                                                    if let Some(l) = view
                                                                        .pane_tree
                                                                        .leaf_mut(p_id)
                                                                    {
                                                                        l.active_tab = t_ix;
                                                                    }
                                                                    ed.update(cx, |e, cx| {
                                                                        e.set_cursor_position(
                                                                            pos, cx,
                                                                        );
                                                                    });
                                                                    view.refocus_editor_or_root(
                                                                        window, cx,
                                                                    );
                                                                    break;
                                                                }
                                                            }
                                                        }
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1p5()
                                                        .overflow_hidden()
                                                        .child(render_icon(icon, 12.0, icon_color))
                                                        .child(
                                                            div()
                                                                .text_color(fg)
                                                                .child(item.diagnostic.message.clone()),
                                                        ),
                                                )
                                                .child(div().text_color(muted_fg).child(loc_label))
                                        })
                                        .collect::<Vec<_>>()
                                }),
                            )
                            .size_full()
                            .track_scroll(self.bottom_scroll.clone()),
                        )
                        .into_any_element()
                }
            }
            BottomDockTab::Output => {
                if self.output_log.is_empty() {
                    div()
                        .flex_1()
                        .p_3()
                        .text_xs()
                        .text_color(muted_fg)
                        .child("No output logs yet.")
                        .into_any_element()
                } else {
                    let lines: Vec<String> =
                        self.output_log.iter().rev().take(40).cloned().collect();
                    let mut out_div = div()
                        .flex_1()
                        .p_2()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .overflow_hidden()
                        .font_family(font_family)
                        .text_xs()
                        .text_color(fg);
                    for line in lines.into_iter().rev() {
                        out_div = out_div.child(line);
                    }
                    out_div.into_any_element()
                }
            }
            BottomDockTab::DebugConsole => div()
                .flex_1()
                .p_3()
                .text_xs()
                .text_color(muted_fg)
                .child("Debug Console — interactive DAP REPL scheduled for Phase C.")
                .into_any_element(),
        };

        let mut dock_box = div()
            .id("workbench-bottom-dock")
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(sidebar_bg)
            .child(sash)
            .child(header)
            .child(body);

        if self.dock.bottom_maximized {
            dock_box = dock_box.flex_1();
        } else {
            dock_box = dock_box.h(px(self.dock.bottom_height));
        }

        Some(dock_box.into_any_element())
    }

    fn render_floating_menus(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let accent = to_gpui_rgba(self.theme.colors.accent);
        let mut layers = Vec::new();

        if self.active_menu != TopMenu::None && !self.dock.zen_mode {
            let (left_px, items): (f32, Vec<(&'static str, String, EditorAction)>) =
                match self.active_menu {
                    TopMenu::File => (
                        8.0,
                        vec![
                            ("menu-new-file", "New File".into(), EditorAction::NewFile),
                            (
                                "menu-new-folder",
                                "New Folder".into(),
                                EditorAction::NewFolder,
                            ),
                            ("menu-open-file", "Open File...".into(), EditorAction::OpenFile),
                            (
                                "menu-open-folder",
                                "Open Folder...".into(),
                                EditorAction::OpenFolder,
                            ),
                            ("menu-save", "Save".into(), EditorAction::Save),
                            ("menu-close-tab", "Close Tab".into(), EditorAction::CloseTab),
                        ],
                    ),
                    TopMenu::Edit => (
                        46.0,
                        vec![
                            ("menu-undo", "Undo".into(), EditorAction::Undo),
                            ("menu-redo", "Redo".into(), EditorAction::Redo),
                            ("menu-select-all", "Select All".into(), EditorAction::SelectAll),
                            (
                                "menu-find-files",
                                "Find in Files".into(),
                                EditorAction::ToggleProjectSearch,
                            ),
                        ],
                    ),
                    TopMenu::View => (
                        88.0,
                        vec![
                            (
                                "menu-cmd-palette",
                                "Command Palette".into(),
                                EditorAction::ToggleCommandPalette,
                            ),
                            (
                                "menu-quick-open",
                                "Quick Open".into(),
                                EditorAction::ToggleFuzzyFinder,
                            ),
                            (
                                "menu-toggle-left",
                                "Toggle Left Sidebar".into(),
                                EditorAction::ToggleSidebar,
                            ),
                            (
                                "menu-toggle-right",
                                "Toggle Right Sidebar".into(),
                                EditorAction::ToggleRightSidebar,
                            ),
                            (
                                "menu-toggle-bottom",
                                "Toggle Bottom Dock".into(),
                                EditorAction::ToggleBottomDock,
                            ),
                            (
                                "menu-toggle-split",
                                "Toggle Split Pane".into(),
                                EditorAction::SplitPane,
                            ),
                            (
                                "menu-toggle-minimap",
                                "Toggle Minimap".into(),
                                EditorAction::ToggleMinimap,
                            ),
                            (
                                "menu-toggle-compact",
                                "Toggle Compact Folders".into(),
                                EditorAction::ToggleCompactFolders,
                            ),
                            (
                                "menu-toggle-zen",
                                "Toggle Zen Mode".into(),
                                EditorAction::ToggleZenMode,
                            ),
                        ],
                    ),
                    TopMenu::WorkspaceSwitcher | TopMenu::None => (136.0, Vec::new()),
                };

            let mut dropdown = div()
                .id("top-dropdown-menu")
                .occlude()
                .absolute()
                .top(px(36.0))
                .left(px(left_px))
                .w(px(240.0))
                .py_1()
                .flex()
                .flex_col()
                .rounded_sm()
                .bg(sidebar_bg)
                .border_1()
                .border_color(border_color)
                .text_xs();

            if self.active_menu == TopMenu::WorkspaceSwitcher {
                dropdown = dropdown.child(
                    div()
                        .id("ws-menu-open-folder")
                        .px_2p5()
                        .py_1()
                        .cursor_pointer()
                        .text_color(accent)
                        .hover(|s| s.bg(active_line_bg))
                        .on_click(cx.listener(|this, _ev, window, cx| {
                            this.active_menu = TopMenu::None;
                            this.open_folder_dialog(window, cx);
                        }))
                        .child("Open Folder..."),
                );
                if !self.recent_workspaces.is_empty() {
                    dropdown = dropdown.child(
                        div()
                            .px_2p5()
                            .py_0p5()
                            .text_color(muted_fg)
                            .child("RECENT WORKSPACES"),
                    );
                    for (ix, recent) in self.recent_workspaces.iter().take(8).enumerate() {
                        let path_clone = recent.clone();
                        let label = recent
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| recent.display().to_string());
                        dropdown = dropdown.child(
                            div()
                                .id(("recent-ws-item", ix))
                                .px_2p5()
                                .py_1()
                                .cursor_pointer()
                                .text_color(fg)
                                .hover(|s| s.bg(active_line_bg))
                                .on_click(cx.listener(move |this, _ev, window, cx| {
                                    this.active_menu = TopMenu::None;
                                    this.switch_workspace(path_clone.clone(), window, cx);
                                }))
                                .child(label),
                        );
                    }
                }
            } else {
                for (id, label, action) in items {
                    dropdown = dropdown.child(
                        div()
                            .id(id)
                            .px_2p5()
                            .py_1()
                            .cursor_pointer()
                            .text_color(fg)
                            .hover(|s| s.bg(active_line_bg))
                            .on_click(cx.listener(move |this, _ev, window, cx| {
                                this.active_menu = TopMenu::None;
                                this.handle_workspace_action(action.clone(), window, cx);
                            }))
                            .child(label),
                    );
                }
            }
            layers.push(dropdown.into_any_element());
        }

        if let Some(pane_id) = self.tab_overflow_pane
            && let Some(leaf) = self.pane_tree.leaf(pane_id)
        {
            let mut overflow_box = div()
                .id("tab-overflow-menu")
                .occlude()
                .absolute()
                .top(px(72.0))
                .right(px(40.0))
                .w(px(220.0))
                .py_1()
                .flex()
                .flex_col()
                .rounded_sm()
                .bg(sidebar_bg)
                .border_1()
                .border_color(border_color)
                .text_xs();

            for (idx, tab) in leaf.tabs.iter().enumerate() {
                let label = tab
                    .editor
                    .read(cx)
                    .buffer()
                    .path()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Untitled".to_string());
                overflow_box = overflow_box.child(
                    div()
                        .id(("overflow-tab-item", idx))
                        .px_2p5()
                        .py_1()
                        .cursor_pointer()
                        .text_color(if idx == leaf.active_tab { accent } else { fg })
                        .hover(|s| s.bg(active_line_bg))
                        .on_click(cx.listener(move |this, _ev, window, cx| {
                            this.tab_overflow_pane = None;
                            this.pane_tree.set_active_pane(pane_id);
                            if let Some(l) = this.pane_tree.leaf_mut(pane_id) {
                                l.active_tab = idx;
                            }
                            this.refresh_outline(cx);
                            this.refocus_editor_or_root(window, cx);
                            cx.notify();
                        }))
                        .child(label),
                );
            }
            layers.push(overflow_box.into_any_element());
        }

        if let Some(ctx_menu) = &self.tab_context_menu {
            let pane_id = ctx_menu.pane_id;
            let tab_idx = ctx_menu.tab_index;
            let actions = [
                ("tab-ctx-close", "Close", TabContextAction::Close),
                ("tab-ctx-others", "Close Others", TabContextAction::CloseOthers),
                (
                    "tab-ctx-right",
                    "Close To Right",
                    TabContextAction::CloseToRight,
                ),
                ("tab-ctx-saved", "Close Saved", TabContextAction::CloseSaved),
                ("tab-ctx-pin", "Toggle Pin", TabContextAction::TogglePin),
                ("tab-ctx-copy", "Copy Path", TabContextAction::CopyPath),
                (
                    "tab-ctx-copy-rel",
                    "Copy Relative Path",
                    TabContextAction::CopyRelativePath,
                ),
            ];
            let mut menu = div()
                .id("tab-context-menu")
                .occlude()
                .absolute()
                .top(px(72.0))
                .left(px(300.0))
                .w(px(190.0))
                .py_1()
                .flex()
                .flex_col()
                .rounded_sm()
                .bg(sidebar_bg)
                .border_1()
                .border_color(border_color)
                .text_xs();
            for (id, label, action) in actions {
                menu = menu.child(
                    div()
                        .id(id)
                        .px_2p5()
                        .py_1()
                        .cursor_pointer()
                        .text_color(fg)
                        .hover(|s| s.bg(active_line_bg))
                        .on_click(cx.listener(move |this, _ev, window, cx| {
                            this.execute_tab_context_action(pane_id, tab_idx, action, window, cx);
                        }))
                        .child(label),
                );
            }
            layers.push(menu.into_any_element());
        }

        if let Some(exp_menu) = &self.explorer_context_menu {
            let row = exp_menu.row.clone();
            let actions = [
                ("exp-ctx-new-file", "New File", ExplorerContextAction::NewFile),
                (
                    "exp-ctx-new-dir",
                    "New Folder",
                    ExplorerContextAction::NewFolder,
                ),
                ("exp-ctx-rename", "Rename", ExplorerContextAction::Rename),
                (
                    "exp-ctx-dup",
                    "Duplicate",
                    ExplorerContextAction::Duplicate,
                ),
                (
                    "exp-ctx-trash",
                    "Delete to Trash",
                    ExplorerContextAction::DeleteToTrash,
                ),
                (
                    "exp-ctx-reveal",
                    "Reveal in OS",
                    ExplorerContextAction::RevealInOs,
                ),
            ];
            let mut menu = div()
                .id("explorer-context-menu")
                .occlude()
                .absolute()
                .top(px(96.0))
                .left(px(64.0))
                .w(px(180.0))
                .py_1()
                .flex()
                .flex_col()
                .rounded_sm()
                .bg(sidebar_bg)
                .border_1()
                .border_color(border_color)
                .text_xs();
            for (id, label, action) in actions {
                let row_clone = row.clone();
                menu = menu.child(
                    div()
                        .id(id)
                        .px_2p5()
                        .py_1()
                        .cursor_pointer()
                        .text_color(fg)
                        .hover(|s| s.bg(active_line_bg))
                        .on_click(cx.listener(move |this, _ev, window, cx| {
                            this.execute_explorer_context_action(
                                row_clone.clone(),
                                action,
                                window,
                                cx,
                            );
                        }))
                        .child(label),
                );
            }
            layers.push(menu.into_any_element());
        }

        layers
    }

    fn render_pending_close_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.pending_close_prompt.as_ref()?;
        let bg = to_gpui_rgba(self.theme.colors.background);
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let accent = to_gpui_rgba(self.theme.colors.accent);
        let error_color = to_gpui_rgba(seef_api::ColorToken::rgb(0xF3, 0x8B, 0xA8));

        let pane_id = prompt.pane_id;
        let tab_idx = prompt.tab_index;
        let label = prompt.label.clone();

        Some(
            div()
                .id("dirty-close-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::Rgba { a: 0.45, ..bg })
                .child(
                    div()
                        .id("dirty-close-modal")
                        .w(px(380.0))
                        .p_4()
                        .rounded_md()
                        .bg(sidebar_bg)
                        .border_1()
                        .border_color(accent)
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .text_sm()
                                .text_color(fg)
                                .child(format!("Save changes to {label}?")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted_fg)
                                .child("Your changes will be lost if you don't save them."),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .text_xs()
                                .child(
                                    div()
                                        .id("modal-save-btn")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .bg(active_line_bg)
                                        .text_color(accent)
                                        .on_click(cx.listener(|this, _ev, window, cx| {
                                            this.resolve_pending_close_save(window, cx);
                                        }))
                                        .child("Save"),
                                )
                                .child(
                                    div()
                                        .id("modal-dont-save-btn")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .bg(active_line_bg)
                                        .text_color(error_color)
                                        .on_click(cx.listener(move |this, _ev, window, cx| {
                                            this.close_tab_in_pane(
                                                pane_id, tab_idx, true, window, cx,
                                            );
                                        }))
                                        .child("Don't Save"),
                                )
                                .child(
                                    div()
                                        .id("modal-cancel-btn")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .bg(active_line_bg)
                                        .text_color(fg)
                                        .on_click(cx.listener(|this, _ev, window, cx| {
                                            this.pending_close_prompt = None;
                                            this.refocus_editor_or_root(window, cx);
                                            cx.notify();
                                        }))
                                        .child("Cancel"),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_overlay_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.overlay_mode == OverlayMode::None {
            return None;
        }
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let accent = to_gpui_rgba(self.theme.colors.accent);

        let count = self.overlay_result_count();
        let title = match self.overlay_mode {
            OverlayMode::CommandPalette => "Command Palette",
            OverlayMode::FuzzyFinder => "Quick Open File",
            OverlayMode::ProjectSearch => "Project Search",
            OverlayMode::None => "",
        };

        Some(
            div()
                .id("workbench-overlay-panel")
                .occlude()
                .h(px(230.0))
                .w_full()
                .bg(sidebar_bg)
                .border_t_2()
                .border_color(accent)
                .p_2()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .text_color(fg)
                                .child(format!("{title}: {}|", self.overlay_query)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_color(muted_fg)
                                .child(format!("{count} results · ↑/↓ Enter Esc"))
                                .child(
                                    div()
                                        .id("overlay-close")
                                        .p_1()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _ev, window, cx| {
                                            this.cancel_fuzzy_stream();
                                            this.overlay_mode = OverlayMode::None;
                                            this.refocus_editor_or_root(window, cx);
                                            cx.notify();
                                        }))
                                        .child(render_icon(IconName::Close, 12.0, muted_fg)),
                                ),
                        ),
                )
                .child(
                    div().flex_1().overflow_hidden().child(
                        uniform_list(
                            "overlay-results",
                            count,
                            cx.processor(move |this, range: Range<usize>, _window, cx| {
                                range
                                    .map(|ix| {
                                        let is_selected = ix == this.overlay_selected;
                                        let label = match this.overlay_mode {
                                            OverlayMode::CommandPalette => this
                                                .palette_results
                                                .get(ix)
                                                .cloned()
                                                .unwrap_or_default(),
                                            OverlayMode::FuzzyFinder => this
                                                .fuzzy_results
                                                .get(ix)
                                                .map(|e| {
                                                    e.relative_path.to_string_lossy().into_owned()
                                                })
                                                .unwrap_or_default(),
                                            OverlayMode::ProjectSearch => this
                                                .search_results
                                                .get(ix)
                                                .map(|m| {
                                                    let display_path = this
                                                        .workspace
                                                        .as_ref()
                                                        .and_then(|w| m.path.strip_prefix(w.root()).ok())
                                                        .unwrap_or(m.path.as_path());
                                                    format!(
                                                        "{}:{}: {}",
                                                        display_path.display(),
                                                        m.line + 1,
                                                        m.line_text
                                                    )
                                                })
                                                .unwrap_or_default(),
                                            OverlayMode::None => String::new(),
                                        };
                                        div()
                                            .id(("overlay-item", ix))
                                            .h(px(22.0))
                                            .w_full()
                                            .px_2()
                                            .flex()
                                            .items_center()
                                            .rounded_sm()
                                            .cursor_pointer()
                                            .bg(if is_selected {
                                                active_line_bg
                                            } else {
                                                sidebar_bg
                                            })
                                            .text_color(if is_selected { accent } else { fg })
                                            .text_xs()
                                            .on_click(cx.listener(
                                                move |view, _ev, window, cx| {
                                                    view.activate_overlay_item(ix, window, cx);
                                                },
                                            ))
                                            .child(label)
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .size_full()
                        .track_scroll(self.overlay_scroll.clone()),
                    ),
                )
                .into_any_element(),
        )
    }

    fn render_toast_stack(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.toasts.is_empty() {
            return None;
        }
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let accent = to_gpui_rgba(self.theme.colors.accent);
        let error_color = to_gpui_rgba(seef_api::ColorToken::rgb(0xF3, 0x8B, 0xA8));

        let mut stack = div()
            .id("toast-notification-stack")
            .absolute()
            .right(px(14.0))
            .bottom(px(32.0))
            .w(px(320.0))
            .flex()
            .flex_col()
            .gap_1p5();

        for toast in &self.toasts {
            let (icon, badge_color) = match toast.level {
                ToastLevel::Info => (IconName::Check, accent),
                ToastLevel::Warning => (IconName::Warning, accent),
                ToastLevel::Error => (IconName::Error, error_color),
            };
            let toast_id = toast.id;
            stack = stack.child(
                div()
                    .id(("toast-item", toast_id as usize))
                    .occlude()
                    .px_2p5()
                    .py_2()
                    .rounded_sm()
                    .bg(sidebar_bg)
                    .border_1()
                    .border_color(badge_color)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .overflow_hidden()
                            .child(render_icon(icon, 13.0, badge_color))
                            .child(div().text_color(fg).child(toast.message.clone())),
                    )
                    .child(
                        div()
                            .id(("toast-dismiss", toast_id as usize))
                            .p_0p5()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.toasts.retain(|t| t.id != toast_id);
                                cx.notify();
                            }))
                            .child(render_icon(IconName::Close, 11.0, muted_fg)),
                    ),
            );
        }

        Some(stack.into_any_element())
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let status_bg = to_gpui_rgba(self.theme.colors.status_bar_background);
        let status_fg = to_gpui_rgba(self.theme.colors.status_bar_foreground);
        let accent = to_gpui_rgba(self.theme.colors.accent);

        let branch_label = self
            .cached_git_branch
            .as_deref()
            .map(|b| format!("git:{b}"))
            .unwrap_or_else(|| "no-git".to_string());

        let (cursor_label, le_label, lang_label, tier_label, diag_label, editor_status) =
            if let Some(active) = self.active_editor() {
                let ed = active.read(cx);
                let pos = ed.buffer().primary_position();
                let le = match ed.buffer().line_ending() {
                    LineEnding::Lf => "LF",
                    LineEnding::CrLf => "CRLF",
                };
                let tier = match ed.file_tier() {
                    LargeFileTier::Full => "Full",
                    LargeFileTier::LargeEditable => "Large",
                    LargeFileTier::ReadOnlyStreaming => "Streaming",
                };
                let errors = ed
                    .diagnostics()
                    .iter()
                    .filter(|d| d.severity == DiagnosticSeverity::Error)
                    .count();
                let warnings = ed
                    .diagnostics()
                    .iter()
                    .filter(|d| d.severity == DiagnosticSeverity::Warning)
                    .count();
                (
                    format!("Ln {}, Col {}", pos.line + 1, pos.col + 1),
                    le.to_string(),
                    ed.language_label(),
                    tier.to_string(),
                    format!("E:{errors} W:{warnings}"),
                    ed.status_message().to_string(),
                )
            } else {
                (
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    "E:0 W:0".to_string(),
                    String::new(),
                )
            };

        let notice = self
            .status_notice
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&editor_status);

        let mut left_status = div()
            .flex()
            .items_center()
            .gap_2p5()
            .child(
                div()
                    .id("status-git-btn")
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_1()
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.set_left_sidebar_tab(LeftSidebarTab::SourceControl, cx);
                    }))
                    .child(render_icon(IconName::GitBranch, 12.0, accent))
                    .child(branch_label),
            )
            .child(
                div()
                    .id("status-diag-btn")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.set_bottom_dock_tab(BottomDockTab::Problems, window, cx);
                    }))
                    .child(diag_label),
            );
        if !notice.is_empty() {
            left_status = left_status.child(format!("|  {notice}"));
        }
        if let Some(install_label) = self.extensions_panel.active_install_label() {
            left_status = left_status.child(
                div()
                    .id("status-lang-pack-progress")
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(active_line_bg)
                    .text_color(accent)
                    .flex()
                    .items_center()
                    .gap_1()
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.dock.left_visible = true;
                        this.dock.left_tab = LeftSidebarTab::Extensions;
                        if let Some(provider) = &this.language_packs {
                            this.extensions_panel
                                .set_packs(provider.list_packs(), provider.is_offline_mode());
                        }
                        this.save_current_session(cx);
                        cx.notify();
                    }))
                    .child(render_icon(IconName::Extensions, 11.0, accent))
                    .child(install_label),
            );
        }

        let mut right_status = div().flex().items_center().gap_2p5();
        if !cursor_label.is_empty() {
            right_status = right_status
                .child(cursor_label)
                .child(le_label)
                .child("UTF-8")
                .child(lang_label)
                .child(tier_label);
        }
        right_status = right_status
            .child(
                div()
                    .id("status-minimap-btn")
                    .px_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if self.config.editor.show_minimap {
                        active_line_bg
                    } else {
                        status_bg
                    })
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.toggle_minimap(cx);
                    }))
                    .child("Minimap"),
            )
            .child(
                div()
                    .id("status-theme-btn")
                    .px_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        let next = if this.theme.name == "seef-dark" {
                            Theme::seef_light()
                        } else {
                            Theme::default()
                        };
                        this.set_theme(next, cx);
                    }))
                    .child(format!("Theme: {}", self.theme.name)),
            )
            .child(
                div()
                    .id("status-terminal-btn")
                    .px_1p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if self.terminal_visible() {
                        active_line_bg
                    } else {
                        status_bg
                    })
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.toggle_terminal(window, cx);
                    }))
                    .child("Terminal"),
            );

        div()
            .id("workbench-status-bar")
            .h(px(24.0))
            .w_full()
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(border_color)
            .bg(status_bg)
            .text_color(status_fg)
            .text_xs()
            .child(left_status)
            .child(right_status)
            .into_any_element()
    }
}

fn snapshot_has_files(snapshot: &PaneLayoutSnapshot) -> bool {
    match snapshot {
        PaneLayoutSnapshot::Leaf { tabs, .. } => !tabs.is_empty(),
        PaneLayoutSnapshot::Split { children, .. } => children.iter().any(snapshot_has_files),
    }
}

impl Focusable for WorkspaceView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = to_gpui_rgba(self.theme.colors.background);
        let fg = to_gpui_rgba(self.theme.colors.foreground);

        // Center column: recursive PaneTree (hidden if bottom dock is maximized) + Bottom Dock
        let mut center_col = div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden();

        if !(self.dock.bottom_visible && self.dock.bottom_maximized && !self.dock.zen_mode) {
            let pane_area = self.render_pane_node(self.pane_tree.root(), Vec::new(), cx);
            center_col = center_col.child(
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .child(pane_area),
            );
        }

        if let Some(bottom_dock) = self.render_bottom_dock(cx) {
            center_col = center_col.child(bottom_dock);
        }

        // Main horizontal workbench body
        let mut main_row = div().flex_1().w_full().flex().overflow_hidden();
        if !self.dock.zen_mode {
            main_row = main_row.child(self.render_activity_bar(cx));
        }
        if let Some(left_sb) = self.render_left_sidebar(cx) {
            main_row = main_row.child(left_sb);
        }
        main_row = main_row.child(center_col);
        if let Some(right_sb) = self.render_right_sidebar(cx) {
            main_row = main_row.child(right_sb);
        }

        let mut root = div()
            .id("seef-workspace-root")
            .relative()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::capture_key_down))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev, _window, cx| {
                    if this.active_menu != TopMenu::None
                        || this.tab_context_menu.is_some()
                        || this.explorer_context_menu.is_some()
                        || this.tab_overflow_pane.is_some()
                    {
                        this.active_menu = TopMenu::None;
                        this.tab_context_menu = None;
                        this.explorer_context_menu = None;
                        this.tab_overflow_pane = None;
                        cx.notify();
                    }
                }),
            )
            .on_drag_move::<SashTarget>(cx.listener(|this, ev, _window, cx| {
                this.handle_sash_drag_move(ev, cx);
            }))
            .on_drop::<SashTarget>(cx.listener(|this, _: &SashTarget, _window, cx| {
                if this.sash_drag_start.take().is_some() {
                    this.save_current_session(cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev, _window, cx| {
                    if this.sash_drag_start.take().is_some() {
                        this.save_current_session(cx);
                    }
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(bg)
            .text_color(fg);

        if !self.dock.zen_mode {
            root = root.child(self.render_top_bar(cx));
        }
        root = root.child(main_row);
        if let Some(overlay) = self.render_overlay_panel(cx) {
            root = root.child(overlay);
        }
        if !self.dock.zen_mode {
            root = root.child(self.render_status_bar(cx));
        }

        for menu_layer in self.render_floating_menus(cx) {
            root = root.child(menu_layer);
        }
        if let Some(toast_stack) = self.render_toast_stack(cx) {
            root = root.child(toast_stack);
        }
        if let Some(modal) = self.render_pending_close_modal(cx) {
            root = root.child(modal);
        }

        root
    }
}
