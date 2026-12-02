use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ignore::WalkBuilder;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use seef_api::FileEntry;

pub const DEFAULT_IGNORED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "target",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    ".mypy_cache",
    ".pytest_cache",
    "dist",
    ".next",
    ".turbo",
];

pub fn is_default_ignored_dir(entry: &ignore::DirEntry) -> bool {
    if entry.depth() == 0 {
        return false;
    }
    let is_dir = entry.file_type().is_some_and(|ft| ft.is_dir());
    if !is_dir {
        return false;
    }
    entry
        .file_name()
        .to_str()
        .is_some_and(|name| DEFAULT_IGNORED_DIRS.contains(&name))
}

fn sort_entries(entries: &mut [FileEntry]) {
    entries.sort_by(|a, b| {
        let a_name = a
            .relative_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let b_name = b
            .relative_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a_name.to_ascii_lowercase().cmp(&b_name.to_ascii_lowercase()))
            .then_with(|| a_name.cmp(&b_name))
    });
}

fn build_shallow_gitignore(root: &Path, rel_dir: &Path) -> Gitignore {
    let mut builder = GitignoreBuilder::new(root);
    let root_gi = root.join(".gitignore");
    if root_gi.is_file() {
        let _ = builder.add(&root_gi);
    }
    let mut accum = root.to_path_buf();
    for component in rel_dir.components() {
        if let std::path::Component::Normal(part) = component {
            accum.push(part);
            let gi = accum.join(".gitignore");
            if gi.is_file() {
                let _ = builder.add(&gi);
            }
        }
    }
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

/// Strict depth=1 directory listing using `std::fs::read_dir` (zero recursive disk walk).
pub fn read_dir_shallow(
    root: &Path,
    rel_dir: &Path,
    include_hidden: bool,
    include_ignored: bool,
) -> anyhow::Result<Vec<FileEntry>> {
    let target_dir = crate::ops::resolve_safe_workspace_dir(root, rel_dir)?;
    let rel_base = target_dir
        .strip_prefix(root)
        .unwrap_or(Path::new(""))
        .to_path_buf();
    let depth = rel_base.components().count();
    let gitignore = if include_ignored {
        None
    } else {
        Some(build_shallow_gitignore(root, &rel_base))
    };

    let mut entries = Vec::new();
    for item in std::fs::read_dir(&target_dir)? {
        let dent = match item {
            Ok(d) => d,
            Err(_) => continue,
        };
        let file_name = dent.file_name();
        let name = file_name.to_string_lossy();
        if !include_hidden && name.starts_with('.') {
            continue;
        }
        let ft = match dent.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        let is_dir = if ft.is_symlink() {
            std::fs::metadata(dent.path())
                .map(|m| m.is_dir())
                .unwrap_or(false)
        } else {
            ft.is_dir()
        };

        let entry_path = dent.path();
        if let Some(gi) = &gitignore {
            if is_dir && DEFAULT_IGNORED_DIRS.contains(&name.as_ref()) {
                continue;
            }
            if gi.matched_path_or_any_parents(&entry_path, is_dir).is_ignore() {
                continue;
            }
        }

        let relative_path = if rel_base.as_os_str().is_empty() {
            PathBuf::from(&file_name)
        } else {
            rel_base.join(&file_name)
        };
        entries.push(FileEntry {
            path: entry_path,
            relative_path,
            is_dir,
            depth,
        });
    }

    sort_entries(&mut entries);
    Ok(entries)
}

/// Collapses chains of single-subdirectory folders (e.g. `src/app/views`) into
/// `(deepest_relative_dir, compact_label)` using a shallow child-listing callback.
pub fn compact_folder_display(
    rel_dir: &Path,
    list_children: impl Fn(&Path) -> Vec<FileEntry>,
) -> (PathBuf, String) {
    let mut current = rel_dir.to_path_buf();
    let mut visited = HashSet::new();
    visited.insert(current.clone());

    for _ in 0..64 {
        let children = list_children(&current);
        if children.len() == 1 && children[0].is_dir {
            let next = children[0].relative_path.clone();
            if !visited.insert(next.clone()) {
                break;
            }
            current = next;
        } else {
            break;
        }
    }

    let display_rel = match rel_dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => current.strip_prefix(parent).unwrap_or(&current),
        None => &current,
    };
    let label = display_rel.to_string_lossy().replace('\\', "/");
    (current, label)
}

fn flatten_sorted_tree(
    parent: &Path,
    children_map: &mut HashMap<PathBuf, Vec<FileEntry>>,
    out: &mut Vec<FileEntry>,
) {
    let Some(mut children) = children_map.remove(parent) else {
        return;
    };
    sort_entries(&mut children);
    for entry in children {
        let rel = entry.relative_path.clone();
        let is_dir = entry.is_dir;
        out.push(entry);
        if is_dir {
            flatten_sorted_tree(&rel, children_map, out);
        }
    }
}

/// Builds a `WalkBuilder` bounded by `max_depth` that skips default noisy
/// directories and tracks canonical visited directories to break symlink cycles.
pub(crate) fn build_bounded_walker(root: &Path, max_depth: usize) -> WalkBuilder {
    let visited_dirs: Arc<Mutex<HashSet<PathBuf>>> = Arc::new(Mutex::new(HashSet::new()));
    if let Ok(canon_root) = std::fs::canonicalize(root) {
        visited_dirs
            .lock()
            .expect("visited_dirs poisoned")
            .insert(canon_root);
    }

    #[cfg(unix)]
    let visited_inodes: Arc<Mutex<HashSet<(u64, u64)>>> = {
        use std::os::unix::fs::MetadataExt;
        let set = Arc::new(Mutex::new(HashSet::new()));
        if let Ok(meta) = std::fs::metadata(root) {
            set.lock()
                .expect("visited_inodes poisoned")
                .insert((meta.dev(), meta.ino()));
        }
        set
    };

    let visited_filter = Arc::clone(&visited_dirs);
    #[cfg(unix)]
    let inode_filter = Arc::clone(&visited_inodes);

    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false)
        .require_git(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .follow_links(false)
        .filter_entry(move |e| {
            if e.depth() == 0 {
                return true;
            }
            if is_default_ignored_dir(e) {
                return false;
            }
            let is_dir_or_link = e
                .file_type()
                .is_some_and(|ft| ft.is_dir() || ft.is_symlink());
            if is_dir_or_link && e.path().is_dir() {
                if let Ok(canon) = std::fs::canonicalize(e.path()) {
                    let mut guard = visited_filter.lock().expect("visited_dirs poisoned");
                    if !guard.insert(canon) {
                        return false;
                    }
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if let Ok(meta) = std::fs::metadata(e.path()) {
                        let mut guard = inode_filter.lock().expect("visited_inodes poisoned");
                        if !guard.insert((meta.dev(), meta.ino())) {
                            return false;
                        }
                    }
                }
            }
            true
        });

    if max_depth < usize::MAX {
        builder.max_depth(Some(max_depth));
    }
    builder
}

/// Builds a sorted file tree bounded by `max_depth` and `max_entries`,
/// tracking canonical visited directories to break symlink cycles.
pub fn build_file_tree_bounded(
    root: &Path,
    max_depth: usize,
    max_entries: usize,
) -> anyhow::Result<Vec<FileEntry>> {
    if max_depth == 0 || max_entries == 0 {
        return Ok(Vec::new());
    }

    let mut children_map: HashMap<PathBuf, Vec<FileEntry>> = HashMap::new();
    let mut collected = 0usize;
    let builder = build_bounded_walker(root, max_depth);

    for result in builder.build() {
        let dent = match result {
            Ok(d) => d,
            Err(_) => continue,
        };
        if dent.depth() == 0 {
            continue;
        }
        let path = dent.path().to_path_buf();
        let relative_path = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
        let parent_rel = relative_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let is_dir = dent.file_type().is_some_and(|ft| ft.is_dir());
        children_map.entry(parent_rel).or_default().push(FileEntry {
            path,
            relative_path,
            is_dir,
            depth: dent.depth().saturating_sub(1),
        });
        collected += 1;
        if collected >= max_entries {
            break;
        }
    }

    let mut entries = Vec::with_capacity(collected);
    flatten_sorted_tree(Path::new(""), &mut children_map, &mut entries);
    Ok(entries)
}

pub fn build_file_tree(root: &Path, max_entries: usize) -> anyhow::Result<Vec<FileEntry>> {
    build_file_tree_bounded(root, usize::MAX, max_entries)
}

#[derive(Debug, Clone, Default)]
pub struct VirtualFileTree {
    entries: Vec<FileEntry>,
    collapsed_dirs: std::collections::HashSet<std::path::PathBuf>,
}

impl VirtualFileTree {
    pub fn from_entries(entries: Vec<FileEntry>) -> Self {
        Self {
            entries,
            collapsed_dirs: std::collections::HashSet::new(),
        }
    }

    pub fn collapse_dir(&mut self, rel_dir: &Path) {
        self.collapsed_dirs.insert(rel_dir.to_path_buf());
    }

    pub fn expand_dir(&mut self, rel_dir: &Path) {
        self.collapsed_dirs.remove(rel_dir);
    }

    pub fn visible_entries(&self) -> Vec<&FileEntry> {
        self.entries
            .iter()
            .filter(|e| {
                !self.collapsed_dirs.iter().any(|collapsed| {
                    e.relative_path != *collapsed && e.relative_path.starts_with(collapsed)
                })
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn visible_slice(&self, range: Range<usize>) -> &[FileEntry] {
        let start = range.start.min(self.entries.len());
        let end = range.end.min(self.entries.len());
        if start >= end {
            &[]
        } else {
            &self.entries[start..end]
        }
    }

    pub fn entries(&self) -> &[FileEntry] {
        &self.entries
    }
}
