use std::path::{Component, Path, PathBuf};
use std::process::Command;

use seef_api::platform;

fn normalize_relative_components(rel_path: &Path) -> anyhow::Result<PathBuf> {
    let trimmed = rel_path.to_string_lossy().trim().to_string();
    let clean_rel = PathBuf::from(&trimmed);
    anyhow::ensure!(
        !clean_rel.is_absolute(),
        "path must be relative to the workspace root"
    );

    let mut normalized = PathBuf::new();
    for component in clean_rel.components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                anyhow::bail!("path traversal outside workspace root is not allowed");
            }
        }
    }
    Ok(normalized)
}

fn ensure_within_canonical_root(root: &Path, candidate: &Path) -> anyhow::Result<()> {
    let Ok(canon_root) = std::fs::canonicalize(root) else {
        return Ok(());
    };

    let mut probe = candidate.to_path_buf();
    loop {
        if probe.symlink_metadata().is_ok() {
            let canon_probe = std::fs::canonicalize(&probe).map_err(|err| {
                anyhow::anyhow!(
                    "cannot safely resolve path inside workspace root ({}): {err}",
                    probe.display()
                )
            })?;
            anyhow::ensure!(
                canon_probe.starts_with(&canon_root),
                "path escapes workspace root via symlink or canonicalization"
            );
            return Ok(());
        }
        if !probe.pop() {
            break;
        }
    }

    anyhow::bail!("path traversal outside workspace root is not allowed")
}

/// Resolves a non-root relative path safely inside `root`, rejecting `..`,
/// absolute/prefixed paths, and symlink escapes outside `root`.
pub fn resolve_safe_workspace_path(root: &Path, rel_path: &Path) -> anyhow::Result<PathBuf> {
    let trimmed = rel_path.to_string_lossy();
    anyhow::ensure!(!trimmed.trim().is_empty(), "path cannot be empty");
    let normalized = normalize_relative_components(rel_path)?;
    anyhow::ensure!(
        !normalized.as_os_str().is_empty(),
        "path cannot resolve to the workspace root"
    );
    let candidate = root.join(normalized);
    ensure_within_canonical_root(root, &candidate)?;
    Ok(candidate)
}

/// Resolves a relative directory path inside `root`, allowing `""` or `"."`
/// to refer to `root` itself while rejecting escapes outside `root`.
pub fn resolve_safe_workspace_dir(root: &Path, rel_dir: &Path) -> anyhow::Result<PathBuf> {
    let normalized = normalize_relative_components(rel_dir)?;
    let candidate = if normalized.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(normalized)
    };
    ensure_within_canonical_root(root, &candidate)?;
    Ok(candidate)
}

pub fn rename_in_workspace(root: &Path, from_rel: &Path, to_rel: &Path) -> anyhow::Result<PathBuf> {
    let from = resolve_safe_workspace_path(root, from_rel)?;
    let to = resolve_safe_workspace_path(root, to_rel)?;
    anyhow::ensure!(from.exists(), "source does not exist: {}", from_rel.display());
    anyhow::ensure!(!to.exists(), "destination already exists: {}", to_rel.display());
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&from, &to)?;
    Ok(to)
}

fn next_duplicate_path(src: &Path) -> anyhow::Result<PathBuf> {
    let parent = src
        .parent()
        .ok_or_else(|| anyhow::anyhow!("path has no parent directory"))?;
    let is_dir = src.is_dir();

    let (stem, ext) = if is_dir {
        let name = src
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("invalid path"))?
            .to_string_lossy()
            .into_owned();
        (name, None)
    } else {
        let stem = src
            .file_stem()
            .ok_or_else(|| anyhow::anyhow!("invalid file name"))?
            .to_string_lossy()
            .into_owned();
        let ext = src.extension().map(|e| e.to_string_lossy().into_owned());
        (stem, ext)
    };

    for idx in 1..10_000usize {
        let suffix = if idx == 1 {
            " copy".to_string()
        } else {
            format!(" copy {idx}")
        };
        let file_name = match &ext {
            Some(ext) if !ext.is_empty() => format!("{stem}{suffix}.{ext}"),
            _ => format!("{stem}{suffix}"),
        };
        let candidate = parent.join(file_name);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }

    anyhow::bail!("could not allocate unique duplicate name")
}

fn copy_dir_recursive(src: &Path, dst: &Path, depth: usize) -> anyhow::Result<()> {
    anyhow::ensure!(depth <= 64, "directory copy exceeded maximum depth");
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &target, depth + 1)?;
        } else if file_type.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

pub fn duplicate_in_workspace(root: &Path, rel_path: &Path) -> anyhow::Result<PathBuf> {
    let src = resolve_safe_workspace_path(root, rel_path)?;
    anyhow::ensure!(src.exists(), "source does not exist: {}", rel_path.display());
    let dest = next_duplicate_path(&src)?;
    if src.is_dir() {
        copy_dir_recursive(&src, &dest, 0)?;
    } else {
        std::fs::copy(&src, &dest)?;
    }
    Ok(dest)
}

pub fn trash_in_workspace(root: &Path, rel_path: &Path) -> anyhow::Result<()> {
    let full = resolve_safe_workspace_path(root, rel_path)?;
    anyhow::ensure!(full.exists(), "path does not exist: {}", rel_path.display());
    trash::delete(&full).map_err(|err| anyhow::anyhow!("failed to move to trash: {err}"))?;
    Ok(())
}

pub fn move_in_workspace(
    root: &Path,
    from_rel: &Path,
    target_dir_rel: &Path,
) -> anyhow::Result<PathBuf> {
    let from = resolve_safe_workspace_path(root, from_rel)?;
    let target_dir = resolve_safe_workspace_dir(root, target_dir_rel)?;
    anyhow::ensure!(from.exists(), "source does not exist: {}", from_rel.display());
    anyhow::ensure!(
        target_dir.is_dir(),
        "target is not a directory: {}",
        target_dir_rel.display()
    );
    if from.is_dir() && target_dir.starts_with(&from) {
        anyhow::bail!("cannot move a directory into itself");
    }

    let file_name = from
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("invalid source path"))?;
    let dest = target_dir.join(file_name);
    anyhow::ensure!(!dest.exists(), "destination already exists: {}", dest.display());
    std::fs::rename(&from, &dest)?;
    Ok(dest)
}

pub fn reveal_in_os(root: &Path, rel_path: &Path) -> anyhow::Result<()> {
    let full = resolve_safe_workspace_dir(root, rel_path)?;
    anyhow::ensure!(full.exists(), "path does not exist: {}", rel_path.display());

    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("explorer.exe");
        if full == root {
            cmd.arg(&full);
        } else {
            cmd.arg(format!("/select,{}", full.display()));
        }
        platform::configure_silent_command(&mut cmd);
        cmd.spawn()?;
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        cmd.arg("-R").arg(&full);
        platform::configure_silent_command(&mut cmd);
        cmd.spawn()?;
        return Ok(());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if full.is_dir() {
            full.as_path()
        } else {
            full.parent().unwrap_or(root)
        };
        let mut cmd = Command::new("xdg-open");
        cmd.arg(target);
        platform::configure_silent_command(&mut cmd);
        cmd.spawn()?;
        return Ok(());
    }

    #[allow(unreachable_code)]
    Ok(())
}
