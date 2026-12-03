use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use gpui::{
    Context, FocusHandle, Focusable, HighlightStyle, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, ScrollStrategy, StatefulInteractiveElement, Styled, StyledText, Task,
    UniformListScrollHandle, Window, div, px, uniform_list,
};
use seef_api::{
    CommandRegistry, Config, CoreEvent, Diagnostic, DiagnosticSeverity, EventBus, GitProvider,
    GutterDiff, GutterDiffKind, HighlightSpan, LargeFileTier, LspProvider, PackInstallState,
    Position, Revision, SyntaxProvider, Theme, ToastLevel,
};
use seef_core::TextBuffer;

use crate::input::{EditorAction, map_keystroke_with_keymaps};
use crate::minimap;
use crate::theme::to_gpui_rgba;

const LINE_HEIGHT_PX: f32 = 20.0;
const READ_ONLY_STATUS_MSG: &str = "Read-only streaming file — editing disabled";

fn catch_provider_panic<T>(
    event_bus: &Arc<dyn EventBus>,
    provider_name: &str,
    f: impl FnOnce() -> T,
) -> Option<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(val) => Some(val),
        Err(_) => {
            tracing::warn!(
                provider = provider_name,
                "external provider panicked; isolating failure"
            );
            event_bus.publish(CoreEvent::NotificationToast {
                level: ToastLevel::Warning,
                message: format!("{provider_name} provider encountered an internal error"),
            });
            None
        }
    }
}

#[derive(Debug, Clone)]
struct LineWindowCache {
    revision: Revision,
    range: Range<usize>,
    lines: Vec<String>,
}

impl LineWindowCache {
    fn get_line(&self, line_ix: usize) -> Option<&str> {
        if line_ix < self.range.start || line_ix >= self.range.end {
            return None;
        }
        self.lines
            .get(line_ix - self.range.start)
            .map(String::as_str)
    }
}

pub struct EditorView {
    buffer: TextBuffer,
    config: Config,
    theme: Theme,
    event_bus: Arc<dyn EventBus>,
    commands: Arc<CommandRegistry>,
    syntax: Option<Arc<dyn SyntaxProvider>>,
    lsp: Option<Arc<dyn LspProvider>>,
    git: Option<Arc<dyn GitProvider>>,
    cached_highlights: Option<(Revision, Vec<HighlightSpan>)>,
    cached_gutter_diffs: Vec<GutterDiff>,
    cached_diagnostics: Vec<Diagnostic>,
    inline_diff_base: Option<String>,
    inline_diff_markers: HashMap<usize, String>,
    focus_handle: FocusHandle,
    scroll_handle: UniformListScrollHandle,
    line_cache: Option<LineWindowCache>,
    _event_task: Task<()>,
    pending_save_task: Option<Task<()>>,
    git_diff_gen: u64,
    _git_diff_task: Option<Task<()>>,
    save_in_flight: bool,
    queued_save: bool,
    show_status_bar: bool,
    status_message: String,
    event_redraw_count: usize,
}

impl EditorView {
    pub fn new(
        buffer: TextBuffer,
        config: Config,
        theme: Theme,
        event_bus: Arc<dyn EventBus>,
        commands: Arc<CommandRegistry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_providers(
            buffer, config, theme, event_bus, commands, None, None, None, window, cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_providers(
        buffer: TextBuffer,
        config: Config,
        theme: Theme,
        event_bus: Arc<dyn EventBus>,
        commands: Arc<CommandRegistry>,
        syntax: Option<Arc<dyn SyntaxProvider>>,
        lsp: Option<Arc<dyn LspProvider>>,
        git: Option<Arc<dyn GitProvider>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle);

        let rx: flume::Receiver<CoreEvent> = event_bus.subscribe();
        let buffer_id = buffer.id();
        let event_task = cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv_async().await {
                let should_notify = match &event {
                    CoreEvent::BufferOpened { id, .. }
                    | CoreEvent::BufferEdited { id, .. }
                    | CoreEvent::BufferClosed { id }
                    | CoreEvent::SyntaxUpdated { id, .. }
                    | CoreEvent::DiagnosticsUpdated { id } => *id == buffer_id,
                    CoreEvent::BufferSaved { .. }
                    | CoreEvent::GitStatusChanged { .. }
                    | CoreEvent::WorkspaceFileChanged { .. }
                    | CoreEvent::WorkspaceBatchChanged { .. }
                    | CoreEvent::CommandDispatched { .. } => true,
                    CoreEvent::LanguagePackStatusChanged { state, .. } => {
                        *state == PackInstallState::Installed
                    }
                    CoreEvent::NotificationToast { .. } => false,
                };
                if !should_notify {
                    continue;
                }
                let is_diag = matches!(event, CoreEvent::DiagnosticsUpdated { .. });
                let is_git = matches!(
                    event,
                    CoreEvent::GitStatusChanged { .. } | CoreEvent::BufferSaved { .. }
                );
                let is_edited = matches!(event, CoreEvent::BufferEdited { .. });
                let is_pack_installed = matches!(
                    event,
                    CoreEvent::LanguagePackStatusChanged {
                        state: PackInstallState::Installed,
                        ..
                    }
                );
                if this
                    .update(cx, |view, cx| {
                        if is_diag {
                            view.refresh_diagnostics();
                        }
                        if is_edited && view.inline_diff_base.is_some() {
                            view.recompute_inline_diff_markers();
                        }
                        if is_git {
                            view.refresh_git_diffs_async(cx);
                        }
                        if is_pack_installed {
                            view.cached_highlights = None;
                        }
                        view.event_redraw_count += 1;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });

        let scroll_handle = UniformListScrollHandle::new();
        let initial_line = buffer.primary_position().line;
        if initial_line > 0 {
            scroll_handle.scroll_to_item(initial_line, ScrollStrategy::Center);
        }

        let mut view = Self {
            buffer,
            config,
            theme,
            event_bus,
            commands,
            syntax,
            lsp,
            git,
            cached_highlights: None,
            cached_gutter_diffs: Vec::new(),
            cached_diagnostics: Vec::new(),
            inline_diff_base: None,
            inline_diff_markers: HashMap::new(),
            focus_handle,
            scroll_handle,
            line_cache: None,
            _event_task: event_task,
            pending_save_task: None,
            git_diff_gen: 0,
            _git_diff_task: None,
            save_in_flight: false,
            queued_save: false,
            show_status_bar: true,
            status_message: "Ready".to_string(),
            event_redraw_count: 0,
        };
        view.refresh_diagnostics();
        view.refresh_git_diffs_async(cx);
        view
    }

    pub fn buffer(&self) -> &TextBuffer {
        &self.buffer
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn set_config(&mut self, config: Config, cx: &mut Context<Self>) {
        self.config = config;
        self.line_cache = None;
        cx.notify();
    }

    pub fn set_show_status_bar(&mut self, show: bool) {
        self.show_status_bar = show;
    }

    pub fn set_cursor_position(&mut self, pos: Position, cx: &mut Context<Self>) {
        self.buffer.set_cursor(pos);
        self.scroll_handle
            .scroll_to_item(pos.line, ScrollStrategy::Center);
        cx.notify();
    }

    pub fn file_tier(&self) -> LargeFileTier {
        self.buffer.file_tier()
    }

    pub fn large_file_banner(&self) -> Option<&'static str> {
        match self.buffer.file_tier() {
            LargeFileTier::Full => None,
            LargeFileTier::LargeEditable => Some(
                "Large file (>5 MB): Tree-sitter, LSP, Git gutter, and Minimap disabled for responsiveness",
            ),
            LargeFileTier::ReadOnlyStreaming => {
                Some("Read-only streaming mode (>50 MB): edits disabled to protect memory")
            }
        }
    }

    pub fn truncated_line_display(line: &str, max_chars: usize) -> (String, usize) {
        let mut char_indices = line.char_indices();
        if let Some((cutoff_byte, _)) = char_indices.nth(max_chars) {
            let omitted = line[cutoff_byte..].chars().count();
            (line[..cutoff_byte].to_string(), omitted)
        } else {
            (line.to_string(), 0)
        }
    }

    pub fn set_inline_diff_base(&mut self, head_text: Option<String>, cx: &mut Context<Self>) {
        self.inline_diff_base = head_text;
        self.recompute_inline_diff_markers();
        cx.notify();
    }

    pub fn inline_diff_base(&self) -> Option<&str> {
        self.inline_diff_base.as_deref()
    }

    pub fn is_inline_diff_enabled(&self) -> bool {
        self.inline_diff_base.is_some()
    }

    pub fn inline_diff_marker_for_line(&self, line_ix: usize) -> Option<String> {
        self.inline_diff_markers.get(&line_ix).cloned()
    }

    fn recompute_inline_diff_markers(&mut self) {
        let Some(base_text) = self.inline_diff_base.as_deref() else {
            self.inline_diff_markers.clear();
            return;
        };
        if self.buffer.file_tier() == LargeFileTier::ReadOnlyStreaming {
            self.inline_diff_markers.clear();
            return;
        }
        let current_text = self.buffer.text_snapshot().text();
        self.inline_diff_markers = compute_inline_diff_markers(base_text, &current_text);
    }

    pub fn language_label(&self) -> String {
        if let Some(syntax) = &self.syntax
            && let Some(path) = self.buffer.path()
            && let Some(lang) = catch_provider_panic(&self.event_bus, "Syntax", || {
                syntax.language_for_path(path)
            })
            .flatten()
        {
            return lang;
        }
        "Plain Text".to_string()
    }

    pub fn status_message(&self) -> &str {
        &self.status_message
    }

    pub(crate) fn complete_save_success(
        &mut self,
        job_path: std::path::PathBuf,
        saved_rev: Revision,
        cx: &mut Context<Self>,
    ) {
        let buffer_id = self.buffer.id();
        self.buffer.mark_saved(Some(job_path.clone()), saved_rev);
        self.status_message = format!("Saved {}", job_path.display());
        if self.buffer.file_tier() == LargeFileTier::Full {
            if let Some(lsp) = self.lsp.clone() {
                let saved_path = job_path.clone();
                let _ = catch_provider_panic(&self.event_bus, "LSP", || {
                    lsp.notify_buffer_saved(buffer_id, saved_path);
                });
            }
            self.refresh_git_diffs_async(cx);
        }
        self.event_bus.publish(CoreEvent::BufferSaved {
            id: buffer_id,
            path: job_path,
        });
        cx.notify();
    }

    pub fn event_redraw_count(&self) -> usize {
        self.event_redraw_count
    }

    pub fn refresh_diagnostics(&mut self) {
        if self.buffer.file_tier() != LargeFileTier::Full {
            self.cached_diagnostics.clear();
            return;
        }
        if let Some(lsp) = self.lsp.clone() {
            let buffer_id = self.buffer.id();
            if let Some(diags) =
                catch_provider_panic(&self.event_bus, "LSP", || lsp.diagnostics(buffer_id))
            {
                self.cached_diagnostics = diags;
            } else {
                self.cached_diagnostics.clear();
            }
        }
    }

    pub fn refresh_git_diffs(&mut self) {
        if self.buffer.file_tier() != LargeFileTier::Full {
            self.cached_gutter_diffs.clear();
            self.recompute_inline_diff_markers();
            return;
        }
        if let Some(git) = self.git.clone()
            && let Some(path) = self.buffer.path().cloned()
        {
            let text = self.buffer.text_snapshot().text();
            match catch_provider_panic(&self.event_bus, "Git", || git.gutter_diffs(&path, &text)) {
                Some(Ok(diffs)) => self.cached_gutter_diffs = diffs,
                Some(Err(_)) | None => self.cached_gutter_diffs.clear(),
            }
        }
        if self.inline_diff_base.is_some() {
            self.recompute_inline_diff_markers();
        }
    }

    pub fn refresh_git_diffs_async(&mut self, cx: &mut Context<Self>) {
        self.git_diff_gen = self.git_diff_gen.wrapping_add(1);
        let generation = self.git_diff_gen;
        if self.buffer.file_tier() != LargeFileTier::Full {
            self._git_diff_task = None;
            self.cached_gutter_diffs.clear();
            self.recompute_inline_diff_markers();
            return;
        }
        let (Some(git), Some(path)) = (self.git.clone(), self.buffer.path().cloned()) else {
            self._git_diff_task = None;
            return;
        };
        let text = self.buffer.text_snapshot().text();
        let bus = Arc::clone(&self.event_bus);
        let bg = cx.background_executor().clone();
        self._git_diff_task = Some(cx.spawn(async move |this, cx| {
            let result = bg
                .spawn(async move {
                    catch_provider_panic(&bus, "Git", || git.gutter_diffs(&path, &text))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.git_diff_gen != generation {
                    return;
                }
                match result {
                    Some(Ok(diffs)) => view.cached_gutter_diffs = diffs,
                    Some(Err(_)) | None => view.cached_gutter_diffs.clear(),
                }
                if view.inline_diff_base.is_some() {
                    view.recompute_inline_diff_markers();
                }
                cx.notify();
            });
        }));
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.cached_diagnostics
    }

    pub fn gutter_diffs(&self) -> &[GutterDiff] {
        &self.cached_gutter_diffs
    }

    pub fn highlight_spans(&mut self) -> &[HighlightSpan] {
        if self.buffer.file_tier() != LargeFileTier::Full {
            self.cached_highlights = None;
            return &[];
        }
        let rev = self.buffer.revision();
        let needs_refresh = self
            .cached_highlights
            .as_ref()
            .is_none_or(|(cached_rev, _)| *cached_rev != rev);
        if needs_refresh {
            let mut spans = if let Some(syntax) = self.syntax.clone() {
                let id = self.buffer.id();
                let path = self.buffer.path().cloned();
                let text = self.buffer.text_snapshot().text();
                catch_provider_panic(&self.event_bus, "Syntax", || {
                    syntax.highlight_buffer(id, rev, path.as_deref(), &text)
                })
                .unwrap_or_default()
            } else {
                Vec::new()
            };
            spans.sort_by_key(|s| (s.range.start, s.range.end));
            self.cached_highlights = Some((rev, spans));
        }
        self.cached_highlights
            .as_ref()
            .map(|(_, s)| s.as_slice())
            .unwrap_or(&[])
    }

    pub fn visible_lines_cached(&mut self, range: Range<usize>) -> Vec<String> {
        let line_count = self.buffer.total_lines_tiered().max(1);
        let clamped_start = range.start.min(line_count);
        let clamped_end = range.end.min(line_count);
        let rev = self.buffer.revision();

        let cache_hit = self.line_cache.as_ref().is_some_and(|c| {
            c.revision == rev && c.range.start <= clamped_start && c.range.end >= clamped_end
        });

        if !cache_hit {
            let overscan = self.config.editor.overscan_lines;
            let win_start = clamped_start.saturating_sub(overscan);
            let win_end = (clamped_end + overscan).min(line_count);
            let mut lines = Vec::with_capacity(win_end.saturating_sub(win_start));
            for ix in win_start..win_end {
                lines.push(self.buffer.line_without_ending_tiered(ix).unwrap_or_default());
            }
            self.line_cache = Some(LineWindowCache {
                revision: rev,
                range: win_start..win_end,
                lines,
            });
        }

        let cache = self.line_cache.as_ref().expect("line cache populated");
        (clamped_start..clamped_end)
            .map(|ix| cache.get_line(ix).unwrap_or_default().to_string())
            .collect()
    }

    pub fn save_buffer(&mut self, cx: &mut Context<Self>) {
        if self.buffer.is_read_only() {
            self.status_message = READ_ONLY_STATUS_MSG.to_string();
            cx.notify();
            return;
        }
        let Some(target_path) = self.buffer.path().cloned() else {
            self.status_message = "Buffer has no file path".to_string();
            cx.notify();
            return;
        };

        if self.commands.has_command("editor.save") {
            let _ = self.commands.dispatch_default("editor.save");
        }

        if self.save_in_flight {
            self.queued_save = true;
            self.status_message = format!("Save queued for {}...", target_path.display());
            cx.notify();
            return;
        }

        self.save_in_flight = true;
        self.queued_save = false;
        let initial_snapshot = self.buffer.snapshot();
        self.status_message = format!("Saving {}...", target_path.display());
        cx.notify();

        let bg = cx.background_executor().clone();
        self.pending_save_task = Some(cx.spawn(async move |this, cx| {
            let mut next_job = Some((target_path, initial_snapshot));
            while let Some((job_path, snapshot)) = next_job {
                let saved_rev = snapshot.revision();
                let path_for_io = job_path.clone();
                let write_result = bg
                    .spawn(async move { snapshot.write_to_path(&path_for_io) })
                    .await;

                let follow_up = this.update(cx, |view, cx| {
                    match write_result {
                        Ok(()) => {
                            view.complete_save_success(job_path, saved_rev, cx);
                        }
                        Err(err) => {
                            tracing::error!(error = %err, "failed to save buffer");
                            view.status_message = format!("Save failed: {err}");
                        }
                    }

                    if view.queued_save {
                        view.queued_save = false;
                        if let Some(next_path) = view.buffer.path().cloned() {
                            let next_snap = view.buffer.snapshot();
                            view.status_message = format!("Saving {}...", next_path.display());
                            cx.notify();
                            return Some((next_path, next_snap));
                        }
                    }

                    view.save_in_flight = false;
                    cx.notify();
                    None
                });

                match follow_up {
                    Ok(Some(next)) => next_job = Some(next),
                    _ => break,
                }
            }
        }));
    }

    fn notify_edit_observers(
        &mut self,
        old_rev: Revision,
        new_rev: Revision,
        edits: &[seef_api::TextEdit],
        cx: &mut Context<Self>,
    ) {
        if self.inline_diff_base.is_some() {
            self.recompute_inline_diff_markers();
        }
        if self.buffer.file_tier() != LargeFileTier::Full {
            return;
        }
        if self.syntax.is_some() || self.lsp.is_some() {
            let text = self.buffer.text_snapshot().text();
            if let Some(syntax) = self.syntax.clone() {
                let id = self.buffer.id();
                let path = self.buffer.path().cloned();
                let _ = catch_provider_panic(&self.event_bus, "Syntax", || {
                    syntax.on_buffer_edited(id, old_rev, new_rev, path.as_deref(), edits, &text);
                });
            }
            if let Some(lsp) = self.lsp.clone() {
                let id = self.buffer.id();
                let _ = catch_provider_panic(&self.event_bus, "LSP", || {
                    lsp.notify_buffer_changed(id, new_rev, text);
                });
            }
        }
        self.refresh_git_diffs_async(cx);
    }

    pub fn handle_action(&mut self, action: EditorAction, cx: &mut Context<Self>) {
        if self.buffer.is_read_only()
            && matches!(
                action,
                EditorAction::InsertText(_)
                    | EditorAction::InsertNewline
                    | EditorAction::InsertTab
                    | EditorAction::Backspace
                    | EditorAction::DeleteForward
                    | EditorAction::Undo
                    | EditorAction::Redo
                    | EditorAction::Save
            )
        {
            self.status_message = READ_ONLY_STATUS_MSG.to_string();
            cx.notify();
            return;
        }
        let buffer_id = self.buffer.id();
        let old_rev = self.buffer.revision();
        match action {
            EditorAction::InsertText(text) => {
                if let Ok((revision, edits)) = self.buffer.insert_text(&text)
                    && !edits.is_empty()
                {
                    self.notify_edit_observers(old_rev, revision, &edits, cx);
                    self.event_bus.publish(CoreEvent::BufferEdited {
                        id: buffer_id,
                        revision,
                        edits,
                    });
                }
            }
            EditorAction::InsertNewline => {
                if let Ok((revision, edits)) = self.buffer.insert_newline() {
                    self.notify_edit_observers(old_rev, revision, &edits, cx);
                    self.event_bus.publish(CoreEvent::BufferEdited {
                        id: buffer_id,
                        revision,
                        edits,
                    });
                }
            }
            EditorAction::InsertTab => {
                if let Ok((revision, edits)) = self.buffer.insert_text("\t") {
                    self.notify_edit_observers(old_rev, revision, &edits, cx);
                    self.event_bus.publish(CoreEvent::BufferEdited {
                        id: buffer_id,
                        revision,
                        edits,
                    });
                }
            }
            EditorAction::Backspace => {
                if let Ok((revision, edits)) = self.buffer.backspace()
                    && !edits.is_empty()
                {
                    self.notify_edit_observers(old_rev, revision, &edits, cx);
                    self.event_bus.publish(CoreEvent::BufferEdited {
                        id: buffer_id,
                        revision,
                        edits,
                    });
                }
            }
            EditorAction::DeleteForward => {
                if let Ok((revision, edits)) = self.buffer.delete_forward()
                    && !edits.is_empty()
                {
                    self.notify_edit_observers(old_rev, revision, &edits, cx);
                    self.event_bus.publish(CoreEvent::BufferEdited {
                        id: buffer_id,
                        revision,
                        edits,
                    });
                }
            }
            EditorAction::Move { motion, extend } => {
                self.buffer.move_cursors(motion, extend);
            }
            EditorAction::SelectAll => {
                self.buffer.select_all();
            }
            EditorAction::Undo => {
                if let Ok(Some((revision, edits))) = self.buffer.undo() {
                    self.notify_edit_observers(old_rev, revision, &edits, cx);
                    self.event_bus.publish(CoreEvent::BufferEdited {
                        id: buffer_id,
                        revision,
                        edits,
                    });
                }
            }
            EditorAction::Redo => {
                if let Ok(Some((revision, edits))) = self.buffer.redo() {
                    self.notify_edit_observers(old_rev, revision, &edits, cx);
                    self.event_bus.publish(CoreEvent::BufferEdited {
                        id: buffer_id,
                        revision,
                        edits,
                    });
                }
            }
            EditorAction::Save => {
                self.save_buffer(cx);
                return;
            }
            EditorAction::DispatchCommand(cmd) => {
                if self.commands.has_command(&cmd) {
                    let _ = self.commands.dispatch_default(&cmd);
                }
            }
            EditorAction::ToggleCommandPalette
            | EditorAction::ToggleFuzzyFinder
            | EditorAction::ToggleProjectSearch
            | EditorAction::ToggleSidebar
            | EditorAction::SplitPane
            | EditorAction::ToggleTerminal
            | EditorAction::OpenFolder
            | EditorAction::OpenFile
            | EditorAction::NewFile
            | EditorAction::NewFolder
            | EditorAction::CloseTab
            | EditorAction::ToggleZenMode
            | EditorAction::ToggleRightSidebar
            | EditorAction::ToggleBottomDock
            | EditorAction::ToggleMinimap
            | EditorAction::ToggleCompactFolders => {
                // Handled by WorkspaceView when mounted inside a workspace shell
            }
        }

        let cursor_line = self.buffer.primary_position().line;
        let scroll_top = -self.scroll_handle.0.borrow().base_handle.offset().y;
        let item_top = px(cursor_line as f32 * LINE_HEIGHT_PX);
        let strategy = if item_top < scroll_top {
            ScrollStrategy::Top
        } else {
            ScrollStrategy::Bottom
        };
        self.scroll_handle.scroll_to_item(cursor_line, strategy);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(action) = map_keystroke_with_keymaps(
            &event.keystroke,
            self.config.editor.tab_size,
            self.config.editor.insert_spaces,
            &self.config.keymaps,
        ) {
            if action.is_workspace_action() {
                // Let WorkspaceView handle shell-level shortcuts once.
                return;
            }
            self.handle_action(action, cx);
            cx.stop_propagation();
        }
    }
}

fn build_line_highlights(
    line_text: &str,
    line_byte_start: usize,
    spans: &[HighlightSpan],
    theme: &Theme,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if line_text.is_empty() || spans.is_empty() {
        return Vec::new();
    }
    let line_byte_end = line_byte_start.saturating_add(line_text.len());
    let start_idx = spans.partition_point(|s| s.range.end <= line_byte_start);
    let mut runs = Vec::new();
    let mut cursor = 0usize;

    for span in &spans[start_idx..] {
        if span.range.start >= line_byte_end {
            break;
        }
        let raw_start = span.range.start.saturating_sub(line_byte_start).max(cursor);
        let raw_end = span.range.end.min(line_byte_end).saturating_sub(line_byte_start);
        if raw_start >= raw_end || raw_end > line_text.len() {
            continue;
        }
        if !line_text.is_char_boundary(raw_start) || !line_text.is_char_boundary(raw_end) {
            continue;
        }
        runs.push((
            raw_start..raw_end,
            HighlightStyle {
                color: Some(to_gpui_rgba(theme.token_color(&span.token)).into()),
                ..Default::default()
            },
        ));
        cursor = raw_end;
    }

    runs
}

fn slice_highlights(
    runs: &[(Range<usize>, HighlightStyle)],
    sub_start: usize,
    sub_end: usize,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if sub_start >= sub_end || runs.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (range, style) in runs {
        if range.end <= sub_start {
            continue;
        }
        if range.start >= sub_end {
            break;
        }
        let s = range.start.max(sub_start) - sub_start;
        let e = range.end.min(sub_end) - sub_start;
        if s < e {
            out.push((s..e, *style));
        }
    }
    out
}

impl Focusable for EditorView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for EditorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let line_count = self.buffer.total_lines_tiered().max(1);
        let is_full_tier = self.buffer.file_tier() == LargeFileTier::Full;
        let show_minimap = self.config.editor.show_minimap && is_full_tier;
        let max_line_chars = self.config.editor.max_line_highlight_chars;
        let cursor_pos = self.buffer.primary_position();
        let bg = to_gpui_rgba(self.theme.colors.background);
        let fg = to_gpui_rgba(self.theme.colors.foreground);
        let gutter_bg = to_gpui_rgba(self.theme.colors.gutter_background);
        let gutter_fg = to_gpui_rgba(self.theme.colors.gutter_foreground);
        let active_line_bg = to_gpui_rgba(self.theme.colors.active_line);
        let cursor_color = to_gpui_rgba(self.theme.colors.cursor);
        let status_bg = to_gpui_rgba(self.theme.colors.status_bar_background);
        let status_fg = to_gpui_rgba(self.theme.colors.status_bar_foreground);
        let border_color = to_gpui_rgba(self.theme.colors.border);
        let keyword_color = to_gpui_rgba(self.theme.token_color("keyword"));
        let accent_color = to_gpui_rgba(self.theme.colors.accent);
        let deleted_color = to_gpui_rgba(seef_api::ColorToken::rgb(0xF3, 0x8B, 0xA8));
        let deleted_bg = gpui::Rgba {
            a: 0.14,
            ..deleted_color
        };

        let _ = self.highlight_spans();

        let file_label = self
            .buffer
            .path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "[untitled]".to_string());
        let dirty_mark = if self.buffer.is_dirty() { " *" } else { "" };
        let le_label = match self.buffer.line_ending() {
            seef_api::LineEnding::Lf => "LF",
            seef_api::LineEnding::CrLf => "CRLF",
        };
        let diag_errors = self
            .cached_diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
            .count();
        let diag_warnings = self
            .cached_diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Warning)
            .count();
        let status_text = format!(
            "{file_label}{dirty_mark}  |  Ln {}, Col {}  |  {le_label}  |  E:{diag_errors} W:{diag_warnings}  |  {}",
            cursor_pos.line + 1,
            cursor_pos.col + 1,
            self.status_message
        );

        let show_line_numbers = self.config.editor.show_line_numbers;
        let font_family = self.config.editor.font_family.clone();

        let mut root = div()
            .id("seef-editor-root")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_click(cx.listener(|this, _event, window, _cx| {
                window.focus(&this.focus_handle);
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(bg)
            .text_color(fg)
            .font_family(font_family);

        if let Some(banner_text) = self.large_file_banner() {
            let banner_bg = gpui::Rgba {
                a: 0.16,
                ..accent_color
            };
            root = root.child(
                div()
                    .id("large-file-banner")
                    .h(px(26.0))
                    .w_full()
                    .px_3()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(border_color)
                    .bg(banner_bg)
                    .text_color(accent_color)
                    .text_xs()
                    .child(banner_text),
            );
        }

        if self.inline_diff_base.is_some() {
            let added = self
                .cached_gutter_diffs
                .iter()
                .filter(|d| d.kind == GutterDiffKind::Added)
                .count();
            let modified = self
                .cached_gutter_diffs
                .iter()
                .filter(|d| d.kind == GutterDiffKind::Modified)
                .count();
            let deleted = self
                .cached_gutter_diffs
                .iter()
                .filter(|d| d.kind == GutterDiffKind::Deleted)
                .count();
            root = root.child(
                div()
                    .id("inline-diff-header")
                    .h(px(24.0))
                    .w_full()
                    .px_3()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(border_color)
                    .bg(gutter_bg)
                    .text_color(gutter_fg)
                    .text_xs()
                    .child(format!(
                        "Inline Diff (vs HEAD): +{added} ~{modified} -{deleted}"
                    )),
            );
        }

        let editor_list = div().flex_1().h_full().overflow_hidden().child(
            uniform_list(
                "editor-lines",
                line_count,
                cx.processor(move |this, range: Range<usize>, _window, cx| {
                    let visible_lines = this.visible_lines_cached(range.clone());
                    let primary = this.buffer.primary_position();
                    let rope = if is_full_tier {
                        Some(this.buffer.rope().clone())
                    } else {
                        None
                    };
                    let spans = this
                        .cached_highlights
                        .as_ref()
                        .map(|(_, s)| s.as_slice())
                        .unwrap_or(&[]);

                    range
                        .zip(visible_lines)
                        .map(|(line_ix, raw_line_text)| {
                            let is_active = line_ix == primary.line;
                            let (display_text, omitted) =
                                Self::truncated_line_display(&raw_line_text, max_line_chars);
                            let line_runs = if let Some(ref rope) = rope
                                && !spans.is_empty()
                                && line_ix < rope.len_lines()
                            {
                                let line_byte_start = rope.line_to_byte(line_ix);
                                build_line_highlights(
                                    &display_text,
                                    line_byte_start,
                                    spans,
                                    &this.theme,
                                )
                            } else {
                                Vec::new()
                            };
                            let diff_kind = this
                                .cached_gutter_diffs
                                .iter()
                                .find(|d| d.line == line_ix)
                                .map(|d| d.kind);
                            let diff_marker = this.inline_diff_marker_for_line(line_ix);
                            let has_diag = this.cached_diagnostics.iter().any(|d| {
                                d.range.start.line <= line_ix && line_ix <= d.range.end.line
                            });
                            let clicked_col = raw_line_text.chars().count();

                            let mut row = div()
                                .id(("editor-line", line_ix))
                                .h(px(LINE_HEIGHT_PX))
                                .w_full()
                                .flex()
                                .items_center()
                                .text_sm()
                                .on_click(cx.listener(move |view, _event, window, cx| {
                                    window.focus(&view.focus_handle);
                                    view.set_cursor_position(
                                        Position {
                                            line: line_ix,
                                            col: clicked_col,
                                        },
                                        cx,
                                    );
                                }));

                            if is_active {
                                row = row.bg(active_line_bg);
                            }

                            if show_line_numbers {
                                let diff_bar_color = match diff_kind {
                                    Some(GutterDiffKind::Added) => {
                                        to_gpui_rgba(seef_api::ColorToken::rgb(0xA6, 0xE3, 0xA1))
                                    }
                                    Some(GutterDiffKind::Modified) => accent_color,
                                    Some(GutterDiffKind::Deleted) => deleted_color,
                                    None => gutter_bg,
                                };
                                row = row.child(
                                    div()
                                        .w(px(60.0))
                                        .h_full()
                                        .px_2()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .bg(gutter_bg)
                                        .text_color(if has_diag {
                                            keyword_color
                                        } else {
                                            gutter_fg
                                        })
                                        .child(div().w(px(3.0)).h_full().bg(diff_bar_color))
                                        .child(format!("{:>4}", line_ix + 1)),
                                );
                            }

                            let mut line_div = div()
                                .flex_1()
                                .h_full()
                                .px_2()
                                .flex()
                                .items_center()
                                .overflow_hidden()
                                .text_color(fg);

                            if is_active {
                                let display_chars = display_text.chars().count();
                                if primary.col <= display_chars {
                                    let split_byte = display_text
                                        .char_indices()
                                        .nth(primary.col)
                                        .map(|(b, _)| b)
                                        .unwrap_or(display_text.len());
                                    let (before, after) = display_text.split_at(split_byte);
                                    let before_runs =
                                        slice_highlights(&line_runs, 0, split_byte);
                                    let after_runs = slice_highlights(
                                        &line_runs,
                                        split_byte,
                                        display_text.len(),
                                    );
                                    if !before.is_empty() {
                                        line_div = line_div.child(
                                            StyledText::new(before.to_string())
                                                .with_highlights(before_runs),
                                        );
                                    }
                                    line_div = line_div.child(
                                        div().w(px(2.0)).h(px(16.0)).bg(cursor_color),
                                    );
                                    if !after.is_empty() {
                                        line_div = line_div.child(
                                            StyledText::new(after.to_string())
                                                .with_highlights(after_runs),
                                        );
                                    }
                                } else {
                                    if !display_text.is_empty() {
                                        line_div = line_div.child(
                                            StyledText::new(display_text)
                                                .with_highlights(line_runs),
                                        );
                                    }
                                    line_div = line_div.child(
                                        div().w(px(2.0)).h(px(16.0)).bg(cursor_color),
                                    );
                                }
                            } else {
                                line_div = line_div.child(
                                    StyledText::new(display_text).with_highlights(line_runs),
                                );
                            }

                            if omitted > 0 {
                                line_div = line_div.child(
                                    div()
                                        .ml_2()
                                        .text_xs()
                                        .text_color(gutter_fg)
                                        .child(format!("[+{omitted} chars truncated]")),
                                );
                            }

                            if let Some(marker) = diff_marker {
                                line_div = line_div.child(
                                    div()
                                        .ml_3()
                                        .px_1()
                                        .rounded_sm()
                                        .bg(deleted_bg)
                                        .text_color(deleted_color)
                                        .text_xs()
                                        .child(marker),
                                );
                            }

                            row.child(line_div)
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .size_full()
            .track_scroll(self.scroll_handle.clone()),
        );

        let mut editor_body = div().flex_1().size_full().overflow_hidden().flex().child(editor_list);
        if show_minimap {
            let (visible_start, visible_count) = {
                let scroll_state = self.scroll_handle.0.borrow();
                let scroll_top = -f32::from(scroll_state.base_handle.offset().y);
                let viewport_h = f32::from(scroll_state.base_handle.bounds().size.height);
                let item_h = scroll_state
                    .last_item_size
                    .map(|s| f32::from(s.item.height))
                    .filter(|&h| h > 0.0)
                    .unwrap_or(LINE_HEIGHT_PX);
                let start = ((scroll_top.max(0.0) / item_h).floor() as usize)
                    .min(line_count.saturating_sub(1));
                let count = if viewport_h > 0.0 {
                    ((viewport_h / item_h).ceil() as usize).max(1)
                } else {
                    30
                };
                (start, count)
            };
            let sample_cap = visible_count.clamp(60, 160);
            let minimap_lines = if line_count <= sample_cap {
                (0..line_count)
                    .map(|ix| self.buffer.line_without_ending_tiered(ix).unwrap_or_default())
                    .collect()
            } else {
                (0..sample_cap)
                    .map(|sample_ix| {
                        let line_ix = (sample_ix * (line_count - 1)) / (sample_cap - 1);
                        self.buffer
                            .line_without_ending_tiered(line_ix)
                            .unwrap_or_default()
                    })
                    .collect()
            };
            let entity = cx.entity().clone();
            editor_body = editor_body.child(minimap::render_minimap(
                minimap_lines,
                line_count,
                visible_start,
                visible_count,
                &self.theme,
                move |target_line, window, cx| {
                    entity.update(cx, |view, cx| {
                        window.focus(&view.focus_handle);
                        let clamped =
                            target_line.min(view.buffer.total_lines_tiered().saturating_sub(1));
                        view.scroll_handle
                            .scroll_to_item(clamped, ScrollStrategy::Center);
                        view.buffer.set_cursor(Position {
                            line: clamped,
                            col: 0,
                        });
                        cx.notify();
                    });
                },
            ));
        }

        root = root.child(editor_body);

        if self.show_status_bar {
            root = root.child(
                div()
                    .h(px(26.0))
                    .w_full()
                    .px_3()
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(border_color)
                    .bg(status_bg)
                    .text_color(status_fg)
                    .text_xs()
                    .child(status_text),
            );
        }

        root
    }
}

fn format_inline_diff_marker(old_line: &str) -> String {
    let (preview, omitted) = EditorView::truncated_line_display(old_line, 80);
    if omitted > 0 {
        format!("- {preview}...")
    } else {
        format!("- {preview}")
    }
}

fn line_similarity(a: &str, b: &str) -> u64 {
    let a_trim = a.trim();
    let b_trim = b.trim();
    if a_trim.is_empty() && b_trim.is_empty() {
        return 1;
    }
    if a_trim.is_empty() || b_trim.is_empty() {
        return 0;
    }
    let prefix = a_trim
        .bytes()
        .zip(b_trim.bytes())
        .take_while(|(x, y)| x == y)
        .count() as u64;
    let suffix = a_trim
        .bytes()
        .rev()
        .zip(b_trim.bytes().rev())
        .take_while(|(x, y)| x == y)
        .count() as u64;
    let mut counts_a = [0u16; 256];
    let mut counts_b = [0u16; 256];
    for byte in a_trim.bytes() {
        counts_a[byte as usize] = counts_a[byte as usize].saturating_add(1);
    }
    for byte in b_trim.bytes() {
        counts_b[byte as usize] = counts_b[byte as usize].saturating_add(1);
    }
    let overlap: u64 = counts_a
        .iter()
        .zip(counts_b.iter())
        .map(|(&x, &y)| u64::from(x.min(y)))
        .sum();
    prefix * 4 + suffix * 4 + overlap
}

fn align_smaller_to_larger(smaller: &[&str], larger: &[&str]) -> Vec<(usize, usize)> {
    let m = smaller.len();
    let n = larger.len();
    if m == 0 || n == 0 {
        return Vec::new();
    }
    if m.saturating_mul(n) > 40_000 {
        return (0..m.min(n)).map(|k| (k, k)).collect();
    }
    let cols = n + 1;
    let mut dp = vec![0u64; (m + 1) * cols];
    let mut take = vec![false; (m + 1) * cols];
    for i in 1..=m {
        for j in i..=n {
            let match_score = dp[(i - 1) * cols + (j - 1)] + line_similarity(smaller[i - 1], larger[j - 1]);
            if j == i {
                dp[i * cols + j] = match_score;
                take[i * cols + j] = true;
            } else {
                let skip_score = dp[i * cols + (j - 1)];
                if match_score > skip_score {
                    dp[i * cols + j] = match_score;
                    take[i * cols + j] = true;
                } else {
                    dp[i * cols + j] = skip_score;
                }
            }
        }
    }

    let mut pairs = Vec::with_capacity(m);
    let mut i = m;
    let mut j = n;
    while i > 0 {
        if take[i * cols + j] {
            pairs.push((i - 1, j - 1));
            i -= 1;
            j -= 1;
        } else {
            j -= 1;
        }
    }
    pairs.reverse();
    pairs
}

fn lcs_anchors(base: &[&str], cur: &[&str]) -> Vec<(usize, usize)> {
    let m = base.len();
    let n = cur.len();
    if m == 0 || n == 0 {
        return Vec::new();
    }
    if m.saturating_mul(n) <= 2_000_000 {
        let cols = n + 1;
        let mut dp = vec![0u32; (m + 1) * cols];
        for i in 1..=m {
            for j in 1..=n {
                dp[i * cols + j] = if base[i - 1] == cur[j - 1] {
                    dp[(i - 1) * cols + (j - 1)] + 1
                } else {
                    dp[(i - 1) * cols + j].max(dp[i * cols + (j - 1)])
                };
            }
        }
        let mut anchors = Vec::new();
        let mut i = m;
        let mut j = n;
        while i > 0 && j > 0 {
            if base[i - 1] == cur[j - 1] {
                anchors.push((i - 1, j - 1));
                i -= 1;
                j -= 1;
            } else if dp[(i - 1) * cols + j] >= dp[i * cols + (j - 1)] {
                i -= 1;
            } else {
                j -= 1;
            }
        }
        anchors.reverse();
        return anchors;
    }

    // Fallback for very large diffs: unique-line patience anchors + LIS.
    let mut base_occ: HashMap<&str, (usize, usize)> = HashMap::new();
    for (ix, line) in base.iter().enumerate() {
        let entry = base_occ.entry(*line).or_insert((0, ix));
        entry.0 += 1;
        entry.1 = ix;
    }
    let mut cur_occ: HashMap<&str, (usize, usize)> = HashMap::new();
    for (ix, line) in cur.iter().enumerate() {
        let entry = cur_occ.entry(*line).or_insert((0, ix));
        entry.0 += 1;
        entry.1 = ix;
    }
    let mut candidates: Vec<(usize, usize)> = base_occ
        .into_iter()
        .filter_map(|(line, (b_cnt, b_ix))| {
            if b_cnt != 1 {
                return None;
            }
            let (c_cnt, c_ix) = cur_occ.get(line).copied()?;
            if c_cnt == 1 { Some((b_ix, c_ix)) } else { None }
        })
        .collect();
    candidates.sort_by_key(|&(b_ix, _)| b_ix);
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut tails: Vec<usize> = Vec::new();
    let mut tail_cand: Vec<usize> = Vec::new();
    let mut prev = vec![None; candidates.len()];
    for (idx, &(_, c_ix)) in candidates.iter().enumerate() {
        let pos = tails.partition_point(|&val| val < c_ix);
        if pos > 0 {
            prev[idx] = Some(tail_cand[pos - 1]);
        }
        if pos == tails.len() {
            tails.push(c_ix);
            tail_cand.push(idx);
        } else {
            tails[pos] = c_ix;
            tail_cand[pos] = idx;
        }
    }
    let mut anchors = Vec::new();
    let mut cur_idx = tail_cand.last().copied();
    while let Some(idx) = cur_idx {
        anchors.push(candidates[idx]);
        cur_idx = prev[idx];
    }
    anchors.reverse();
    anchors
}

fn emit_hunk_markers(
    base_hunk: &[&str],
    cur_lines: &[&str],
    cur_range: Range<usize>,
    markers: &mut HashMap<usize, String>,
) {
    let d_len = base_hunk.len();
    let i_len = cur_range.len();
    if d_len == 0 {
        return;
    }
    if i_len == 0 {
        if !cur_lines.is_empty() {
            let target_line = if cur_range.start < cur_lines.len() {
                cur_range.start
            } else {
                cur_lines.len() - 1
            };
            markers
                .entry(target_line)
                .or_insert_with(|| format_inline_diff_marker(base_hunk[0]));
        }
        return;
    }
    if d_len == i_len {
        for (offset, old_line) in base_hunk.iter().enumerate() {
            markers.insert(cur_range.start + offset, format_inline_diff_marker(old_line));
        }
        return;
    }
    let cur_hunk = &cur_lines[cur_range.clone()];
    let pairs = if d_len <= i_len {
        align_smaller_to_larger(base_hunk, cur_hunk)
    } else {
        align_smaller_to_larger(cur_hunk, base_hunk)
            .into_iter()
            .map(|(c_ix, b_ix)| (b_ix, c_ix))
            .collect()
    };
    for (b_ix, c_ix) in pairs {
        markers
            .entry(cur_range.start + c_ix)
            .or_insert_with(|| format_inline_diff_marker(base_hunk[b_ix]));
    }
}

fn compute_inline_diff_markers(base_text: &str, current_text: &str) -> HashMap<usize, String> {
    let base_lines: Vec<&str> = base_text.lines().collect();
    let cur_lines: Vec<&str> = current_text.lines().collect();
    let mut markers = HashMap::new();
    if base_lines.is_empty() {
        return markers;
    }

    let mut prefix = 0usize;
    while prefix < base_lines.len()
        && prefix < cur_lines.len()
        && base_lines[prefix] == cur_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (base_lines.len() - prefix)
        && suffix < (cur_lines.len() - prefix)
        && base_lines[base_lines.len() - 1 - suffix] == cur_lines[cur_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let base_end = base_lines.len() - suffix;
    let cur_end = cur_lines.len() - suffix;
    let anchors = lcs_anchors(&base_lines[prefix..base_end], &cur_lines[prefix..cur_end]);

    let mut prev_b = prefix;
    let mut prev_c = prefix;
    for (b_off, c_off) in anchors {
        let next_b = prefix + b_off;
        let next_c = prefix + c_off;
        emit_hunk_markers(
            &base_lines[prev_b..next_b],
            &cur_lines,
            prev_c..next_c,
            &mut markers,
        );
        prev_b = next_b + 1;
        prev_c = next_c + 1;
    }
    emit_hunk_markers(
        &base_lines[prev_b..base_end],
        &cur_lines,
        prev_c..cur_end,
        &mut markers,
    );

    markers
}
