use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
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

fn flatten_sorted_tree(
    parent: &Path,
    children_map: &mut HashMap<PathBuf, Vec<FileEntry>>,
    out: &mut Vec<FileEntry>,
) {
    let Some(mut children) = children_map.remove(parent) else {
        return;
    };
    children.sort_by(|a, b| {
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
    for entry in children {
        let rel = entry.relative_path.clone();
        let is_dir = entry.is_dir;
        out.push(entry);
        if is_dir {
            flatten_sorted_tree(&rel, children_map, out);
        }
    }
}

pub fn build_file_tree(root: &Path, max_entries: usize) -> anyhow::Result<Vec<FileEntry>> {
    let mut children_map: HashMap<PathBuf, Vec<FileEntry>> = HashMap::new();
    let mut collected = 0usize;

    let walker = WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .filter_entry(|e| !is_default_ignored_dir(e))
        .build();

    for result in walker {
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
