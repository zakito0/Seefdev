use std::ffi::OsStr;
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

impl LspServerSpec {
    pub fn new(
        language_id: impl Into<String>,
        program: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        Self {
            language_id: language_id.into(),
            program: program.into(),
            args,
        }
    }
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

pub fn resolve_server_executable_in_env(
    program: &str,
    path_env: Option<&OsStr>,
    extra_dirs: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(found) = platform::find_executable_in_paths(program, path_env) {
        return Some(found);
    }
    if extra_dirs.is_empty() {
        return None;
    }
    let joined = std::env::join_paths(extra_dirs).ok()?;
    platform::find_executable_in_paths(program, Some(joined.as_os_str()))
}

pub fn resolve_server_executable_with_dirs(
    program: &str,
    extra_dirs: &[PathBuf],
) -> Option<PathBuf> {
    resolve_server_executable_in_env(program, std::env::var_os("PATH").as_deref(), extra_dirs)
}

pub fn resolve_server_executable(program: &str) -> Option<PathBuf> {
    resolve_server_executable_with_dirs(program, &[])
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

pub fn spawn_silent_lsp_process_with_dirs(
    spec: &LspServerSpec,
    extra_dirs: &[PathBuf],
) -> anyhow::Result<Child> {
    let exe = resolve_server_executable_with_dirs(&spec.program, extra_dirs)
        .ok_or_else(|| anyhow::anyhow!("LSP executable not found on PATH: {}", spec.program))?;
    let mut cmd = build_silent_lsp_command(&exe, &spec.args);
    let child = cmd.spawn()?;
    Ok(child)
}

pub fn spawn_silent_lsp_process(spec: &LspServerSpec) -> anyhow::Result<Child> {
    spawn_silent_lsp_process_with_dirs(spec, &[])
}
