use std::path::Path;

fn default_lsp_idle() -> u64 {
    300
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LanguageMeta {
    pub id: String,
    pub name: String,
    pub extensions: Vec<String>,
    pub comment_line: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct SyntaxPackConfig {
    pub grammar_source: Option<String>,
    pub grammar_wasm_url: Option<String>,
    pub grammar_sha256: Option<String>,
    pub highlights_query: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LspPackConfig {
    pub mason_package: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_lsp_idle")]
    pub idle_timeout_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DapPackConfig {
    pub mason_package: Option<String>,
    pub adapter_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LanguagePackManifest {
    pub language: LanguageMeta,
    pub syntax: Option<SyntaxPackConfig>,
    pub lsp: Option<LspPackConfig>,
    pub dap: Option<DapPackConfig>,
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum PackInstallState {
    Builtin,
    Available,
    Installing,
    Installed,
    UpdateAvailable,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LanguagePackInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: Option<String>,
    pub extensions: Vec<String>,
    pub state: PackInstallState,
    pub has_syntax_grammar: bool,
    pub has_lsp: bool,
    pub mason_package: Option<String>,
    pub status_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DynamicLanguageRegistration {
    pub language_id: String,
    pub extensions: Vec<String>,
    pub wasm_bytes: Option<Vec<u8>>,
    pub highlights_scm: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DynamicLspRegistration {
    pub language_id: String,
    pub extensions: Vec<String>,
    pub program: String,
    pub args: Vec<String>,
    pub idle_timeout_secs: u64,
}

pub trait LanguagePackProvider: Send + Sync {
    fn list_packs(&self) -> Vec<LanguagePackInfo>;
    fn pack_for_path(&self, path: &Path) -> Option<LanguagePackInfo>;
    fn ensure_pack_for_path(&self, path: &Path) -> anyhow::Result<bool>;
    fn install_pack(&self, pack_id: &str) -> anyhow::Result<LanguagePackInfo>;
    fn update_pack(&self, pack_id: &str) -> anyhow::Result<LanguagePackInfo>;
    fn uninstall_pack(&self, pack_id: &str) -> anyhow::Result<()>;
    fn refresh_registry(&self) -> anyhow::Result<usize>;
    fn is_offline_mode(&self) -> bool;
}
