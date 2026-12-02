use std::ops::Range;
use std::sync::Arc;

use gpui::{
    Context, FocusHandle, Focusable, HighlightStyle, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, ScrollStrategy, StatefulInteractiveElement, Styled, StyledText, Task,
    UniformListScrollHandle, Window, div, px, uniform_list,
};
use seef_api::{
    CommandRegistry, Config, CoreEvent, Diagnostic, DiagnosticSeverity, EventBus, GitProvider,
    GutterDiff, GutterDiffKind, HighlightSpan, LspProvider, Position, Revision, SyntaxProvider,
    TextSnapshot, Theme,
};
use seef_core::TextBuffer;

use crate::input::{EditorAction, map_keystroke_with_keymaps};
use crate::theme::to_gpui_rgba;

const LINE_HEIGHT_PX: f32 = 20.0;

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
    focus_handle: FocusHandle,
    scroll_handle: UniformListScrollHandle,
    line_cache: Option<LineWindowCache>,
    _event_task: Task<()>,
    pending_save_task: Option<Task<()>>,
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
                if this
                    .update(cx, |view, cx| {
                        if is_diag {
                            view.refresh_diagnostics();
                        }
                        if is_git {
                            view.refresh_git_diffs();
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
            focus_handle,
            scroll_handle,
            line_cache: None,
            _event_task: event_task,
            pending_save_task: None,
            save_in_flight: false,
            queued_save: false,
            show_status_bar: true,
            status_message: "Ready".to_string(),
            event_redraw_count: 0,
        };
        view.refresh_diagnostics();
        view.refresh_git_diffs();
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

    pub fn language_label(&self) -> String {
        if let Some(syntax) = &self.syntax
            && let Some(path) = self.buffer.path()
            && let Some(lang) = syntax.language_for_path(path)
        {
            return lang;
        }
        "Plain Text".to_string()
    }

    pub fn status_message(&self) -> &str {
        &self.status_message
    }

    pub fn event_redraw_count(&self) -> usize {
        self.event_redraw_count
    }

    pub fn refresh_diagnostics(&mut self) {
        if let Some(lsp) = &self.lsp {
            self.cached_diagnostics = lsp.diagnostics(self.buffer.id());
        }
    }

    pub fn refresh_git_diffs(&mut self) {
        if let Some(git) = &self.git
            && let Some(path) = self.buffer.path()
            && let Ok(diffs) = git.gutter_diffs(path, &self.buffer.snapshot().text())
        {
            self.cached_gutter_diffs = diffs;
        }
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.cached_diagnostics
    }

    pub fn gutter_diffs(&self) -> &[GutterDiff] {
        &self.cached_gutter_diffs
    }

    pub fn highlight_spans(&mut self) -> &[HighlightSpan] {
        let rev = self.buffer.revision();
        let needs_refresh = self
            .cached_highlights
            .as_ref()
            .is_none_or(|(cached_rev, _)| *cached_rev != rev);
        if needs_refresh {
            let mut spans = if let Some(syntax) = &self.syntax {
                let snap = self.buffer.snapshot();
                syntax.highlight_buffer(
                    self.buffer.id(),
                    rev,
                    self.buffer.path().map(|p| p.as_path()),
                    &snap.text(),
                )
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
        let line_count = self.buffer.len_lines().max(1);
        let clamped_start = range.start.min(line_count);
        let clamped_end = range.end.min(line_count);
        let snap = self.buffer.snapshot();
        let rev = snap.revision();

        let cache_hit = self.line_cache.as_ref().is_some_and(|c| {
            c.revision == rev && c.range.start <= clamped_start && c.range.end >= clamped_end
        });

        if !cache_hit {
            let overscan = self.config.editor.overscan_lines;
            let win_start = clamped_start.saturating_sub(overscan);
            let win_end = (clamped_end + overscan).min(line_count);
            let mut lines = Vec::with_capacity(win_end.saturating_sub(win_start));
            for ix in win_start..win_end {
                lines.push(snap.line_without_ending(ix).unwrap_or_default());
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
                let buffer_id = snapshot.id();
                let path_for_io = job_path.clone();
                let write_result = bg
                    .spawn(async move { snapshot.write_to_path(&path_for_io) })
                    .await;

                let follow_up = this.update(cx, |view, cx| {
                    match write_result {
                        Ok(()) => {
                            view.buffer.mark_saved(Some(job_path.clone()), saved_rev);
                            view.status_message = format!("Saved {}", job_path.display());
                            if let Some(lsp) = &view.lsp {
                                lsp.notify_buffer_saved(buffer_id, job_path.clone());
                            }
                            view.refresh_git_diffs();
                            view.event_bus.publish(CoreEvent::BufferSaved {
                                id: buffer_id,
                                path: job_path,
                            });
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

    fn notify_edit_observers(&mut self, old_rev: Revision, new_rev: Revision, edits: &[seef_api::TextEdit]) {
        if let Some(syntax) = &self.syntax {
            let text = self.buffer.snapshot().text();
            syntax.on_buffer_edited(
                self.buffer.id(),
                old_rev,
                new_rev,
                self.buffer.path().map(|p| p.as_path()),
                edits,
                &text,
            );
        }
        if let Some(lsp) = &self.lsp {
            lsp.notify_buffer_changed(
                self.buffer.id(),
                new_rev,
                self.buffer.snapshot().text(),
            );
        }
        self.refresh_git_diffs();
    }

    pub fn handle_action(&mut self, action: EditorAction, cx: &mut Context<Self>) {
        let buffer_id = self.buffer.id();
        let old_rev = self.buffer.revision();
        match action {
            EditorAction::InsertText(text) => {
                if let Ok((revision, edits)) = self.buffer.insert_text(&text)
                    && !edits.is_empty()
                {
                    self.notify_edit_observers(old_rev, revision, &edits);
                    self.event_bus.publish(CoreEvent::BufferEdited {
                        id: buffer_id,
                        revision,
                        edits,
                    });
                }
            }
            EditorAction::InsertNewline => {
                if let Ok((revision, edits)) = self.buffer.insert_newline() {
                    self.notify_edit_observers(old_rev, revision, &edits);
                    self.event_bus.publish(CoreEvent::BufferEdited {
                        id: buffer_id,
                        revision,
                        edits,
                    });
                }
            }
            EditorAction::InsertTab => {
                if let Ok((revision, edits)) = self.buffer.insert_text("\t") {
                    self.notify_edit_observers(old_rev, revision, &edits);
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
                    self.notify_edit_observers(old_rev, revision, &edits);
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
                    self.notify_edit_observers(old_rev, revision, &edits);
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
                    self.notify_edit_observers(old_rev, revision, &edits);
                    self.event_bus.publish(CoreEvent::BufferEdited {
                        id: buffer_id,
                        revision,
                        edits,
                    });
                }
            }
            EditorAction::Redo => {
                if let Ok(Some((revision, edits))) = self.buffer.redo() {
                    self.notify_edit_observers(old_rev, revision, &edits);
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
            | EditorAction::CloseTab => {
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
        let line_count = self.buffer.len_lines().max(1);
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
            .font_family(font_family)
            .child(
                div().flex_1().size_full().overflow_hidden().child(
                    uniform_list(
                        "editor-lines",
                        line_count,
                        cx.processor(move |this, range: Range<usize>, _window, cx| {
                            let visible_lines = this.visible_lines_cached(range.clone());
                            let primary = this.buffer.primary_position();
                            let rope = this.buffer.rope().clone();
                            let spans = this
                                .cached_highlights
                                .as_ref()
                                .map(|(_, s)| s.as_slice())
                                .unwrap_or(&[]);

                            range
                                .zip(visible_lines)
                                .map(|(line_ix, line_text)| {
                                    let is_active = line_ix == primary.line;
                                    let line_byte_start = if line_ix < rope.len_lines() {
                                        rope.line_to_byte(line_ix)
                                    } else {
                                        rope.len_bytes()
                                    };
                                    let line_runs = build_line_highlights(
                                        &line_text,
                                        line_byte_start,
                                        spans,
                                        &this.theme,
                                    );
                                    let diff_kind = this
                                        .cached_gutter_diffs
                                        .iter()
                                        .find(|d| d.line == line_ix)
                                        .map(|d| d.kind);
                                    let has_diag = this.cached_diagnostics.iter().any(|d| {
                                        d.range.start.line <= line_ix && line_ix <= d.range.end.line
                                    });
                                    let clicked_col = line_text.chars().count();

                                    let mut row = div()
                                        .id(("editor-line", line_ix))
                                        .h(px(LINE_HEIGHT_PX))
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .text_sm()
                                        .on_click(cx.listener(
                                            move |view, _event, window, cx| {
                                                window.focus(&view.focus_handle);
                                                view.set_cursor_position(
                                                    Position {
                                                        line: line_ix,
                                                        col: clicked_col,
                                                    },
                                                    cx,
                                                );
                                            },
                                        ));

                                    if is_active {
                                        row = row.bg(active_line_bg);
                                    }

                                    if show_line_numbers {
                                        let diff_bar_color = match diff_kind {
                                            Some(GutterDiffKind::Added) => to_gpui_rgba(
                                                seef_api::ColorToken::rgb(0xA6, 0xE3, 0xA1),
                                            ),
                                            Some(GutterDiffKind::Modified) => accent_color,
                                            Some(GutterDiffKind::Deleted) => to_gpui_rgba(
                                                seef_api::ColorToken::rgb(0xF3, 0x8B, 0xA8),
                                            ),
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
                                                .child(
                                                    div().w(px(3.0)).h_full().bg(diff_bar_color),
                                                )
                                                .child(format!("{:>4}", line_ix + 1)),
                                        );
                                    }

                                    let content_el = if is_active {
                                        let split_byte = line_text
                                            .char_indices()
                                            .nth(primary.col)
                                            .map(|(b, _)| b)
                                            .unwrap_or(line_text.len());
                                        let (before, after) = line_text.split_at(split_byte);
                                        let before_runs =
                                            slice_highlights(&line_runs, 0, split_byte);
                                        let after_runs = slice_highlights(
                                            &line_runs,
                                            split_byte,
                                            line_text.len(),
                                        );
                                        let mut line_div = div()
                                            .flex_1()
                                            .h_full()
                                            .px_2()
                                            .flex()
                                            .items_center()
                                            .overflow_hidden()
                                            .text_color(fg);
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
                                        line_div
                                    } else {
                                        div()
                                            .flex_1()
                                            .h_full()
                                            .px_2()
                                            .flex()
                                            .items_center()
                                            .overflow_hidden()
                                            .text_color(fg)
                                            .child(
                                                StyledText::new(line_text)
                                                    .with_highlights(line_runs),
                                            )
                                    };

                                    row.child(content_el)
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .size_full()
                    .track_scroll(self.scroll_handle.clone()),
                ),
            );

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
