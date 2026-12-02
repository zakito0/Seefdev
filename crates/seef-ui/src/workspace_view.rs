use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, PathPromptOptions, Render, StatefulInteractiveElement, Styled,
    Task, UniformListScrollHandle, Window, div, px, uniform_list,
};
use seef_api::{
    BufferId, CommandRegistry, Config, CoreEvent, DiagnosticSeverity, EventBus, FileEntry,
    GitProvider, LineEnding, LspProvider, Position, SearchMatch, SyntaxProvider, TerminalProvider,
    Theme, WorkspaceProvider, platform,
};
use seef_core::TextBuffer;

use crate::editor_view::EditorView;
use crate::input::{
    EditorAction, action_for_command_id, extract_printable_char, map_keystroke_with_keymaps,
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
struct InlinePrompt {
    kind: InlinePromptKind,
    query: String,
    base_dir: Option<PathBuf>,
    error: Option<String>,
}

fn primary_key_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    }
}

pub struct WorkspaceView {
    tabs: Vec<Entity<EditorView>>,
    active_tab: usize,
    split_pane: Option<Entity<EditorView>>,
    sidebar_visible: bool,
    terminal_visible: bool,
    terminal_focused: bool,
    terminal_error: Option<String>,
    overlay_mode: OverlayMode,
    overlay_query: String,
    overlay_selected: usize,
    inline_prompt: Option<InlinePrompt>,
    sidebar_entries: Vec<FileEntry>,
    visible_sidebar_entries: Vec<FileEntry>,
    collapsed_dirs: HashSet<PathBuf>,
    selected_dir: Option<PathBuf>,
    palette_results: Vec<String>,
    fuzzy_results: Vec<FileEntry>,
    search_results: Vec<SearchMatch>,
    status_notice: Option<String>,
    config: Config,
    theme: Theme,
    event_bus: Arc<dyn EventBus>,
    commands: Arc<CommandRegistry>,
    syntax: Option<Arc<dyn SyntaxProvider>>,
    workspace: Option<Arc<dyn WorkspaceProvider>>,
    lsp: Option<Arc<dyn LspProvider>>,
    terminal: Option<Arc<dyn TerminalProvider>>,
    git: Option<Arc<dyn GitProvider>>,
    workspace_factory: Option<WorkspaceFactory>,
    git_factory: Option<GitFactory>,
    terminal_factory: Option<TerminalFactory>,
    next_buffer_id: u64,
    focus_handle: FocusHandle,
    sidebar_scroll: UniformListScrollHandle,
    overlay_scroll: UniformListScrollHandle,
    _event_task: Task<()>,
    _dialog_task: Option<Task<()>>,
    _terminal_poll_task: Option<Task<()>>,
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

        let sidebar_entries = workspace
            .as_ref()
            .and_then(|w| w.list_entries().ok())
            .unwrap_or_default();

        let focus_handle = cx.focus_handle();
        let rx = event_bus.subscribe();
        let event_task = cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv_async().await {
                if matches!(
                    event,
                    CoreEvent::WorkspaceFileChanged { .. }
                        | CoreEvent::GitStatusChanged { .. }
                        | CoreEvent::CommandDispatched { .. }
                ) && this
                    .update(cx, |view, cx| {
                        view.refresh_sidebar();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });

        let mut view = Self {
            tabs: vec![initial_editor],
            active_tab: 0,
            split_pane: None,
            sidebar_visible: workspace.is_some(),
            terminal_visible: false,
            terminal_focused: false,
            terminal_error: None,
            overlay_mode: OverlayMode::None,
            overlay_query: String::new(),
            overlay_selected: 0,
            inline_prompt: None,
            sidebar_entries,
            visible_sidebar_entries: Vec::new(),
            collapsed_dirs: HashSet::new(),
            selected_dir: None,
            palette_results: commands
                .list_commands()
                .into_iter()
                .map(str::to_string)
                .collect(),
            fuzzy_results: Vec::new(),
            search_results: Vec::new(),
            status_notice: None,
            config,
            theme,
            event_bus,
            commands,
            syntax,
            workspace,
            lsp,
            terminal,
            git,
            workspace_factory: None,
            git_factory: None,
            terminal_factory: None,
            next_buffer_id,
            focus_handle,
            sidebar_scroll: UniformListScrollHandle::new(),
            overlay_scroll: UniformListScrollHandle::new(),
            _event_task: event_task,
            _dialog_task: None,
            _terminal_poll_task: None,
        };
        view.collapse_all_dirs();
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

    pub fn active_editor(&self) -> Option<&Entity<EditorView>> {
        self.tabs.get(self.active_tab)
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn has_split_pane(&self) -> bool {
        self.split_pane.is_some()
    }

    pub fn sidebar_visible(&self) -> bool {
        self.sidebar_visible
    }

    pub fn terminal_visible(&self) -> bool {
        self.terminal_visible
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
        self.visible_sidebar_entries.len()
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    fn rebuild_visible_sidebar_entries(&mut self) {
        self.visible_sidebar_entries = self
            .sidebar_entries
            .iter()
            .filter(|e| {
                !self.collapsed_dirs.iter().any(|collapsed| {
                    e.relative_path != *collapsed && e.relative_path.starts_with(collapsed)
                })
            })
            .cloned()
            .collect();
    }

    pub fn collapse_all_dirs(&mut self) {
        self.collapsed_dirs.clear();
        for entry in &self.sidebar_entries {
            if entry.is_dir {
                self.collapsed_dirs.insert(entry.relative_path.clone());
            }
        }
        self.rebuild_visible_sidebar_entries();
    }

    fn expand_ancestors(&mut self, rel_path: &Path) {
        let mut current = rel_path.parent();
        while let Some(parent) = current {
            if parent.as_os_str().is_empty() {
                break;
            }
            self.collapsed_dirs.remove(parent);
            current = parent.parent();
        }
    }

    fn toggle_dir_collapsed(&mut self, rel_dir: &Path) {
        if self.collapsed_dirs.contains(rel_dir) {
            self.collapsed_dirs.remove(rel_dir);
        } else {
            self.collapsed_dirs.insert(rel_dir.to_path_buf());
        }
        self.selected_dir = Some(rel_dir.to_path_buf());
        self.rebuild_visible_sidebar_entries();
    }

    pub fn refresh_sidebar(&mut self) {
        if let Some(ws) = &self.workspace {
            ws.refresh();
            if let Ok(entries) = ws.list_entries() {
                self.sidebar_entries = entries;
                self.rebuild_visible_sidebar_entries();
            }
        }
    }

    fn refocus_editor_or_root(&self, window: &mut Window, cx: &Context<Self>) {
        if let Some(active) = self.tabs.get(self.active_tab) {
            window.focus(&active.focus_handle(cx));
        } else {
            window.focus(&self.focus_handle);
        }
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme.clone();
        for tab in &self.tabs {
            let t = theme.clone();
            tab.update(cx, |editor, cx| editor.set_theme(t, cx));
        }
        if let Some(split) = &self.split_pane {
            split.update(cx, |editor, cx| editor.set_theme(theme, cx));
        }
        cx.notify();
    }

    pub fn open_file_tab(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        if let Some(idx) = self.tabs.iter().position(|tab| {
            tab.read(cx).buffer().path().is_some_and(|p| p == &path)
        }) {
            self.active_tab = idx;
            self.terminal_focused = false;
            self.refocus_editor_or_root(window, cx);
            cx.notify();
            return Ok(());
        }

        let id = BufferId(self.next_buffer_id);
        self.next_buffer_id += 1;
        let default_le = self
            .config
            .editor
            .default_line_ending
            .unwrap_or_else(platform::default_line_ending);
        let buffer = TextBuffer::open_file(id, &path, default_le)?;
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
        self.tabs.push(editor);
        self.active_tab = self.tabs.len() - 1;
        self.terminal_focused = false;
        self.status_notice = Some(format!("Opened {}", path.display()));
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
        if let Some(active) = self.tabs.get(self.active_tab).cloned() {
            active.update(cx, |editor, cx| editor.set_cursor_position(pos, cx));
        }
        Ok(())
    }

    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            self.active_tab = 0;
            self.split_pane = None;
        } else if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        } else if index < self.active_tab {
            self.active_tab = self.active_tab.saturating_sub(1);
        }
        self.refocus_editor_or_root(window, cx);
        cx.notify();
    }

    pub fn switch_workspace(
        &mut self,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(factory) = &self.workspace_factory {
            self.workspace = Some(factory(dir.clone()));
        }
        if let Some(git_factory) = &self.git_factory {
            self.git = Some(git_factory(dir.clone()));
        }
        self.sidebar_visible = true;
        self.selected_dir = None;
        self.inline_prompt = None;
        self.overlay_mode = OverlayMode::None;
        self.terminal_focused = false;
        self.tabs.retain(|tab| tab.read(cx).buffer().is_dirty());
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len().saturating_sub(1);
        }
        if self.tabs.is_empty() {
            self.split_pane = None;
        }
        self.refresh_sidebar();
        self.collapse_all_dirs();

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
                        view.status_notice = Some(format!("Open failed: {err}"));
                        cx.notify();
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
        self.sidebar_visible = true;
        self.overlay_mode = OverlayMode::None;
        self.terminal_focused = false;
        self.inline_prompt = Some(InlinePrompt {
            kind,
            query: String::new(),
            base_dir: self.selected_dir.clone(),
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

        let rel_path = match &prompt.base_dir {
            Some(base) => base.join(raw_name),
            None => PathBuf::from(raw_name),
        };

        match prompt.kind {
            InlinePromptKind::NewFile => match ws.create_file(&rel_path) {
                Ok(full_path) => {
                    self.inline_prompt = None;
                    self.expand_ancestors(&rel_path);
                    self.refresh_sidebar();
                    self.status_notice = Some(format!("Created {}", rel_path.display()));
                    if let Err(err) = self.open_file_tab(full_path, window, cx) {
                        self.status_notice = Some(format!("Created file, open failed: {err}"));
                    }
                    cx.notify();
                }
                Err(err) => {
                    if let Some(active) = &mut self.inline_prompt {
                        active.error = Some(err.to_string());
                    }
                    cx.notify();
                }
            },
            InlinePromptKind::NewFolder => match ws.create_dir(&rel_path) {
                Ok(_) => {
                    self.inline_prompt = None;
                    self.expand_ancestors(&rel_path);
                    self.collapsed_dirs.remove(&rel_path);
                    self.selected_dir = Some(rel_path.clone());
                    self.refresh_sidebar();
                    self.status_notice = Some(format!("Created folder {}", rel_path.display()));
                    self.refocus_editor_or_root(window, cx);
                    cx.notify();
                }
                Err(err) => {
                    if let Some(active) = &mut self.inline_prompt {
                        active.error = Some(err.to_string());
                    }
                    cx.notify();
                }
            },
        }
    }

    pub fn toggle_split_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.split_pane.is_some() {
            self.split_pane = None;
        } else if let Some(active) = self.active_editor() {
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
            self.split_pane = Some(split);
        }
        cx.notify();
    }

    pub fn open_overlay(&mut self, mode: OverlayMode, cx: &mut Context<Self>) {
        self.overlay_mode = if self.overlay_mode == mode {
            OverlayMode::None
        } else {
            mode
        };
        self.overlay_query.clear();
        self.overlay_selected = 0;
        self.inline_prompt = None;
        self.terminal_focused = false;
        self.refresh_overlay_results();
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
        self.refresh_overlay_results();
        cx.notify();
    }

    fn refresh_overlay_results(&mut self) {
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
                if let Some(ws) = &self.workspace {
                    self.fuzzy_results = ws.fuzzy_find(&self.overlay_query, 50).unwrap_or_default();
                } else {
                    self.fuzzy_results.clear();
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
                        let _ = self.commands.dispatch_default(&id);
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
                self.overlay_mode = OverlayMode::None;
                if let Err(err) = self.open_file_tab(entry.path, window, cx) {
                    self.status_notice = Some(format!("Open failed: {err}"));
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
                    self.status_notice = Some(format!("Open failed: {err}"));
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
                        if !view.terminal_visible {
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
        self.terminal_visible = !self.terminal_visible;
        if self.terminal_visible {
            self.inline_prompt = None;
            self.overlay_mode = OverlayMode::None;
            self.ensure_terminal_started(cx);
            self.terminal_focused = true;
            window.focus(&self.focus_handle);
        } else {
            self.terminal_focused = false;
            self._terminal_poll_task = None;
            self.refocus_editor_or_root(window, cx);
        }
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
                self.sidebar_visible = !self.sidebar_visible;
                cx.notify();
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
                if !self.tabs.is_empty() {
                    self.close_tab(self.active_tab, window, cx);
                }
            }
            other => {
                if let Some(active) = self.tabs.get(self.active_tab).cloned() {
                    active.update(cx, |editor, cx| editor.handle_action(other, cx));
                }
            }
        }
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
                self.refresh_overlay_results();
                cx.notify();
            }
            _ => {
                if let Some(ch) = extract_printable_char(&event.keystroke) {
                    self.overlay_query.push_str(&ch);
                    self.overlay_selected = 0;
                    self.refresh_overlay_results();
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
            let mods = crate::input::to_api_modifiers(&event.keystroke.modifiers);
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

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Inline prompt (New File / New Folder) captures all keys except Esc/Enter.
        if self.inline_prompt.is_some() {
            self.handle_inline_prompt_key(event, window, cx);
            return;
        }

        // Overlays (Command Palette / Quick Open / Project Search) capture navigation & typing.
        if self.overlay_mode != OverlayMode::None {
            self.handle_overlay_key(event, window, cx);
            return;
        }

        // Check shell-level shortcuts first (so Primary+J toggles terminal even while focused).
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

        // Interactive terminal input when terminal pane is focused.
        if self.terminal_visible && self.terminal_focused {
            self.handle_terminal_key(event, window, cx);
        }

        // Never re-dispatch editor typing/editing actions from WorkspaceView::on_key_down;
        // EditorView handles its own typing/editing once and calls cx.stop_propagation().
    }

    fn workspace_display_name(&self) -> String {
        self.workspace
            .as_ref()
            .and_then(|w| {
                let root = w.root();
                let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
                canonical
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "NO FOLDER".to_string())
    }
}

impl Focusable for WorkspaceView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = to_gpui_rgba(self.theme.colors.background);
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let sidebar_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let muted_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let status_bg = to_gpui_rgba(self.theme.colors.status_bar_background);
        let status_fg = to_gpui_rgba(self.theme.colors.status_bar_foreground);
        let accent = to_gpui_rgba(self.theme.colors.accent);
        let error_color = to_gpui_rgba(seef_api::ColorToken::rgb(0xF3, 0x8B, 0xA8));
        let folder_color = to_gpui_rgba(self.theme.token_color("type"));
        let font_family = self.config.editor.font_family.clone();
        let primary_label = primary_key_label();

        let active_path = self
            .active_editor()
            .and_then(|ed| ed.read(cx).buffer().path().cloned());

        // 1. Left Activity Bar (VS Code-style icon rail)
        let activity_bar = div()
            .w(px(44.0))
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .py_2()
            .gap_2()
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(border_color)
            .child(
                div()
                    .id("act-explorer")
                    .w(px(34.0))
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .text_xs()
                    .bg(if self.sidebar_visible {
                        active_line_bg
                    } else {
                        sidebar_bg
                    })
                    .text_color(if self.sidebar_visible { accent } else { muted_fg })
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.sidebar_visible = !this.sidebar_visible;
                        cx.notify();
                    }))
                    .child("EXP"),
            )
            .child(
                div()
                    .id("act-search")
                    .w(px(34.0))
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .text_xs()
                    .bg(if self.overlay_mode == OverlayMode::ProjectSearch {
                        active_line_bg
                    } else {
                        sidebar_bg
                    })
                    .text_color(if self.overlay_mode == OverlayMode::ProjectSearch {
                        accent
                    } else {
                        muted_fg
                    })
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.open_overlay_focused(OverlayMode::ProjectSearch, window, cx);
                    }))
                    .child("SRC"),
            )
            .child(
                div()
                    .id("act-terminal")
                    .w(px(34.0))
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .text_xs()
                    .bg(if self.terminal_visible {
                        active_line_bg
                    } else {
                        sidebar_bg
                    })
                    .text_color(if self.terminal_visible {
                        accent
                    } else {
                        muted_fg
                    })
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.toggle_terminal(window, cx);
                    }))
                    .child(">_"),
            )
            .child(
                div()
                    .id("act-open-folder")
                    .w(px(34.0))
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .text_xs()
                    .text_color(muted_fg)
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.open_folder_dialog(window, cx);
                    }))
                    .child("DIR"),
            );

        // 2. Explorer Sidebar
        let sidebar_el = if self.sidebar_visible {
            let ws_name = self.workspace_display_name().to_uppercase();
            let count = self.visible_sidebar_entries.len();

            let header = div()
                .h(px(30.0))
                .w_full()
                .px_2()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(border_color)
                .text_xs()
                .text_color(muted_fg)
                .child(format!("EXPLORER · {ws_name}"));

            let toolbar = div()
                .h(px(28.0))
                .w_full()
                .px_2()
                .flex()
                .items_center()
                .gap_1()
                .border_b_1()
                .border_color(border_color)
                .text_xs()
                .child(
                    div()
                        .id("exp-open-folder")
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .bg(active_line_bg)
                        .text_color(fg)
                        .on_click(cx.listener(|this, _ev, window, cx| {
                            this.open_folder_dialog(window, cx);
                        }))
                        .child("Open"),
                )
                .child(
                    div()
                        .id("exp-new-file")
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(active_line_bg)
                        .text_color(accent)
                        .on_click(cx.listener(|this, _ev, window, cx| {
                            this.start_inline_prompt(InlinePromptKind::NewFile, window, cx);
                        }))
                        .child("+File"),
                )
                .child(
                    div()
                        .id("exp-new-folder")
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(active_line_bg)
                        .text_color(folder_color)
                        .on_click(cx.listener(|this, _ev, window, cx| {
                            this.start_inline_prompt(InlinePromptKind::NewFolder, window, cx);
                        }))
                        .child("+Dir"),
                )
                .child(
                    div()
                        .id("exp-collapse-all")
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(active_line_bg)
                        .text_color(muted_fg)
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.collapse_all_dirs();
                            cx.notify();
                        }))
                        .child("-"),
                )
                .child(
                    div()
                        .id("exp-refresh")
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(active_line_bg)
                        .text_color(muted_fg)
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.refresh_sidebar();
                            cx.notify();
                        }))
                        .child("↻"),
                );

            let mut panel = div()
                .w(px(250.0))
                .h_full()
                .flex()
                .flex_col()
                .bg(sidebar_bg)
                .border_r_1()
                .border_color(border_color)
                .child(header)
                .child(toolbar);

            if let Some(prompt) = &self.inline_prompt {
                let kind_label = match prompt.kind {
                    InlinePromptKind::NewFile => "New file",
                    InlinePromptKind::NewFolder => "New folder",
                };
                let target_label = prompt
                    .base_dir
                    .as_ref()
                    .map(|p| format!("{}/", p.to_string_lossy().replace('\\', "/")))
                    .unwrap_or_default();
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
                            .child(format!("{target_label}{}|", prompt.query)),
                    );
                if let Some(err) = &prompt.error {
                    prompt_box = prompt_box.child(div().text_color(error_color).child(err.clone()));
                }
                panel = panel.child(prompt_box);
            }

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
                        .child("No files in folder.")
                        .child(
                            div()
                                .id("exp-empty-open")
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .bg(active_line_bg)
                                .text_color(accent)
                                .on_click(cx.listener(|this, _ev, window, cx| {
                                    this.open_folder_dialog(window, cx);
                                }))
                                .child("Open Folder..."),
                        ),
                );
            } else {
                let active_path_for_tree = active_path.clone();
                panel = panel.child(
                    div().flex_1().overflow_hidden().child(
                        uniform_list(
                            "sidebar-tree",
                            count,
                            cx.processor(move |this, range: Range<usize>, _window, cx| {
                                range
                                    .filter_map(|ix| {
                                        this.visible_sidebar_entries.get(ix).map(|e| (ix, e))
                                    })
                                    .map(|(ix, entry)| {
                                        let label = entry
                                            .relative_path
                                            .file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_default();
                                        let indent = px((entry.depth * 14 + 8) as f32);
                                        let is_collapsed =
                                            this.collapsed_dirs.contains(&entry.relative_path);
                                        let is_selected_dir = entry.is_dir
                                            && this
                                                .selected_dir
                                                .as_ref()
                                                .is_some_and(|d| d == &entry.relative_path);
                                        let is_active_file = !entry.is_dir
                                            && active_path_for_tree
                                                .as_ref()
                                                .is_some_and(|p| p == &entry.path);
                                        let prefix = if entry.is_dir {
                                            if is_collapsed { "▸ " } else { "▾ " }
                                        } else {
                                            "  "
                                        };
                                        let row_bg = if is_active_file || is_selected_dir {
                                            active_line_bg
                                        } else {
                                            sidebar_bg
                                        };
                                        let row_fg = if entry.is_dir {
                                            folder_color
                                        } else if is_active_file {
                                            accent
                                        } else {
                                            fg
                                        };
                                        let entry_path = entry.path.clone();
                                        let entry_rel = entry.relative_path.clone();
                                        let is_dir = entry.is_dir;

                                        div()
                                            .id(("tree-entry", ix))
                                            .h(px(24.0))
                                            .w_full()
                                            .pl(indent)
                                            .pr_2()
                                            .flex()
                                            .items_center()
                                            .bg(row_bg)
                                            .text_color(row_fg)
                                            .text_xs()
                                            .overflow_hidden()
                                            .on_click(cx.listener(
                                                move |view, _ev, window, cx| {
                                                    if is_dir {
                                                        view.toggle_dir_collapsed(&entry_rel);
                                                        cx.notify();
                                                    } else {
                                                        view.selected_dir = entry_rel
                                                            .parent()
                                                            .filter(|p| !p.as_os_str().is_empty())
                                                            .map(Path::to_path_buf);
                                                        if let Err(err) = view.open_file_tab(
                                                            entry_path.clone(),
                                                            window,
                                                            cx,
                                                        ) {
                                                            view.status_notice =
                                                                Some(format!("Open failed: {err}"));
                                                            cx.notify();
                                                        }
                                                    }
                                                },
                                            ))
                                            .child(format!("{prefix}{label}"))
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .size_full()
                        .track_scroll(self.sidebar_scroll.clone()),
                    ),
                );
            }

            Some(panel)
        } else {
            None
        };

        // 3. Tab Bar (inside editor column, VS Code-style)
        let tab_bar = {
            let mut tabs_row = div().flex_1().h_full().flex().items_center().overflow_hidden();
            for (idx, tab) in self.tabs.iter().enumerate() {
                let buf = tab.read(cx).buffer();
                let name = buf
                    .path()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Untitled".to_string());
                let dirty = if buf.is_dirty() { " ●" } else { "" };
                let active = idx == self.active_tab;

                let mut tab_el = div()
                    .id(("tab", idx))
                    .px_3()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .bg(if active { bg } else { sidebar_bg })
                    .text_color(if active { fg } else { muted_fg })
                    .border_r_1()
                    .border_color(border_color)
                    .on_click(cx.listener(move |view, _ev, window, cx| {
                        view.active_tab = idx;
                        view.terminal_focused = false;
                        view.refocus_editor_or_root(window, cx);
                        cx.notify();
                    }));

                if active {
                    tab_el = tab_el.border_t_2().border_color(accent);
                }

                tab_el = tab_el.child(format!("{name}{dirty}")).child(
                    div()
                        .id(("tab-close", idx))
                        .px_1()
                        .rounded_sm()
                        .text_color(muted_fg)
                        .on_click(cx.listener(move |view, _ev, window, cx| {
                            cx.stop_propagation();
                            view.close_tab(idx, window, cx);
                        }))
                        .child("×"),
                );

                tabs_row = tabs_row.child(tab_el);
            }

            div()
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
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .child(
                            div()
                                .id("tabbar-new-file")
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(active_line_bg)
                                .text_color(fg)
                                .on_click(cx.listener(|this, _ev, window, cx| {
                                    this.start_inline_prompt(
                                        InlinePromptKind::NewFile,
                                        window,
                                        cx,
                                    );
                                }))
                                .child("+"),
                        )
                        .child(
                            div()
                                .id("tabbar-split")
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(active_line_bg)
                                .text_color(if self.split_pane.is_some() {
                                    accent
                                } else {
                                    muted_fg
                                })
                                .on_click(cx.listener(|this, _ev, window, cx| {
                                    this.toggle_split_pane(window, cx);
                                }))
                                .child("Split"),
                        ),
                )
        };

        // 4. Breadcrumb bar for active file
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
                .h(px(24.0))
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

        // 5. Editor area or Welcome screen
        let mut editor_area = div().flex_1().w_full().flex().overflow_hidden();
        if let Some(active) = self.tabs.get(self.active_tab) {
            editor_area = editor_area.child(div().flex_1().h_full().child(active.clone()));
            if let Some(split) = &self.split_pane {
                editor_area = editor_area.child(
                    div()
                        .flex_1()
                        .h_full()
                        .border_l_1()
                        .border_color(border_color)
                        .child(split.clone()),
                );
            }
        } else {
            let ws_path_label = self
                .workspace
                .as_ref()
                .map(|w| w.root().display().to_string())
                .unwrap_or_else(|| "No folder open".to_string());
            editor_area = editor_area.child(
                div()
                    .flex_1()
                    .h_full()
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
                    ),
            );
        }

        // 6. Editor Column (Tab Bar + Breadcrumb + Editor Area + Optional Terminal)
        let mut editor_column = div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(tab_bar);

        if let Some(crumb_el) = breadcrumb {
            editor_column = editor_column.child(crumb_el);
        }

        editor_column = editor_column.child(editor_area);

        if self.terminal_visible {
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
                let start = last_non_empty.saturating_sub(10);
                raw[start..last_non_empty].to_vec()
            } else if let Some(err) = &self.terminal_error {
                vec![format!("Terminal failed to start: {err}")]
            } else {
                vec!["Terminal disabled".to_string()]
            };

            let term_header = div()
                .h(px(26.0))
                .w_full()
                .px_3()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(border_color)
                .text_xs()
                .child(
                    div()
                        .text_color(if self.terminal_focused {
                            accent
                        } else {
                            muted_fg
                        })
                        .child(if self.terminal_focused {
                            "TERMINAL (active — type commands, Esc for editor)"
                        } else {
                            "TERMINAL (click to focus)"
                        }),
                )
                .child(
                    div()
                        .id("term-close")
                        .px_1p5()
                        .rounded_sm()
                        .text_color(muted_fg)
                        .on_click(cx.listener(|this, _ev, window, cx| {
                            cx.stop_propagation();
                            this.toggle_terminal(window, cx);
                        }))
                        .child("×"),
                );

            let mut term_body = div()
                .flex_1()
                .w_full()
                .px_3()
                .py_1()
                .flex()
                .flex_col()
                .overflow_hidden()
                .font_family(font_family.clone())
                .text_xs()
                .text_color(fg);
            for line in term_lines {
                term_body = term_body.child(div().h(px(16.0)).child(line));
            }

            let term_panel = div()
                .id("seef-terminal-panel")
                .h(px(200.0))
                .w_full()
                .flex()
                .flex_col()
                .bg(sidebar_bg)
                .border_t_1()
                .border_color(if self.terminal_focused {
                    accent
                } else {
                    border_color
                })
                .on_click(cx.listener(|this, _ev, window, cx| {
                    this.terminal_focused = true;
                    window.focus(&this.focus_handle);
                    cx.notify();
                }))
                .child(term_header)
                .child(term_body);

            editor_column = editor_column.child(term_panel);
        }

        // 7. Main Row (Activity Bar + Explorer Sidebar + Editor Column)
        let mut main_row = div()
            .flex_1()
            .w_full()
            .flex()
            .overflow_hidden()
            .child(activity_bar);

        if let Some(sb) = sidebar_el {
            main_row = main_row.child(sb);
        }
        main_row = main_row.child(editor_column);

        // 8. Root Container
        let mut root = div()
            .id("seef-workspace-root")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .flex()
            .flex_col()
            .bg(bg)
            .text_color(fg)
            .child(main_row);

        // 9. Interactive Overlay (Command Palette / Quick Open / Project Search)
        if self.overlay_mode != OverlayMode::None {
            let count = self.overlay_result_count();
            let title = match self.overlay_mode {
                OverlayMode::CommandPalette => "Command Palette",
                OverlayMode::FuzzyFinder => "Quick Open File",
                OverlayMode::ProjectSearch => "Project Search",
                OverlayMode::None => "",
            };
            root = root.child(
                div()
                    .h(px(220.0))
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
                                            .px_1p5()
                                            .rounded_sm()
                                            .on_click(cx.listener(|this, _ev, window, cx| {
                                                this.overlay_mode = OverlayMode::None;
                                                this.refocus_editor_or_root(window, cx);
                                                cx.notify();
                                            }))
                                            .child("×"),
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
                                                        e.relative_path
                                                            .to_string_lossy()
                                                            .into_owned()
                                                    })
                                                    .unwrap_or_default(),
                                                OverlayMode::ProjectSearch => this
                                                    .search_results
                                                    .get(ix)
                                                    .map(|m| {
                                                        let display_path = this
                                                            .workspace
                                                            .as_ref()
                                                            .and_then(|w| {
                                                                m.path.strip_prefix(w.root()).ok()
                                                            })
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
                    ),
            );
        }

        // 10. Unified VS Code-Style Status Bar
        let branch_label = self
            .git
            .as_ref()
            .and_then(|g| g.status_summary().ok())
            .and_then(|s| s.branch)
            .map(|b| format!("git:{b}"))
            .unwrap_or_else(|| "no-git".to_string());

        let (cursor_label, le_label, lang_label, diag_label, editor_status) =
            if let Some(active) = self.active_editor() {
                let ed = active.read(cx);
                let pos = ed.buffer().primary_position();
                let le = match ed.buffer().line_ending() {
                    LineEnding::Lf => "LF",
                    LineEnding::CrLf => "CRLF",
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
                    format!("E:{errors} W:{warnings}"),
                    ed.status_message().to_string(),
                )
            } else {
                (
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

        let left_status = if notice.is_empty() {
            format!("Seef IDE  |  {branch_label}  |  {diag_label}")
        } else {
            format!("Seef IDE  |  {branch_label}  |  {diag_label}  |  {notice}")
        };

        let mut right_status = div().flex().items_center().gap_3();
        if !cursor_label.is_empty() {
            right_status = right_status
                .child(cursor_label)
                .child(le_label)
                .child(lang_label);
        }
        right_status = right_status
            .child(format!("Theme: {}", self.theme.name))
            .child(
                div()
                    .id("status-terminal-btn")
                    .px_1p5()
                    .rounded_sm()
                    .bg(if self.terminal_visible {
                        active_line_bg
                    } else {
                        status_bg
                    })
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.toggle_terminal(window, cx);
                    }))
                    .child("Terminal"),
            );

        root.child(
            div()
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
                .child(right_status),
        )
    }
}
