use std::collections::HashMap;

use crate::LineEnding;

pub const LARGE_FILE_BYTES: u64 = 5 * 1024 * 1024;
pub const STREAMING_FILE_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_LINE_HIGHLIGHT_CHARS: usize = 10_000;

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Default,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum LargeFileTier {
    #[default]
    Full,
    LargeEditable,
    ReadOnlyStreaming,
}

impl LargeFileTier {
    /// Classifies a file size in bytes into the corresponding editor handling tier.
    pub const fn for_byte_len(len: u64) -> Self {
        if len >= STREAMING_FILE_BYTES {
            Self::ReadOnlyStreaming
        } else if len >= LARGE_FILE_BYTES {
            Self::LargeEditable
        } else {
            Self::Full
        }
    }
}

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
    pub show_minimap: bool,
    pub auto_save_delay_ms: Option<u64>,
    pub max_line_highlight_chars: usize,
    pub max_indexed_files: usize,
    pub max_tree_depth: usize,
    pub show_hidden_files: bool,
    pub show_ignored_files: bool,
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
            show_minimap: true,
            auto_save_delay_ms: None,
            max_line_highlight_chars: MAX_LINE_HIGHLIGHT_CHARS,
            max_indexed_files: 250_000,
            max_tree_depth: 64,
            show_hidden_files: false,
            show_ignored_files: false,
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

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LanguagePacksConfig {
    pub auto_install: bool,
    pub offline_mode: bool,
    pub registry_url: String,
    pub idle_unload_secs: u64,
}

impl Default for LanguagePacksConfig {
    fn default() -> Self {
        Self {
            auto_install: true,
            offline_mode: false,
            registry_url:
                "https://github.com/mason-org/mason-registry/releases/latest/download/registry.json.zip"
                    .to_string(),
            idle_unload_secs: 300,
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
    pub language_packs: LanguagePacksConfig,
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
            language_packs: LanguagePacksConfig::default(),
            keymaps,
        }
    }
}
