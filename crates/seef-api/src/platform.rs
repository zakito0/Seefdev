use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use directories::ProjectDirs;

use crate::LineEnding;

pub const WINDOWS_CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn project_dirs() -> Option<ProjectDirs> {
    ProjectDirs::from("dev", "seef", "seef")
}

pub fn config_dir() -> Option<PathBuf> {
    project_dirs().map(|dirs| dirs.config_dir().to_path_buf())
}

pub fn config_file() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("config.toml"))
}

pub fn cache_dir() -> Option<PathBuf> {
    project_dirs().map(|dirs| dirs.cache_dir().to_path_buf())
}

pub fn data_local_dir() -> Option<PathBuf> {
    project_dirs().map(|dirs| dirs.data_local_dir().to_path_buf())
}

pub const fn default_line_ending() -> LineEnding {
    #[cfg(windows)]
    {
        LineEnding::CrLf
    }
    #[cfg(not(windows))]
    {
        LineEnding::Lf
    }
}

pub fn configure_silent_command(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(WINDOWS_CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_file()
        && std::fs::metadata(path)
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

#[cfg(windows)]
fn candidate_names(name: &str) -> Vec<String> {
    let mut exts: Vec<String> = vec![
        ".exe".to_string(),
        ".cmd".to_string(),
        ".bat".to_string(),
        ".com".to_string(),
    ];
    if let Ok(pathext) = std::env::var("PATHEXT") {
        for ext in pathext.split(';').filter(|s| !s.is_empty()) {
            let normalized = if ext.starts_with('.') {
                ext.to_ascii_lowercase()
            } else {
                format!(".{}", ext.to_ascii_lowercase())
            };
            if !exts.contains(&normalized) {
                exts.push(normalized);
            }
        }
    }

    let lower = name.to_ascii_lowercase();
    let has_known_ext = exts.iter().any(|ext| lower.ends_with(ext));
    if has_known_ext {
        return vec![name.to_string()];
    }

    let mut candidates = vec![name.to_string()];
    for ext in exts {
        candidates.push(format!("{name}{ext}"));
    }
    candidates
}

#[cfg(not(windows))]
fn candidate_names(name: &str) -> Vec<String> {
    vec![name.to_string()]
}

pub fn find_executable(name: &str) -> Option<PathBuf> {
    find_executable_in_paths(name, std::env::var_os("PATH").as_deref())
}

pub fn find_executable_in_paths(name: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }

    let direct = Path::new(name);
    if direct.components().count() > 1 || direct.is_absolute() {
        for candidate_name in candidate_names(name) {
            let candidate = PathBuf::from(&candidate_name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
        return None;
    }

    let path_os = path_var?;
    let candidates = candidate_names(name);
    for dir in std::env::split_paths(path_os) {
        for candidate_name in &candidates {
            let candidate = dir.join(candidate_name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}
