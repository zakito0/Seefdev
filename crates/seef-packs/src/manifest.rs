use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use seef_api::LanguagePackManifest;

pub fn validate_pack_id(id: &str) -> anyhow::Result<()> {
    if id.is_empty() {
        bail!("language pack id must not be empty");
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        bail!(
            "invalid language pack id '{}': must contain only lowercase ASCII letters, digits, '_' or '-'",
            id
        );
    }
    Ok(())
}

pub fn normalize_extensions(extensions: &[String]) -> anyhow::Result<Vec<String>> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();

    for raw in extensions {
        let trimmed = raw.trim().trim_start_matches('.').to_ascii_lowercase();
        if trimmed.is_empty() {
            bail!("language pack contains an empty file extension");
        }
        if seen.insert(trimmed.clone()) {
            normalized.push(trimmed);
        }
    }

    if normalized.is_empty() {
        bail!("language pack must declare at least one file extension");
    }

    Ok(normalized)
}

pub fn parse_manifest_toml(input: &str) -> anyhow::Result<LanguagePackManifest> {
    let mut manifest: LanguagePackManifest =
        toml::from_str(input).context("failed to parse language.toml")?;

    validate_pack_id(&manifest.language.id)?;
    if manifest.language.name.trim().is_empty() {
        bail!("language pack name must not be empty");
    }
    manifest.language.extensions = normalize_extensions(&manifest.language.extensions)?;

    if let Some(lsp) = &manifest.lsp
        && lsp.command.trim().is_empty()
    {
        bail!("language pack lsp.command must not be empty");
    }

    Ok(manifest)
}

pub fn serialize_manifest_toml(manifest: &LanguagePackManifest) -> anyhow::Result<String> {
    validate_pack_id(&manifest.language.id)?;
    if manifest.language.name.trim().is_empty() {
        bail!("language pack name must not be empty");
    }
    let _ = normalize_extensions(&manifest.language.extensions)?;

    toml::to_string_pretty(manifest).context("failed to serialize language.toml")
}

pub fn load_manifests_from_dir(dir: &Path) -> anyhow::Result<Vec<(PathBuf, LanguagePackManifest)>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }

    let mut manifests = Vec::new();
    let entries = std::fs::read_dir(dir)
        .with_context(|| format!("failed to read language packs dir {}", dir.display()))?;

    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                tracing::warn!(dir = %dir.display(), error = %err, "Failed to read pack directory entry");
                continue;
            }
        };

        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        let manifest_path = path.join("language.toml");
        if !manifest_path.is_file() {
            continue;
        }

        match std::fs::read_to_string(&manifest_path)
            .with_context(|| format!("failed to read {}", manifest_path.display()))
            .and_then(|content| parse_manifest_toml(&content))
        {
            Ok(manifest) => manifests.push((manifest_path, manifest)),
            Err(err) => {
                tracing::warn!(
                    path = %manifest_path.display(),
                    error = %err,
                    "Skipping invalid language pack manifest"
                );
            }
        }
    }

    manifests.sort_by(|a, b| a.1.language.id.cmp(&b.1.language.id));
    Ok(manifests)
}

pub fn save_manifest_to_dir(
    dir: &Path,
    manifest: &LanguagePackManifest,
) -> anyhow::Result<PathBuf> {
    validate_pack_id(&manifest.language.id)?;
    let content = serialize_manifest_toml(manifest)?;

    let pack_dir = dir.join(&manifest.language.id);
    std::fs::create_dir_all(&pack_dir)
        .with_context(|| format!("failed to create pack dir {}", pack_dir.display()))?;

    let target_path = pack_dir.join("language.toml");
    let tmp_path = pack_dir.join(format!(".language.toml.tmp.{}", std::process::id()));
    let backup_path = pack_dir.join(format!(".language.toml.bak.{}", std::process::id()));

    std::fs::write(&tmp_path, content.as_bytes())
        .with_context(|| format!("failed to write temp manifest {}", tmp_path.display()))?;

    let had_existing = target_path.exists();
    if had_existing {
        if backup_path.exists() {
            let _ = std::fs::remove_file(&backup_path);
        }
        if let Err(err) = std::fs::rename(&target_path, &backup_path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err).with_context(|| {
                format!(
                    "failed to back up existing manifest {}",
                    target_path.display()
                )
            });
        }
    }

    if let Err(err) = std::fs::rename(&tmp_path, &target_path) {
        let _ = std::fs::remove_file(&tmp_path);
        if had_existing {
            let _ = std::fs::rename(&backup_path, &target_path);
        }
        return Err(err)
            .with_context(|| format!("failed to place manifest {}", target_path.display()));
    }

    if had_existing {
        let _ = std::fs::remove_file(&backup_path);
    }

    Ok(target_path)
}
