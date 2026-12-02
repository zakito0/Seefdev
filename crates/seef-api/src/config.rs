use std::collections::HashMap;

use crate::LineEnding;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct EditorConfig {
    pub font_family: String,
    pub font_size: f32,
    pub line_height_multiplier: f32,
    pub tab_size: usize,
    pub insert_spaces: bool,
    pub show_line_numbers: bool,
    pub overscan_lines: usize,
    pub default_line_ending: Option<LineEnding>,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            font_family: "Consolas".to_string(),
            font_size: 14.0,
            line_height_multiplier: 1.43,
            tab_size: 4,
            insert_spaces: true,
            show_line_numbers: true,
            overscan_lines: 8,
            default_line_ending: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LspConfig {
    pub enabled: bool,
    pub idle_timeout_secs: u64,
}

impl Default for LspConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            idle_timeout_secs: 300,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PluginConfig {
    pub max_memory_bytes: usize,
    pub fuel_budget: u64,
    pub idle_unload_secs: u64,
}

impl Default for PluginConfig {
    fn default() -> Self {
        Self {
            max_memory_bytes: 64 * 1024 * 1024,
            fuel_budget: 10_000_000,
            idle_unload_secs: 300,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TerminalConfig {
    pub shell: Option<String>,
    pub scrollback_lines: usize,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            shell: None,
            scrollback_lines: 5_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Config {
    pub editor: EditorConfig,
    pub theme: String,
    pub lsp: LspConfig,
    pub plugins: PluginConfig,
    pub terminal: TerminalConfig,
    pub keymaps: HashMap<String, String>,
}

impl Default for Config {
    fn default() -> Self {
        let mut keymaps = HashMap::new();
        keymaps.insert("editor.save".to_string(), "primary+s".to_string());
        keymaps.insert("editor.undo".to_string(), "primary+z".to_string());
        keymaps.insert("editor.redo".to_string(), "primary+shift+z".to_string());
        Self {
            editor: EditorConfig::default(),
            theme: "seef-dark".to_string(),
            lsp: LspConfig::default(),
            plugins: PluginConfig::default(),
            terminal: TerminalConfig::default(),
            keymaps,
        }
    }
}
