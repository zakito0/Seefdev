use std::path::Path;

use gpui::{Div, ParentElement, Styled, div, px};
use seef_api::{GitFileStatus, GitFileStatusKind, GitProvider, Theme};

use crate::icons::{IconName, render_icon};
use crate::theme::to_gpui_rgba;

#[derive(Debug, Default)]
pub struct GitPanelState {
    pub commit_message: String,
    pub statuses: Vec<GitFileStatus>,
    pub last_error: Option<String>,
}

impl GitPanelState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn refresh(&mut self, git: Option<&dyn GitProvider>) {
        let Some(git) = git else {
            self.statuses.clear();
            self.last_error = None;
            return;
        };

        match git.file_statuses() {
            Ok(statuses) => {
                self.statuses = statuses;
                self.last_error = None;
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
    }

    pub fn staged_entries(&self) -> Vec<&GitFileStatus> {
        self.statuses
            .iter()
            .filter(|s| s.staged.is_some())
            .collect()
    }

    pub fn worktree_entries(&self) -> Vec<&GitFileStatus> {
        self.statuses
            .iter()
            .filter(|s| s.worktree.is_some())
            .collect()
    }

    pub fn stage(&mut self, git: &dyn GitProvider, rel_or_abs: &Path) -> anyhow::Result<()> {
        if let Err(err) = git.stage_path(rel_or_abs) {
            self.last_error = Some(err.to_string());
            return Err(err);
        }
        self.last_error = None;
        self.refresh(Some(git));
        Ok(())
    }

    pub fn unstage(&mut self, git: &dyn GitProvider, rel_or_abs: &Path) -> anyhow::Result<()> {
        if let Err(err) = git.unstage_path(rel_or_abs) {
            self.last_error = Some(err.to_string());
            return Err(err);
        }
        self.last_error = None;
        self.refresh(Some(git));
        Ok(())
    }

    pub fn commit(&mut self, git: &dyn GitProvider) -> anyhow::Result<String> {
        match git.commit_staged(&self.commit_message) {
            Ok(oid) => {
                self.commit_message.clear();
                self.last_error = None;
                self.refresh(Some(git));
                Ok(oid)
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
                Err(err)
            }
        }
    }
}

pub fn status_badge_letter(kind: GitFileStatusKind) -> &'static str {
    match kind {
        GitFileStatusKind::Added => "A",
        GitFileStatusKind::Modified => "M",
        GitFileStatusKind::Deleted => "D",
        GitFileStatusKind::Untracked => "U",
        GitFileStatusKind::Renamed => "R",
    }
}

/// Renders a single Source Control status entry row with icon and status badge.
pub fn render_git_status_row(
    entry: &GitFileStatus,
    staged: bool,
    theme: &Theme,
) -> Div {
    let fg = to_gpui_rgba(theme.colors.foreground);
    let muted = to_gpui_rgba(theme.colors.gutter_foreground);
    let accent = to_gpui_rgba(theme.colors.accent);
    let bg = to_gpui_rgba(theme.colors.gutter_background);

    let kind = if staged {
        entry.staged
    } else {
        entry.worktree
    };
    let badge = kind.map(status_badge_letter).unwrap_or("");
    let path_label = entry.relative_path.to_string_lossy().replace('\\', "/");
    let action_icon = if staged {
        IconName::Check
    } else {
        IconName::Plus
    };

    div()
        .h(px(24.0))
        .w_full()
        .px_2()
        .flex()
        .items_center()
        .justify_between()
        .bg(bg)
        .text_xs()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .overflow_hidden()
                .child(render_icon(IconName::File, 13.0, muted))
                .child(div().text_color(fg).child(path_label)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(render_icon(action_icon, 12.0, muted))
                .child(div().text_color(accent).child(badge)),
        )
}
