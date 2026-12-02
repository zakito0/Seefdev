use std::path::{Path, PathBuf};
use std::process::Stdio;

use seef_api::platform;
use tokio::process::{Child, Command};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspServerSpec {
    pub language_id: String,
    pub program: String,
    pub args: Vec<String>,
}

pub fn default_server_spec_for_path(path: &Path) -> Option<LspServerSpec> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "rs" => Some(LspServerSpec {
            language_id: "rust".to_string(),
            program: "rust-analyzer".to_string(),
            args: Vec::new(),
        }),
        "ts" | "tsx" | "js" | "jsx" => Some(LspServerSpec {
            language_id: "typescript".to_string(),
            program: "typescript-language-server".to_string(),
            args: vec!["--stdio".to_string()],
        }),
        "py" => Some(LspServerSpec {
            language_id: "python".to_string(),
            program: "pyright-langserver".to_string(),
            args: vec!["--stdio".to_string()],
        }),
        "c" | "h" | "cpp" | "hpp" => Some(LspServerSpec {
            language_id: "c".to_string(),
            program: "clangd".to_string(),
            args: Vec::new(),
        }),
        _ => None,
    }
}

pub fn resolve_server_executable(program: &str) -> Option<PathBuf> {
    platform::find_executable(program)
}

pub fn build_silent_lsp_command(executable: &Path, args: &[String]) -> Command {
    let mut cmd = Command::new(executable);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(platform::WINDOWS_CREATE_NO_WINDOW);
    }
    cmd
}

pub fn spawn_silent_lsp_process(spec: &LspServerSpec) -> anyhow::Result<Child> {
    let exe = resolve_server_executable(&spec.program)
        .ok_or_else(|| anyhow::anyhow!("LSP executable not found on PATH: {}", spec.program))?;
    let mut cmd = build_silent_lsp_command(&exe, &spec.args);
    let child = cmd.spawn()?;
    Ok(child)
}
