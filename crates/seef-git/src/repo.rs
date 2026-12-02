use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;
use seef_api::{CoreEvent, EventBus, GitProvider, GitStatusSummary, GutterDiff};

use crate::diff::compute_gutter_diffs;

pub struct GitService {
    start_path: PathBuf,
    resolved_root: Mutex<Option<PathBuf>>,
    event_bus: Arc<dyn EventBus>,
}

impl GitService {
    /// Constructs a lazy `GitService` without touching disk or invoking `gix` at startup.
    pub fn new_lazy(start_path: PathBuf, event_bus: Arc<dyn EventBus>) -> Self {
        Self {
            start_path,
            resolved_root: Mutex::new(None),
            event_bus,
        }
    }

    pub fn discover(start_path: &Path, event_bus: Arc<dyn EventBus>) -> anyhow::Result<Self> {
        let workdir = find_git_workdir(start_path)
            .ok_or_else(|| anyhow::anyhow!("not inside a git repository: {}", start_path.display()))?;
        let _repo = gix::open_opts(&workdir, gix::open::Options::isolated())?;
        Ok(Self {
            start_path: workdir.clone(),
            resolved_root: Mutex::new(Some(workdir)),
            event_bus,
        })
    }

    pub fn open_root(root: PathBuf, event_bus: Arc<dyn EventBus>) -> anyhow::Result<Self> {
        let _repo = gix::open_opts(&root, gix::open::Options::isolated())?;
        Ok(Self {
            start_path: root.clone(),
            resolved_root: Mutex::new(Some(root)),
            event_bus,
        })
    }

    fn resolve_root(&self) -> anyhow::Result<PathBuf> {
        let mut guard = self.resolved_root.lock().expect("git root lock poisoned");
        if let Some(root) = guard.as_ref() {
            return Ok(root.clone());
        }
        let workdir = find_git_workdir(&self.start_path)
            .ok_or_else(|| anyhow::anyhow!("not inside a git repository: {}", self.start_path.display()))?;
        *guard = Some(workdir.clone());
        Ok(workdir)
    }

    pub fn root(&self) -> PathBuf {
        self.resolve_root().unwrap_or_else(|_| self.start_path.clone())
    }

    pub fn notify_status_changed(&self) {
        let root = self.root();
        self.event_bus.publish(CoreEvent::GitStatusChanged { root });
    }

    pub fn compute_gutter_diffs_parallel(
        &self,
        files: &[(PathBuf, String)],
    ) -> Vec<(PathBuf, Vec<GutterDiff>)> {
        files
            .par_iter()
            .map(|(path, text)| {
                let diffs = self.gutter_diffs(path, text).unwrap_or_default();
                (path.clone(), diffs)
            })
            .collect()
    }

    fn head_file_text(&self, file_path: &Path) -> Option<String> {
        let root = self.resolve_root().ok()?;
        let repo = gix::open_opts(&root, gix::open::Options::isolated()).ok()?;
        let head = repo.head().ok()?;
        let commit = head.into_peeled_object().ok()?.into_commit();
        let tree = commit.tree().ok()?;
        let rel = file_path.strip_prefix(&root).ok()?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let entry = tree.lookup_entry_by_path(rel_str).ok()??;
        let obj = entry.object().ok()?;
        String::from_utf8(obj.data.clone()).ok()
    }
}

fn find_git_workdir(start_path: &Path) -> Option<PathBuf> {
    let base = if start_path.is_file() {
        start_path.parent()?
    } else {
        start_path
    };
    let abs = if base.is_absolute() {
        base.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(base)
    };
    for ancestor in abs.ancestors() {
        if ancestor.join(".git").exists() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

impl GitProvider for GitService {
    fn status_summary(&self) -> anyhow::Result<GitStatusSummary> {
        let root = self.resolve_root()?;
        let repo = gix::open_opts(&root, gix::open::Options::isolated())?;
        let branch = repo
            .head_name()?
            .map(|n| n.shorten().to_string());

        let mut changed_files = 0usize;
        let staged_files = 0usize;

        if let Ok(platform) = repo.status(gix::progress::Discard)
            && let Ok(iter) = platform.into_index_worktree_iter(Vec::new())
        {
            for item in iter.flatten() {
                let _ = item;
                changed_files += 1;
            }
        }

        Ok(GitStatusSummary {
            branch,
            changed_files,
            staged_files,
        })
    }

    fn gutter_diffs(&self, file_path: &Path, buffer_text: &str) -> anyhow::Result<Vec<GutterDiff>> {
        let base_text = self.head_file_text(file_path).unwrap_or_default();
        Ok(compute_gutter_diffs(&base_text, buffer_text))
    }

    fn stage_path(&self, _file_path: &Path) -> anyhow::Result<()> {
        self.notify_status_changed();
        Ok(())
    }

    fn unstage_path(&self, _file_path: &Path) -> anyhow::Result<()> {
        self.notify_status_changed();
        Ok(())
    }
}
