use gpui::{Div, ParentElement, Styled, div, px};
use seef_api::{ColorToken, LanguagePackInfo, PackInstallState, Theme};

use crate::icons::{IconName, render_icon};
use crate::theme::to_gpui_rgba;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExtensionsFilterTab {
    #[default]
    All,
    Installed,
    Available,
}

#[derive(Debug, Default)]
pub struct ExtensionsPanelState {
    pub packs: Vec<LanguagePackInfo>,
    pub filter_tab: ExtensionsFilterTab,
    pub search_query: String,
    pub refreshing: bool,
    pub offline_mode: bool,
}

impl ExtensionsPanelState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_packs(&mut self, packs: Vec<LanguagePackInfo>, offline_mode: bool) {
        self.packs = packs;
        self.offline_mode = offline_mode;
    }

    pub fn filtered_packs(&self) -> Vec<&LanguagePackInfo> {
        let q = self.search_query.trim().to_ascii_lowercase();
        let q_no_dot = q.trim_start_matches('.');

        self.packs
            .iter()
            .filter(|pack| match self.filter_tab {
                ExtensionsFilterTab::All => true,
                ExtensionsFilterTab::Installed => matches!(
                    pack.state,
                    PackInstallState::Builtin
                        | PackInstallState::Installed
                        | PackInstallState::UpdateAvailable
                ),
                ExtensionsFilterTab::Available => matches!(
                    pack.state,
                    PackInstallState::Available
                        | PackInstallState::Installing
                        | PackInstallState::Failed
                ),
            })
            .filter(|pack| {
                if q.is_empty() {
                    return true;
                }
                pack.id.to_ascii_lowercase().contains(&q)
                    || pack.name.to_ascii_lowercase().contains(&q)
                    || pack.description.to_ascii_lowercase().contains(&q)
                    || pack.extensions.iter().any(|ext| {
                        let clean = ext.trim_start_matches('.').to_ascii_lowercase();
                        (!q_no_dot.is_empty() && clean.contains(q_no_dot))
                            || format!(".{clean}").contains(&q)
                    })
            })
            .collect()
    }

    pub fn apply_status_update(
        &mut self,
        pack_id: &str,
        state: PackInstallState,
        message: Option<String>,
    ) {
        if let Some(pack) = self.packs.iter_mut().find(|p| p.id == pack_id) {
            pack.state = state;
            pack.status_message = message;
        }
    }

    pub fn active_install_label(&self) -> Option<String> {
        let installing: Vec<&LanguagePackInfo> = self
            .packs
            .iter()
            .filter(|p| p.state == PackInstallState::Installing)
            .collect();
        match installing.len() {
            0 => None,
            1 => Some(format!("Installing {}...", installing[0].name)),
            n => Some(format!("Installing {n} language packs...")),
        }
    }
}

pub fn pack_state_badge_label(state: PackInstallState) -> &'static str {
    match state {
        PackInstallState::Builtin => "Built-in",
        PackInstallState::Available => "Available",
        PackInstallState::Installing => "Installing...",
        PackInstallState::Installed => "Installed",
        PackInstallState::UpdateAvailable => "Update",
        PackInstallState::Failed => "Failed",
    }
}

/// Renders a single Language Pack card row (without interactive action buttons, which are wired in `WorkspaceView`).
pub fn render_extension_row(pack: &LanguagePackInfo, offline_mode: bool, theme: &Theme) -> Div {
    let fg = to_gpui_rgba(theme.colors.foreground);
    let muted = to_gpui_rgba(theme.colors.gutter_foreground);
    let accent = to_gpui_rgba(theme.colors.accent);
    let active_bg = to_gpui_rgba(theme.colors.active_line);
    let sidebar_bg = to_gpui_rgba(theme.colors.gutter_background);
    let error_color = to_gpui_rgba(ColorToken::rgb(0xF3, 0x8B, 0xA8));
    let ok_color = to_gpui_rgba(ColorToken::rgb(0xA6, 0xE3, 0xA1));

    let badge_color = match pack.state {
        PackInstallState::Builtin => muted,
        PackInstallState::Available => accent,
        PackInstallState::Installing => accent,
        PackInstallState::Installed => ok_color,
        PackInstallState::UpdateAvailable => accent,
        PackInstallState::Failed => error_color,
    };

    let top_row = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap_1p5()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .overflow_hidden()
                .child(render_icon(IconName::Extensions, 12.0, accent))
                .child(div().text_color(fg).child(pack.name.clone()))
                .when_some_version(pack.version.as_deref(), muted),
        )
        .child(
            div()
                .px_1()
                .py_0p5()
                .rounded_sm()
                .bg(active_bg)
                .text_color(badge_color)
                .child(pack_state_badge_label(pack.state)),
        );

    let subtitle = if let Some(msg) = &pack.status_message
        && !msg.is_empty()
        && matches!(
            pack.state,
            PackInstallState::Failed | PackInstallState::Installing
        ) {
        msg.clone()
    } else if offline_mode && matches!(pack.state, PackInstallState::Available | PackInstallState::UpdateAvailable) {
        format!("{} (offline)", pack.description)
    } else {
        pack.description.clone()
    };

    let subtitle_color = if pack.state == PackInstallState::Failed {
        error_color
    } else {
        muted
    };

    let mut meta_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap_1()
        .overflow_hidden();

    for ext in pack.extensions.iter().take(4) {
        let clean = ext.trim_start_matches('.');
        meta_row = meta_row.child(
            div()
                .px_1()
                .rounded_sm()
                .bg(active_bg)
                .text_color(muted)
                .child(format!(".{clean}")),
        );
    }

    if pack.has_syntax_grammar {
        meta_row = meta_row.child(div().text_color(muted).child("Grammar"));
    }
    if pack.has_lsp {
        meta_row = meta_row.child(div().text_color(muted).child("LSP"));
    }

    div()
        .h(px(62.0))
        .w_full()
        .px_2()
        .py_1()
        .flex()
        .flex_col()
        .justify_between()
        .bg(sidebar_bg)
        .text_xs()
        .overflow_hidden()
        .child(top_row)
        .child(
            div()
                .w_full()
                .overflow_hidden()
                .text_color(subtitle_color)
                .child(subtitle),
        )
        .child(meta_row)
}

trait DivExt: Sized {
    fn when_some_version(self, version: Option<&str>, color: gpui::Rgba) -> Self;
}

impl DivExt for Div {
    fn when_some_version(self, version: Option<&str>, color: gpui::Rgba) -> Self {
        if let Some(ver) = version
            && !ver.is_empty()
        {
            self.child(div().text_color(color).child(format!("v{ver}")))
        } else {
            self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pack(id: &str, name: &str, exts: &[&str], state: PackInstallState) -> LanguagePackInfo {
        LanguagePackInfo {
            id: id.to_string(),
            name: name.to_string(),
            description: format!("{name} language support"),
            version: Some("1.0.0".to_string()),
            extensions: exts.iter().map(|s| (*s).to_string()).collect(),
            state,
            has_syntax_grammar: true,
            has_lsp: true,
            mason_package: Some(format!("{id}-lsp")),
            status_message: None,
        }
    }

    #[test]
    fn extensions_panel_filters_by_tab_and_query() {
        let mut panel = ExtensionsPanelState::new();
        panel.set_packs(
            vec![
                sample_pack("rust", "Rust", &["rs"], PackInstallState::Builtin),
                sample_pack("toml", "TOML", &["toml"], PackInstallState::Installed),
                sample_pack("go", "Go", &["go"], PackInstallState::Available),
                sample_pack("yaml", "YAML", &["yml", "yaml"], PackInstallState::Installing),
            ],
            false,
        );

        assert_eq!(panel.filtered_packs().len(), 4);

        panel.filter_tab = ExtensionsFilterTab::Installed;
        let installed: Vec<&str> = panel
            .filtered_packs()
            .into_iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(installed, vec!["rust", "toml"]);

        panel.filter_tab = ExtensionsFilterTab::Available;
        let available: Vec<&str> = panel
            .filtered_packs()
            .into_iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(available, vec!["go", "yaml"]);

        panel.filter_tab = ExtensionsFilterTab::All;
        panel.search_query = "go".to_string();
        assert_eq!(
            panel
                .filtered_packs()
                .into_iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["go"]
        );

        panel.search_query = ".go".to_string();
        assert_eq!(
            panel
                .filtered_packs()
                .into_iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["go"]
        );

        panel.search_query = "RUST".to_string();
        assert_eq!(
            panel
                .filtered_packs()
                .into_iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["rust"]
        );
    }

    #[test]
    fn extensions_panel_tracks_active_installs_for_status_bar() {
        let mut panel = ExtensionsPanelState::new();
        panel.set_packs(
            vec![
                sample_pack("go", "Go", &["go"], PackInstallState::Available),
                sample_pack("toml", "TOML", &["toml"], PackInstallState::Available),
            ],
            false,
        );

        assert_eq!(panel.active_install_label(), None);

        panel.apply_status_update("go", PackInstallState::Installing, None);
        assert_eq!(
            panel.active_install_label().as_deref(),
            Some("Installing Go...")
        );

        panel.apply_status_update("toml", PackInstallState::Installing, None);
        assert_eq!(
            panel.active_install_label().as_deref(),
            Some("Installing 2 language packs...")
        );

        panel.apply_status_update("go", PackInstallState::Installed, None);
        assert_eq!(
            panel.active_install_label().as_deref(),
            Some("Installing TOML...")
        );

        panel.apply_status_update("toml", PackInstallState::Failed, Some("network error".into()));
        assert_eq!(panel.active_install_label(), None);
    }
}
