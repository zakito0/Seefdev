use std::path::{Path, PathBuf};

use seef_api::{Config, Theme, platform};

pub fn default_config_path() -> Option<PathBuf> {
    platform::config_file()
}

pub fn default_themes_dir() -> Option<PathBuf> {
    platform::config_dir().map(|dir| dir.join("themes"))
}

pub fn load_config_from_path(path: &Path) -> anyhow::Result<Config> {
    if !path.exists() {
        return Ok(Config::default());
    }
    let raw = std::fs::read_to_string(path)?;
    if path.extension().and_then(|e| e.to_str()) == Some("json") {
        Ok(serde_json::from_str(&raw)?)
    } else {
        Ok(toml::from_str(&raw)?)
    }
}

pub async fn load_config_async(path: &Path) -> anyhow::Result<Config> {
    if !tokio::fs::try_exists(path).await.unwrap_or(false) {
        return Ok(Config::default());
    }
    let raw = tokio::fs::read_to_string(path).await?;
    if path.extension().and_then(|e| e.to_str()) == Some("json") {
        Ok(serde_json::from_str(&raw)?)
    } else {
        Ok(toml::from_str(&raw)?)
    }
}

pub async fn save_config_async(path: &Path, config: &Config) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let content = toml::to_string_pretty(config)?;
    tokio::fs::write(path, content).await?;
    Ok(())
}

pub fn save_config_to_path(path: &Path, config: &Config) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let content = if path.extension().and_then(|e| e.to_str()) == Some("json") {
        serde_json::to_string_pretty(config)?
    } else {
        toml::to_string_pretty(config)?
    };
    std::fs::write(path, content)?;
    Ok(())
}

pub fn load_theme_from_path(path: &Path) -> anyhow::Result<Theme> {
    let raw = std::fs::read_to_string(path)?;
    if path.extension().and_then(|e| e.to_str()) == Some("json") {
        Ok(serde_json::from_str(&raw)?)
    } else {
        Ok(toml::from_str(&raw)?)
    }
}

pub fn resolve_theme_by_name(name: &str, themes_dir: Option<&Path>) -> Theme {
    if let Some(dir) = themes_dir {
        let toml_path = dir.join(format!("{name}.toml"));
        if let Ok(theme) = load_theme_from_path(&toml_path) {
            return theme;
        }
        let json_path = dir.join(format!("{name}.json"));
        if let Ok(theme) = load_theme_from_path(&json_path) {
            return theme;
        }
    }
    match name {
        "seef-light" => Theme::seef_light(),
        _ => Theme::default(),
    }
}
