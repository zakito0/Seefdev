use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::Path;

use anyhow::{Context, bail};
use serde::{Deserialize, Deserializer, Serialize};

const MAX_REGISTRY_JSON_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MasonTargetPlatform {
    WinX64,
    WinArm64,
    LinuxX64,
    LinuxArm64,
    DarwinX64,
    DarwinArm64,
}

impl MasonTargetPlatform {
    pub fn current() -> Option<Self> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("windows", "x86_64") => Some(Self::WinX64),
            ("windows", "aarch64") => Some(Self::WinArm64),
            ("linux", "x86_64") => Some(Self::LinuxX64),
            ("linux", "aarch64") => Some(Self::LinuxArm64),
            ("macos", "x86_64") => Some(Self::DarwinX64),
            ("macos", "aarch64") => Some(Self::DarwinArm64),
            _ => None,
        }
    }

    pub fn mason_target_names(&self) -> &'static [&'static str] {
        match self {
            Self::WinX64 => &["win_x64"],
            Self::WinArm64 => &["win_arm64"],
            Self::LinuxX64 => &["linux_x64", "linux_x64_gnu", "linux_x64_musl"],
            Self::LinuxArm64 => &["linux_arm64", "linux_arm64_gnu", "linux_arm64_musl"],
            Self::DarwinX64 => &["darwin_x64"],
            Self::DarwinArm64 => &["darwin_arm64"],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T> OneOrMany<T> {
    pub fn as_slice(&self) -> &[T] {
        match self {
            Self::One(item) => std::slice::from_ref(item),
            Self::Many(items) => items.as_slice(),
        }
    }

    pub fn first(&self) -> Option<&T> {
        self.as_slice().first()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BinSpec {
    Single(String),
    Map(HashMap<String, String>),
}

impl BinSpec {
    pub fn resolve(&self, preferred_name: Option<&str>) -> Option<&str> {
        match self {
            Self::Single(s) => Some(s.as_str()),
            Self::Map(map) => {
                if let Some(name) = preferred_name
                    && let Some(val) = map.get(name)
                {
                    return Some(val.as_str());
                }
                map.iter()
                    .min_by(|a, b| a.0.cmp(b.0))
                    .map(|(_, v)| v.as_str())
            }
        }
    }
}

fn deserialize_asset_vec<'de, D>(deserializer: D) -> Result<Vec<MasonAssetSpec>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<OneOrMany<MasonAssetSpec>>::deserialize(deserializer)?;
    Ok(match opt {
        None => Vec::new(),
        Some(OneOrMany::One(item)) => vec![item],
        Some(OneOrMany::Many(items)) => items,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MasonAssetSpec {
    #[serde(default)]
    pub target: Option<OneOrMany<String>>,
    #[serde(default)]
    pub file: Option<OneOrMany<String>>,
    #[serde(default)]
    pub bin: Option<BinSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MasonSourceSpec {
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_asset_vec")]
    pub asset: Vec<MasonAssetSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasonPackageSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub licenses: Vec<String>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    pub source: MasonSourceSpec,
    #[serde(default)]
    pub bin: Option<BinSpec>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MasonRegistryIndex {
    packages: HashMap<String, MasonPackageSpec>,
}

impl MasonRegistryIndex {
    pub fn from_packages(packages: Vec<MasonPackageSpec>) -> Self {
        let mut map = HashMap::with_capacity(packages.len());
        for pkg in packages {
            map.insert(pkg.name.clone(), pkg);
        }
        Self { packages: map }
    }

    pub fn get(&self, name: &str) -> Option<&MasonPackageSpec> {
        self.packages.get(name)
    }

    pub fn len(&self) -> usize {
        self.packages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &MasonPackageSpec)> {
        self.packages.iter()
    }

    pub fn save_cache(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create cache dir {}", parent.display()))?;
        }

        let mut list: Vec<&MasonPackageSpec> = self.packages.values().collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        let json =
            serde_json::to_vec(&list).context("failed to serialize Mason registry cache")?;

        let tmp_path = path.with_extension(format!("json.tmp.{}", std::process::id()));
        let backup_path = path.with_extension(format!("json.bak.{}", std::process::id()));

        std::fs::write(&tmp_path, &json)
            .with_context(|| format!("failed to write cache temp file {}", tmp_path.display()))?;

        let had_existing = path.exists();
        if had_existing {
            if backup_path.exists() {
                let _ = std::fs::remove_file(&backup_path);
            }
            if let Err(err) = std::fs::rename(path, &backup_path) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(err)
                    .with_context(|| format!("failed to back up cache {}", path.display()));
            }
        }

        if let Err(err) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            if had_existing {
                let _ = std::fs::rename(&backup_path, path);
            }
            return Err(err).with_context(|| format!("failed to place cache {}", path.display()));
        }

        if had_existing {
            let _ = std::fs::remove_file(&backup_path);
        }

        Ok(())
    }

    pub fn load_cache(path: &Path) -> anyhow::Result<Self> {
        let bytes = std::fs::read(path)
            .with_context(|| format!("failed to read Mason registry cache {}", path.display()))?;

        if let Ok(list) = serde_json::from_slice::<Vec<MasonPackageSpec>>(&bytes) {
            return Ok(Self::from_packages(list));
        }

        serde_json::from_slice::<Self>(&bytes)
            .with_context(|| format!("failed to parse Mason registry cache {}", path.display()))
    }
}

pub fn parse_registry_zip_bytes(bytes: &[u8]) -> anyhow::Result<MasonRegistryIndex> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).context("failed to open registry.json.zip")?;

    let mut entry_idx = None;
    for i in 0..archive.len() {
        let file = archive.by_index(i)?;
        let raw_name = file.name()?;
        let name = raw_name.trim_start_matches("./");
        if name == "registry.json" {
            entry_idx = Some(i);
            break;
        }
        if entry_idx.is_none() && name.ends_with("/registry.json") {
            entry_idx = Some(i);
        }
    }

    let idx = entry_idx.context("registry.json not found in registry zip archive")?;
    let entry = archive.by_index(idx)?;
    if entry.size() > MAX_REGISTRY_JSON_BYTES {
        bail!(
            "registry.json exceeds max allowed size ({} bytes)",
            entry.size()
        );
    }

    let mut limited = entry.take(MAX_REGISTRY_JSON_BYTES + 1);
    let mut json_bytes = Vec::new();
    limited
        .read_to_end(&mut json_bytes)
        .context("failed to read registry.json from zip archive")?;
    if json_bytes.len() as u64 > MAX_REGISTRY_JSON_BYTES {
        bail!("registry.json decompressed payload exceeds max allowed size");
    }

    let packages: Vec<MasonPackageSpec> =
        serde_json::from_slice(&json_bytes).context("failed to parse registry.json")?;
    Ok(MasonRegistryIndex::from_packages(packages))
}

fn parse_github_purl(purl: &str) -> Option<(&str, &str)> {
    let rest = purl.strip_prefix("pkg:github/")?;
    let without_query = rest.split(['?', '#']).next()?;
    let (repo_path, version) = without_query.split_once('@')?;
    let mut parts = repo_path.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() || version.is_empty() {
        return None;
    }
    Some((repo_path, version))
}

fn apply_version_template(template: &str, version: &str) -> String {
    let stripped_v = version.strip_prefix('v').unwrap_or(version);
    template
        .replace("{{version | strip_prefix \"v\"}}", stripped_v)
        .replace("{{ version | strip_prefix \"v\" }}", stripped_v)
        .replace("{{version | strip_prefix 'v'}}", stripped_v)
        .replace("{{ version | strip_prefix 'v' }}", stripped_v)
        .replace("{{version}}", version)
        .replace("{{ version }}", version)
}

pub fn resolve_github_asset_url(
    spec: &MasonPackageSpec,
    platform: MasonTargetPlatform,
) -> Option<(String, Option<String>)> {
    let (repo_path, version) = parse_github_purl(&spec.source.id)?;
    let target_names = platform.mason_target_names();

    let matched_asset = target_names.iter().find_map(|wanted| {
        spec.source.asset.iter().find(|asset| {
            asset
                .target
                .as_ref()
                .is_some_and(|targets| targets.as_slice().iter().any(|t| t == wanted))
        })
    })?;

    let raw_file = matched_asset.file.as_ref()?.first()?;
    let resolved_file = apply_version_template(raw_file, version);
    let url = format!("https://github.com/{repo_path}/releases/download/{version}/{resolved_file}");

    let resolved_bin = matched_asset
        .bin
        .as_ref()
        .and_then(|b| b.resolve(Some(&spec.name)))
        .or_else(|| {
            spec.bin
                .as_ref()
                .and_then(|b| b.resolve(Some(&spec.name)))
        })
        .map(|b| apply_version_template(b, version));

    Some((url, resolved_bin))
}
