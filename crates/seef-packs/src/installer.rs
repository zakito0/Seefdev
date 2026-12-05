use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, bail};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

pub const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_EXTRACTED_BYTES: u64 = 512 * 1024 * 1024;
const REQUEST_TIMEOUT_SECS: u64 = 30;
const S_IFMT: u32 = 0o170_000;
const S_IFLNK: u32 = 0o120_000;

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(1);

pub trait HttpFetcher: Send + Sync {
    fn get_bytes(&self, url: &str) -> anyhow::Result<Vec<u8>>;
}

#[derive(Debug, Clone)]
pub struct UreqFetcher {
    agent: ureq::Agent,
}

impl UreqFetcher {
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(REQUEST_TIMEOUT_SECS)))
            .build();
        Self {
            agent: config.into(),
        }
    }
}

impl Default for UreqFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpFetcher for UreqFetcher {
    fn get_bytes(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        if !url.starts_with("https://") {
            bail!("refusing non-HTTPS URL '{}': only https:// is permitted", url);
        }

        let mut response = self
            .agent
            .get(url)
            .call()
            .with_context(|| format!("HTTPS GET failed for '{url}'"))?;

        let mut limited = response
            .body_mut()
            .as_reader()
            .take(MAX_DOWNLOAD_BYTES + 1);
        let mut bytes = Vec::new();
        limited
            .read_to_end(&mut bytes)
            .with_context(|| format!("failed reading response body from '{url}'"))?;

        if bytes.len() as u64 > MAX_DOWNLOAD_BYTES {
            bail!(
                "download from '{}' exceeded max payload size ({} bytes)",
                url,
                MAX_DOWNLOAD_BYTES
            );
        }

        Ok(bytes)
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub fn download_verified(
    fetcher: &dyn HttpFetcher,
    url: &str,
    expected_sha256: Option<&str>,
) -> anyhow::Result<Vec<u8>> {
    if !url.starts_with("https://") {
        bail!("refusing non-HTTPS URL '{}': only https:// is permitted", url);
    }

    let expected_norm = if let Some(raw) = expected_sha256 {
        let norm = raw.trim().to_ascii_lowercase();
        if norm.len() != 64 || !norm.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("invalid expected SHA-256 hex digest");
        }
        Some(norm)
    } else {
        None
    };

    let bytes = fetcher.get_bytes(url)?;

    if let Some(expected) = expected_norm {
        let actual = sha256_hex(&bytes);
        if actual != expected {
            bail!(
                "SHA-256 mismatch for '{}': expected {}, got {}",
                url,
                expected,
                actual
            );
        }
    }

    Ok(bytes)
}

fn validate_archive_rel_path(raw: &str, is_dir: bool) -> anyhow::Result<Option<PathBuf>> {
    if raw.is_empty() || raw.contains('\0') {
        bail!("unsafe empty or null-byte archive entry path");
    }

    if raw.starts_with('/') || raw.starts_with('\\') {
        bail!("unsafe absolute archive entry path '{}'", raw);
    }

    let mut clean = PathBuf::new();
    let segments: Vec<&str> = raw.split(['/', '\\']).collect();

    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty() {
            continue;
        }
        if *seg == "." {
            continue;
        }
        if *seg == ".." {
            bail!("unsafe path traversal '..' in archive entry '{}'", raw);
        }
        if idx == 0 && seg.contains(':') {
            bail!("unsafe drive prefix in archive entry '{}'", raw);
        }

        let mut comps = Path::new(seg).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(os)), None) => clean.push(os),
            _ => bail!("unsafe archive entry path component in '{}'", raw),
        }
    }

    if clean.as_os_str().is_empty() {
        if is_dir {
            return Ok(None);
        }
        bail!("unsafe empty archive file path '{}'", raw);
    }

    Ok(Some(clean))
}

fn unique_sibling_path(target: &Path, tag: &str) -> anyhow::Result<PathBuf> {
    let parent = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .context("target path must have a valid file/directory name")?;
    let seq = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    Ok(parent.join(format!(".{}.{}.{}.{}", tag, name, std::process::id(), seq)))
}

struct StagingDirGuard {
    path: Option<PathBuf>,
}

impl StagingDirGuard {
    fn new(path: PathBuf) -> anyhow::Result<Self> {
        if path.exists() {
            let _ = std::fs::remove_dir_all(&path);
        }
        std::fs::create_dir_all(&path)
            .with_context(|| format!("failed to create staging dir {}", path.display()))?;
        Ok(Self { path: Some(path) })
    }

    fn path(&self) -> &Path {
        self.path.as_deref().expect("staging dir already consumed")
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.path.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(file) = self.path.take() {
            let _ = std::fs::remove_file(file);
        }
    }
}

pub(crate) fn atomic_swap_dir(staging_dir: &Path, dest_dir: &Path) -> anyhow::Result<()> {
    if let Some(parent) = dest_dir.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create parent dir {}", parent.display()))?;
    }

    let had_existing = dest_dir.exists();
    if had_existing {
        let backup_dir = unique_sibling_path(dest_dir, "backup")?;
        if backup_dir.exists() {
            let _ = std::fs::remove_dir_all(&backup_dir);
        }
        std::fs::rename(dest_dir, &backup_dir).with_context(|| {
            format!(
                "failed to move existing {} to backup {}",
                dest_dir.display(),
                backup_dir.display()
            )
        })?;

        if let Err(err) = std::fs::rename(staging_dir, dest_dir) {
            let _ = std::fs::rename(&backup_dir, dest_dir);
            return Err(err).with_context(|| {
                format!(
                    "failed to swap staged {} into {}",
                    staging_dir.display(),
                    dest_dir.display()
                )
            });
        }

        let _ = std::fs::remove_dir_all(&backup_dir);
    } else {
        std::fs::rename(staging_dir, dest_dir).with_context(|| {
            format!(
                "failed to move staged {} into {}",
                staging_dir.display(),
                dest_dir.display()
            )
        })?;
    }

    Ok(())
}

pub(crate) fn atomic_write_file(dest_file: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    if let Some(parent) = dest_file.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create parent dir {}", parent.display()))?;
    }

    let tmp_file = unique_sibling_path(dest_file, "tmp")?;
    let mut guard = TempFileGuard::new(tmp_file.clone());
    std::fs::write(&tmp_file, bytes)
        .with_context(|| format!("failed to write staged file {}", tmp_file.display()))?;

    let had_existing = dest_file.exists();
    if had_existing {
        let backup_file = unique_sibling_path(dest_file, "bak")?;
        if backup_file.exists() {
            let _ = std::fs::remove_file(&backup_file);
        }
        std::fs::rename(dest_file, &backup_file).with_context(|| {
            format!(
                "failed to back up existing file {} to {}",
                dest_file.display(),
                backup_file.display()
            )
        })?;

        if let Err(err) = std::fs::rename(&tmp_file, dest_file) {
            let _ = std::fs::rename(&backup_file, dest_file);
            return Err(err).with_context(|| {
                format!(
                    "failed to replace file {} from {}",
                    dest_file.display(),
                    tmp_file.display()
                )
            });
        }

        guard.disarm();
        let _ = std::fs::remove_file(&backup_file);
    } else {
        std::fs::rename(&tmp_file, dest_file).with_context(|| {
            format!(
                "failed to move staged file {} to {}",
                tmp_file.display(),
                dest_file.display()
            )
        })?;
        guard.disarm();
    }

    Ok(())
}

pub fn extract_zip_safe(bytes: &[u8], dest_dir: &Path) -> anyhow::Result<()> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).context("failed to open zip archive")?;

    let staging_dir = unique_sibling_path(dest_dir, "staging")?;
    let mut staging_guard = StagingDirGuard::new(staging_dir)?;

    let mut total_bytes: u64 = 0;

    for idx in 0..archive.len() {
        let entry = archive.by_index(idx)?;
        let raw_name_cow = entry.name()?.to_string();
        if entry.is_symlink() || entry.unix_mode().is_some_and(|m| (m & S_IFMT) == S_IFLNK) {
            bail!("unsafe symlink entry '{}' in zip archive", raw_name_cow);
        }

        let is_dir = entry.is_dir();
        let Some(rel_path) = validate_archive_rel_path(&raw_name_cow, is_dir)? else {
            continue;
        };

        let target_path = staging_guard.path().join(&rel_path);
        if is_dir {
            std::fs::create_dir_all(&target_path)?;
            continue;
        }

        let declared_size = entry.size();
        if total_bytes.saturating_add(declared_size) > MAX_EXTRACTED_BYTES {
            bail!(
                "zip archive exceeds maximum extracted byte limit ({} bytes)",
                MAX_EXTRACTED_BYTES
            );
        }

        if let Some(parent) = target_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let remaining = MAX_EXTRACTED_BYTES - total_bytes;
        let mut limited = entry.take(remaining + 1);
        let mut out = File::create(&target_path)
            .with_context(|| format!("failed to create staged file {}", target_path.display()))?;
        let written = std::io::copy(&mut limited, &mut out)
            .with_context(|| format!("failed to extract zip entry '{}'", raw_name_cow))?;
        total_bytes = total_bytes.saturating_add(written);
        if total_bytes > MAX_EXTRACTED_BYTES {
            bail!(
                "zip archive exceeded maximum extracted byte limit ({} bytes)",
                MAX_EXTRACTED_BYTES
            );
        }

        #[cfg(unix)]
        {
            let entry_again = limited.into_inner();
            if let Some(mode) = entry_again.unix_mode() {
                use std::os::unix::fs::PermissionsExt;
                let perm = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
                let _ = std::fs::set_permissions(&target_path, std::fs::Permissions::from_mode(perm));
            }
        }
    }

    let staged = staging_guard.path().to_path_buf();
    atomic_swap_dir(&staged, dest_dir)?;
    staging_guard.disarm();
    Ok(())
}

pub fn extract_tar_gz_safe(bytes: &[u8], dest_dir: &Path) -> anyhow::Result<()> {
    let gz = GzDecoder::new(Cursor::new(bytes));
    let mut archive = tar::Archive::new(gz);

    let staging_dir = unique_sibling_path(dest_dir, "staging")?;
    let mut staging_guard = StagingDirGuard::new(staging_dir)?;

    let mut total_bytes: u64 = 0;

    for entry_res in archive.entries().context("failed to read tar.gz entries")? {
        let entry = entry_res.context("corrupt tar.gz archive entry")?;
        let entry_type = entry.header().entry_type();

        if entry_type == tar::EntryType::XGlobalHeader || entry_type == tar::EntryType::XHeader {
            continue;
        }
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
            bail!("unsafe link entry '{}' in tar.gz archive", name);
        }
        if !entry_type.is_file() && !entry_type.is_dir() {
            let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
            bail!("unsupported special entry '{}' in tar.gz archive", name);
        }

        let path_bytes = entry.path_bytes();
        let raw_name = std::str::from_utf8(&path_bytes)
            .context("tar.gz archive entry path is not valid UTF-8")?
            .to_string();
        let is_dir = entry_type.is_dir();

        let Some(rel_path) = validate_archive_rel_path(&raw_name, is_dir)? else {
            continue;
        };

        let target_path = staging_guard.path().join(&rel_path);
        if is_dir {
            std::fs::create_dir_all(&target_path)?;
            continue;
        }

        let declared_size = entry.size();
        if total_bytes.saturating_add(declared_size) > MAX_EXTRACTED_BYTES {
            bail!(
                "tar.gz archive exceeds maximum extracted byte limit ({} bytes)",
                MAX_EXTRACTED_BYTES
            );
        }

        if let Some(parent) = target_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        #[cfg(unix)]
        let mode = entry.header().mode().ok();

        let remaining = MAX_EXTRACTED_BYTES - total_bytes;
        let mut limited = entry.take(remaining + 1);
        let mut out = File::create(&target_path)
            .with_context(|| format!("failed to create staged file {}", target_path.display()))?;
        let written = std::io::copy(&mut limited, &mut out)
            .with_context(|| format!("failed to extract tar.gz entry '{}'", raw_name))?;
        total_bytes = total_bytes.saturating_add(written);
        if total_bytes > MAX_EXTRACTED_BYTES {
            bail!(
                "tar.gz archive exceeded maximum extracted byte limit ({} bytes)",
                MAX_EXTRACTED_BYTES
            );
        }

        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            let perm = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
            let _ = std::fs::set_permissions(&target_path, std::fs::Permissions::from_mode(perm));
        }
    }

    let staged = staging_guard.path().to_path_buf();
    atomic_swap_dir(&staged, dest_dir)?;
    staging_guard.disarm();
    Ok(())
}

pub fn extract_gz_file_safe(bytes: &[u8], dest_file: &Path) -> anyhow::Result<()> {
    let gz = GzDecoder::new(Cursor::new(bytes));
    let mut limited = gz.take(MAX_EXTRACTED_BYTES + 1);
    let mut decompressed = Vec::new();
    limited
        .read_to_end(&mut decompressed)
        .context("failed to decompress .gz payload")?;

    if decompressed.len() as u64 > MAX_EXTRACTED_BYTES {
        bail!(
            ".gz payload exceeds maximum extracted byte limit ({} bytes)",
            MAX_EXTRACTED_BYTES
        );
    }

    atomic_write_file(dest_file, &decompressed)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dest_file, std::fs::Permissions::from_mode(0o755));
    }

    Ok(())
}

pub(crate) fn install_mason_binary_to_dir(
    pkg_dir: &Path,
    bin_hint: Option<&str>,
    command: &str,
    mason_bin_dir: &Path,
) -> anyhow::Result<PathBuf> {
    let source_bin = find_extracted_binary(pkg_dir, bin_hint, command).with_context(|| {
        format!(
            "extracted Mason package in '{}' did not contain executable for '{}'",
            pkg_dir.display(),
            command
        )
    })?;

    let target_filename = target_bin_filename(command, &source_bin);
    let dest_bin = mason_bin_dir.join(target_filename);
    let bytes = std::fs::read(&source_bin)
        .with_context(|| format!("failed to read extracted binary {}", source_bin.display()))?;
    atomic_write_file(&dest_bin, &bytes)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dest_bin, std::fs::Permissions::from_mode(0o755))
            .with_context(|| format!("failed to chmod 0o755 {}", dest_bin.display()))?;
    }

    Ok(dest_bin)
}

fn target_bin_filename(command: &str, source_bin: &Path) -> String {
    let base = Path::new(command)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(command);

    #[cfg(windows)]
    {
        let lower = base.to_ascii_lowercase();
        if lower.ends_with(".exe")
            || lower.ends_with(".cmd")
            || lower.ends_with(".bat")
            || lower.ends_with(".com")
        {
            return base.to_string();
        }
        if let Some(ext) = source_bin.extension().and_then(|e| e.to_str()) {
            let ext_lower = ext.to_ascii_lowercase();
            if matches!(ext_lower.as_str(), "exe" | "cmd" | "bat" | "com") {
                return format!("{base}.{ext_lower}");
            }
        }
        format!("{base}.exe")
    }
    #[cfg(not(windows))]
    {
        let _ = source_bin;
        base.to_string()
    }
}

fn find_extracted_binary(pkg_dir: &Path, bin_hint: Option<&str>, command: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(hint) = bin_hint {
        let hint_rel = hint.trim_start_matches("./");
        let direct = pkg_dir.join(hint_rel);
        if direct.is_file() {
            return Some(direct);
        }
        if let Some(file_name) = Path::new(hint_rel).file_name().and_then(|n| n.to_str()) {
            candidates.push(file_name.to_string());
            #[cfg(windows)]
            if !file_name.to_ascii_lowercase().ends_with(".exe") {
                candidates.push(format!("{file_name}.exe"));
            }
        }
    }

    let cmd_name = Path::new(command)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(command);
    candidates.push(cmd_name.to_string());
    #[cfg(windows)]
    if !cmd_name.to_ascii_lowercase().ends_with(".exe") {
        candidates.push(format!("{cmd_name}.exe"));
    }

    for candidate in &candidates {
        let direct = pkg_dir.join(candidate);
        if direct.is_file() {
            return Some(direct);
        }
    }

    find_file_recursive(pkg_dir, &candidates, 4)
}

fn find_file_recursive(dir: &Path, candidates: &[String], depth: usize) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && candidates.iter().any(|c| {
                    #[cfg(windows)]
                    {
                        name.eq_ignore_ascii_case(c)
                    }
                    #[cfg(not(windows))]
                    {
                        name == c
                    }
                })
            {
                return Some(path);
            }
        } else if path.is_dir() {
            subdirs.push(path);
        }
    }
    for sub in subdirs {
        if let Some(found) = find_file_recursive(&sub, candidates, depth - 1) {
            return Some(found);
        }
    }
    None
}
