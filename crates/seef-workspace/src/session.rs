use std::path::{Path, PathBuf};
use std::sync::Mutex;

use seef_api::{SessionStore, WorkspaceSessionState, platform};

const MAX_RECENT_WORKSPACES: usize = 20;

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn canonical_key_string(root: &Path) -> String {
    let resolved = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let raw = resolved.to_string_lossy();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
}

fn write_atomic_json(path: &Path, json: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("session"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    std::fs::write(&tmp_path, json)?;
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

/// Disk-backed `SessionStore` storing per-workspace layout sessions and recent history.
pub struct DiskSessionStore {
    base_dir: PathBuf,
    io_lock: Mutex<()>,
}

impl DiskSessionStore {
    pub fn new() -> Self {
        let base_dir = platform::data_local_dir()
            .unwrap_or_else(|| std::env::temp_dir().join("seef"));
        Self::with_base_dir(base_dir)
    }

    pub fn with_base_dir(base_dir: PathBuf) -> Self {
        Self {
            base_dir,
            io_lock: Mutex::new(()),
        }
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    fn session_path(&self, root: &Path) -> PathBuf {
        let key = canonical_key_string(root);
        let hash = fnv1a_64(key.as_bytes());
        self.base_dir.join("sessions").join(format!("{hash:016x}.json"))
    }

    fn recent_path(&self) -> PathBuf {
        self.base_dir.join("recent_workspaces.json")
    }
}

impl Default for DiskSessionStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionStore for DiskSessionStore {
    fn load_session(&self, root: &Path) -> WorkspaceSessionState {
        let _guard = self.io_lock.lock().expect("session store lock poisoned");
        let path = self.session_path(root);
        let Ok(raw) = std::fs::read_to_string(path) else {
            return WorkspaceSessionState::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    fn save_session(&self, root: &Path, state: &WorkspaceSessionState) -> anyhow::Result<()> {
        let _guard = self.io_lock.lock().expect("session store lock poisoned");
        let path = self.session_path(root);
        let json = serde_json::to_string_pretty(state)?;
        write_atomic_json(&path, &json)
    }

    fn recent_workspaces(&self) -> Vec<PathBuf> {
        let _guard = self.io_lock.lock().expect("session store lock poisoned");
        let path = self.recent_path();
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Vec::new();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    fn record_recent_workspace(&self, root: &Path) -> anyhow::Result<()> {
        let _guard = self.io_lock.lock().expect("session store lock poisoned");
        let path = self.recent_path();
        let mut recent: Vec<PathBuf> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

        let target_key = canonical_key_string(root);
        recent.retain(|existing| canonical_key_string(existing) != target_key);
        recent.insert(0, root.to_path_buf());
        recent.truncate(MAX_RECENT_WORKSPACES);

        let json = serde_json::to_string_pretty(&recent)?;
        write_atomic_json(&path, &json)
    }
}
