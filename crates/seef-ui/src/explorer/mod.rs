use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use gpui::{Div, ParentElement, Styled, div, px};
use seef_api::{
    DocumentSymbol, FileEntry, GitFileStatus, GitFileStatusKind, Theme, WorkspaceProvider,
};

use crate::icons::{IconName, render_icon};
use crate::theme::to_gpui_rgba;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExplorerViewMode {
    #[default]
    ProjectTree,
    CompactFolders,
    ChangedFiles,
    Outline,
    FlatPackage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplorerRow {
    pub path: PathBuf,
    pub relative_path: PathBuf,
    pub display_label: String,
    pub is_dir: bool,
    pub is_expanded: bool,
    pub depth: usize,
    pub git_badge: Option<GitFileStatusKind>,
    pub has_error: bool,
    pub has_warning: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplorerContextAction {
    NewFile,
    NewFolder,
    Rename,
    Duplicate,
    DeleteToTrash,
    RevealInOs,
}

pub struct ExplorerState {
    pub show_open_editors: bool,
    pub show_hidden: bool,
    pub show_ignored: bool,
    view_mode: ExplorerViewMode,
    dir_children: HashMap<PathBuf, Vec<FileEntry>>,
    expanded_dirs: HashSet<PathBuf>,
    outline_symbols: Vec<DocumentSymbol>,
    outline_active_path: Option<PathBuf>,
}

impl Default for ExplorerState {
    fn default() -> Self {
        Self::new()
    }
}

impl ExplorerState {
    pub fn new() -> Self {
        Self {
            show_open_editors: true,
            show_hidden: false,
            show_ignored: false,
            view_mode: ExplorerViewMode::ProjectTree,
            dir_children: HashMap::new(),
            expanded_dirs: HashSet::new(),
            outline_symbols: Vec::new(),
            outline_active_path: None,
        }
    }

    pub fn view_mode(&self) -> ExplorerViewMode {
        self.view_mode
    }

    pub fn set_view_mode(&mut self, mode: ExplorerViewMode) {
        self.view_mode = mode;
    }

    pub fn loaded_dir_count(&self) -> usize {
        self.dir_children.len()
    }

    pub fn is_expanded(&self, rel_dir: &Path) -> bool {
        let key = clean_rel_path(rel_dir);
        self.expanded_dirs.contains(&key)
    }

    pub fn expanded_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = self.expanded_dirs.iter().cloned().collect();
        dirs.sort();
        dirs
    }

    pub fn expand_dir(&mut self, ws: &dyn WorkspaceProvider, rel_dir: &Path) {
        let key = clean_rel_path(rel_dir);
        if key.as_os_str().is_empty() {
            return;
        }
        self.expanded_dirs.insert(key.clone());
        if !self.dir_children.contains_key(&key) {
            let entries = ws
                .list_dir(&key, self.show_hidden, self.show_ignored)
                .unwrap_or_default();
            self.dir_children.insert(key, entries);
        }
    }

    pub fn expand_ancestors(&mut self, ws: &dyn WorkspaceProvider, rel_path: &Path) {
        let mut ancestors = Vec::new();
        let mut current = rel_path.parent();
        while let Some(parent) = current {
            let clean = clean_rel_path(parent);
            if clean.as_os_str().is_empty() {
                break;
            }
            ancestors.push(clean);
            current = parent.parent();
        }
        ancestors.reverse();
        for dir in ancestors {
            self.expand_dir(ws, &dir);
        }
    }

    pub fn set_outline_symbols(
        &mut self,
        active_path: Option<PathBuf>,
        symbols: Vec<DocumentSymbol>,
    ) {
        self.outline_active_path = active_path;
        self.outline_symbols = symbols;
    }

    /// Clears cached directory listings and loads ONLY depth=1 root entries.
    pub fn load_root(&mut self, ws: &dyn WorkspaceProvider) {
        self.dir_children.clear();
        self.expanded_dirs.clear();
        match ws.list_dir(Path::new(""), self.show_hidden, self.show_ignored) {
            Ok(entries) => {
                self.dir_children.insert(PathBuf::new(), entries);
            }
            Err(_) => {
                // Fallback for minimal WorkspaceProvider stubs that only implement `list_entries`.
                let all = ws.list_entries().unwrap_or_default();
                let mut by_parent: HashMap<PathBuf, Vec<FileEntry>> = HashMap::new();
                for entry in all {
                    let rel = clean_rel_path(&entry.relative_path);
                    let parent = rel.parent().map(clean_rel_path).unwrap_or_default();
                    by_parent.entry(parent).or_default().push(entry);
                }
                self.dir_children = by_parent;
                self.dir_children.entry(PathBuf::new()).or_default();
            }
        }
    }

    /// Toggles directory expansion, lazily fetching depth=1 children on demand.
    pub fn toggle_expand(&mut self, ws: &dyn WorkspaceProvider, rel_dir: &Path) {
        let key = clean_rel_path(rel_dir);
        if key.as_os_str().is_empty() {
            return;
        }
        if self.expanded_dirs.contains(&key) {
            self.expanded_dirs.remove(&key);
            return;
        }
        self.expanded_dirs.insert(key.clone());
        if !self.dir_children.contains_key(&key) {
            let entries = ws
                .list_dir(&key, self.show_hidden, self.show_ignored)
                .unwrap_or_default();
            self.dir_children.insert(key, entries);
        }
    }

    /// Invalidates stale directory caches and re-reads root plus currently expanded directories.
    pub fn invalidate_and_reload_expanded(&mut self, ws: &dyn WorkspaceProvider) {
        self.dir_children.clear();
        match ws.list_dir(Path::new(""), self.show_hidden, self.show_ignored) {
            Ok(root_entries) => {
                self.dir_children.insert(PathBuf::new(), root_entries);
                let expanded: Vec<PathBuf> = self.expanded_dirs.iter().cloned().collect();
                for dir in expanded {
                    match ws.list_dir(&dir, self.show_hidden, self.show_ignored) {
                        Ok(entries) => {
                            self.dir_children.insert(dir, entries);
                        }
                        Err(_) => {
                            self.expanded_dirs.remove(&dir);
                        }
                    }
                }
            }
            Err(_) => {
                let all = ws.list_entries().unwrap_or_default();
                let mut by_parent: HashMap<PathBuf, Vec<FileEntry>> = HashMap::new();
                for entry in all {
                    let rel = clean_rel_path(&entry.relative_path);
                    let parent = rel.parent().map(clean_rel_path).unwrap_or_default();
                    by_parent.entry(parent).or_default().push(entry);
                }
                self.dir_children = by_parent;
                self.dir_children.entry(PathBuf::new()).or_default();
            }
        }
    }

    pub fn collapse_all(&mut self) {
        self.expanded_dirs.clear();
    }

    pub fn compute_rows(
        &mut self,
        ws: &dyn WorkspaceProvider,
        git_statuses: &[GitFileStatus],
        diag_paths: &[(PathBuf, bool, bool)],
    ) -> Vec<ExplorerRow> {
        let meta = PathMetadataIndex::new(ws.root(), git_statuses, diag_paths);

        match self.view_mode {
            ExplorerViewMode::ProjectTree => {
                let mut rows = Vec::new();
                self.collect_project_tree_rows(Path::new(""), 0, &meta, &mut rows);
                rows
            }
            ExplorerViewMode::CompactFolders => {
                let mut rows = Vec::new();
                self.collect_compact_rows(ws, Path::new(""), 0, &meta, &mut rows);
                rows
            }
            ExplorerViewMode::ChangedFiles => {
                let mut rows: Vec<ExplorerRow> = git_statuses
                    .iter()
                    .filter_map(|st| {
                        let badge = st.worktree.or(st.staged)?;
                        let rel = clean_rel_path(&st.relative_path);
                        let norm = normalize_rel_str(&rel);
                        let (has_error, has_warning) = meta.for_file(&norm);
                        Some(ExplorerRow {
                            path: ws.root().join(&rel),
                            relative_path: rel,
                            display_label: norm,
                            is_dir: false,
                            is_expanded: false,
                            depth: 0,
                            git_badge: Some(badge),
                            has_error,
                            has_warning,
                        })
                    })
                    .collect();
                rows.sort_by(|a, b| a.display_label.cmp(&b.display_label));
                rows
            }
            ExplorerViewMode::FlatPackage => self.compute_flat_package_rows(ws, &meta),
            ExplorerViewMode::Outline => self.compute_outline_rows(),
        }
    }

    fn collect_project_tree_rows(
        &self,
        parent_rel: &Path,
        depth: usize,
        meta: &PathMetadataIndex,
        out: &mut Vec<ExplorerRow>,
    ) {
        let key = clean_rel_path(parent_rel);
        let Some(children) = self.dir_children.get(&key) else {
            return;
        };

        for entry in children {
            let rel = clean_rel_path(&entry.relative_path);
            let norm = normalize_rel_str(&rel);
            let is_expanded = entry.is_dir && self.expanded_dirs.contains(&rel);
            let (git_badge, has_error, has_warning) = if entry.is_dir {
                meta.for_dir(&norm)
            } else {
                let (err, warn) = meta.for_file(&norm);
                (meta.git_for_file(&norm), err, warn)
            };

            out.push(ExplorerRow {
                path: entry.path.clone(),
                relative_path: rel.clone(),
                display_label: entry_file_name(&rel),
                is_dir: entry.is_dir,
                is_expanded,
                depth,
                git_badge,
                has_error,
                has_warning,
            });

            if is_expanded {
                self.collect_project_tree_rows(&rel, depth + 1, meta, out);
            }
        }
    }

    fn collect_compact_rows(
        &mut self,
        ws: &dyn WorkspaceProvider,
        parent_rel: &Path,
        depth: usize,
        meta: &PathMetadataIndex,
        out: &mut Vec<ExplorerRow>,
    ) {
        let parent_key = clean_rel_path(parent_rel);
        let Some(children) = self.dir_children.get(&parent_key).cloned() else {
            return;
        };

        for entry in children {
            let rel = clean_rel_path(&entry.relative_path);
            if !entry.is_dir {
                let norm = normalize_rel_str(&rel);
                let (has_error, has_warning) = meta.for_file(&norm);
                out.push(ExplorerRow {
                    path: entry.path,
                    relative_path: rel,
                    display_label: entry_file_name(&entry.relative_path),
                    is_dir: false,
                    is_expanded: false,
                    depth,
                    git_badge: meta.git_for_file(&norm),
                    has_error,
                    has_warning,
                });
                continue;
            }

            let (deepest_rel, deepest_path, label) = self.compact_chain(ws, &entry);
            let norm = normalize_rel_str(&deepest_rel);
            let is_expanded = self.expanded_dirs.contains(&deepest_rel);
            let (git_badge, has_error, has_warning) = meta.for_dir(&norm);

            out.push(ExplorerRow {
                path: deepest_path,
                relative_path: deepest_rel.clone(),
                display_label: label,
                is_dir: true,
                is_expanded,
                depth,
                git_badge,
                has_error,
                has_warning,
            });

            if is_expanded {
                self.collect_compact_rows(ws, &deepest_rel, depth + 1, meta, out);
            }
        }
    }

    fn compact_chain(
        &mut self,
        ws: &dyn WorkspaceProvider,
        start: &FileEntry,
    ) -> (PathBuf, PathBuf, String) {
        let mut current_rel = clean_rel_path(&start.relative_path);
        let mut current_path = start.path.clone();
        let mut parts = vec![entry_file_name(&current_rel)];
        let mut visited = HashSet::new();
        visited.insert(current_rel.clone());

        for _ in 0..64 {
            let children = if let Some(cached) = self.dir_children.get(&current_rel) {
                cached.clone()
            } else {
                let fetched = ws
                    .list_dir(&current_rel, self.show_hidden, self.show_ignored)
                    .unwrap_or_default();
                self.dir_children
                    .insert(current_rel.clone(), fetched.clone());
                fetched
            };

            if children.len() == 1 && children[0].is_dir {
                let next_rel = clean_rel_path(&children[0].relative_path);
                if !visited.insert(next_rel.clone()) {
                    break;
                }
                parts.push(entry_file_name(&next_rel));
                current_rel = next_rel;
                current_path = children[0].path.clone();
            } else {
                break;
            }
        }

        (current_rel, current_path, parts.join("/"))
    }

    fn compute_flat_package_rows(
        &self,
        ws: &dyn WorkspaceProvider,
        meta: &PathMetadataIndex,
    ) -> Vec<ExplorerRow> {
        let entries = ws
            .list_entries()
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                let mut seen = HashSet::new();
                let mut collected = Vec::new();
                for list in self.dir_children.values() {
                    for entry in list {
                        let key = clean_rel_path(&entry.relative_path);
                        if seen.insert(key) {
                            collected.push(entry.clone());
                        }
                    }
                }
                collected
            });

        let mut packages: BTreeMap<String, Vec<FileEntry>> = BTreeMap::new();
        for entry in entries {
            if entry.is_dir {
                continue;
            }
            let rel = clean_rel_path(&entry.relative_path);
            let pkg = rel
                .parent()
                .map(normalize_rel_str)
                .unwrap_or_default();
            packages.entry(pkg).or_default().push(entry);
        }

        let mut rows = Vec::new();
        for (pkg_norm, mut files) in packages {
            files.sort_by_key(|f| entry_file_name(&f.relative_path).to_ascii_lowercase());
            let pkg_rel = if pkg_norm.is_empty() {
                PathBuf::new()
            } else {
                PathBuf::from(&pkg_norm)
            };
            let pkg_label = if pkg_norm.is_empty() {
                "(root)".to_string()
            } else {
                pkg_norm.clone()
            };

            let mut pkg_git_badge: Option<GitFileStatusKind> = None;
            let mut pkg_has_error = false;
            let mut pkg_has_warning = false;
            let mut file_rows = Vec::with_capacity(files.len());

            for file in files {
                let rel = clean_rel_path(&file.relative_path);
                let norm = normalize_rel_str(&rel);
                let (f_err, f_warn) = meta.for_file(&norm);
                let f_badge = meta.git_for_file(&norm);

                pkg_has_error |= f_err;
                pkg_has_warning |= f_warn;
                if let Some(kind) = f_badge {
                    pkg_git_badge = Some(match pkg_git_badge {
                        Some(prev) if git_badge_priority(prev) >= git_badge_priority(kind) => prev,
                        _ => kind,
                    });
                }

                file_rows.push(ExplorerRow {
                    path: file.path,
                    relative_path: rel.clone(),
                    display_label: entry_file_name(&rel),
                    is_dir: false,
                    is_expanded: false,
                    depth: 1,
                    git_badge: f_badge,
                    has_error: f_err,
                    has_warning: f_warn,
                });
            }

            rows.push(ExplorerRow {
                path: ws.root().join(&pkg_rel),
                relative_path: pkg_rel,
                display_label: pkg_label,
                is_dir: true,
                is_expanded: true,
                depth: 0,
                git_badge: pkg_git_badge,
                has_error: pkg_has_error,
                has_warning: pkg_has_warning,
            });
            rows.extend(file_rows);
        }
        rows
    }

    fn compute_outline_rows(&self) -> Vec<ExplorerRow> {
        let mut rows = Vec::new();
        let active_path = self.outline_active_path.clone().unwrap_or_default();
        flatten_outline_symbols(&self.outline_symbols, &active_path, 0, &mut rows);
        rows
    }
}

fn flatten_outline_symbols(
    symbols: &[DocumentSymbol],
    active_path: &Path,
    depth: usize,
    out: &mut Vec<ExplorerRow>,
) {
    for sym in symbols {
        out.push(ExplorerRow {
            path: active_path.to_path_buf(),
            relative_path: PathBuf::from(format!(
                "{}@{}:{}",
                sym.name, sym.range.start.line, sym.range.start.col
            )),
            display_label: sym.name.clone(),
            is_dir: !sym.children.is_empty(),
            is_expanded: !sym.children.is_empty(),
            depth,
            git_badge: None,
            has_error: false,
            has_warning: false,
        });
        flatten_outline_symbols(&sym.children, active_path, depth + 1, out);
    }
}

struct PathMetadataIndex {
    git_files: Vec<(String, GitFileStatusKind)>,
    diag_files: Vec<(String, bool, bool)>,
}

impl PathMetadataIndex {
    fn new(
        workspace_root: &Path,
        git_statuses: &[GitFileStatus],
        diag_paths: &[(PathBuf, bool, bool)],
    ) -> Self {
        let git_files = git_statuses
            .iter()
            .filter_map(|st| {
                let kind = st.worktree.or(st.staged)?;
                let rel = normalize_rel_str(&st.relative_path);
                Some((rel, kind))
            })
            .collect();

        let diag_files = diag_paths
            .iter()
            .map(|(path, err, warn)| (to_workspace_rel_norm(workspace_root, path), *err, *warn))
            .collect();

        Self {
            git_files,
            diag_files,
        }
    }

    fn git_for_file(&self, file_norm: &str) -> Option<GitFileStatusKind> {
        self.git_files
            .iter()
            .find(|(p, _)| p == file_norm)
            .map(|(_, k)| *k)
    }

    fn for_file(&self, file_norm: &str) -> (bool, bool) {
        let mut has_error = false;
        let mut has_warning = false;
        for (p, err, warn) in &self.diag_files {
            if p == file_norm {
                has_error |= *err;
                has_warning |= *warn;
            }
        }
        (has_error, has_warning)
    }

    fn for_dir(&self, dir_norm: &str) -> (Option<GitFileStatusKind>, bool, bool) {
        let mut badge: Option<GitFileStatusKind> = None;
        for (p, kind) in &self.git_files {
            if is_descendant_or_self(p, dir_norm) {
                badge = Some(match badge {
                    Some(prev) if git_badge_priority(prev) >= git_badge_priority(*kind) => prev,
                    _ => *kind,
                });
            }
        }

        let mut has_error = false;
        let mut has_warning = false;
        for (p, err, warn) in &self.diag_files {
            if is_descendant_or_self(p, dir_norm) {
                has_error |= *err;
                has_warning |= *warn;
            }
        }

        (badge, has_error, has_warning)
    }
}

fn git_badge_priority(kind: GitFileStatusKind) -> u8 {
    match kind {
        GitFileStatusKind::Modified => 5,
        GitFileStatusKind::Deleted => 4,
        GitFileStatusKind::Added => 3,
        GitFileStatusKind::Renamed => 2,
        GitFileStatusKind::Untracked => 1,
    }
}

fn is_descendant_or_self(candidate: &str, dir_norm: &str) -> bool {
    if dir_norm.is_empty() {
        return true;
    }
    candidate == dir_norm
        || (candidate.len() > dir_norm.len()
            && candidate.starts_with(dir_norm)
            && candidate.as_bytes()[dir_norm.len()] == b'/')
}

fn clean_rel_path(path: &Path) -> PathBuf {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(seg) => Some(seg),
            _ => None,
        })
        .collect()
}

fn normalize_rel_str(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(seg) => Some(seg.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn to_workspace_rel_norm(workspace_root: &Path, path: &Path) -> String {
    if path.is_absolute() != workspace_root.is_absolute() {
        return normalize_rel_str(path);
    }
    if let Ok(rel) = path.strip_prefix(workspace_root) {
        return normalize_rel_str(rel);
    }
    if !path.is_absolute() {
        return normalize_rel_str(path);
    }

    let root_tokens = abs_path_tokens(workspace_root);
    let path_tokens = abs_path_tokens(path);
    if !root_tokens.is_empty()
        && path_tokens.len() >= root_tokens.len()
        && path_tokens[..root_tokens.len()] == root_tokens[..]
    {
        return path_tokens[root_tokens.len()..]
            .iter()
            .filter_map(|t| match t {
                AbsToken::Normal(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
    }
    normalize_rel_str(path)
}

#[derive(PartialEq, Eq)]
enum AbsToken {
    Prefix(String),
    RootDir,
    Normal(String),
}

fn abs_path_tokens(path: &Path) -> Vec<AbsToken> {
    use std::path::Prefix;

    path.components()
        .filter_map(|c| match c {
            Component::Prefix(p) => {
                let norm = match p.kind() {
                    Prefix::VerbatimDisk(d) | Prefix::Disk(d) => {
                        format!("disk:{}", (d as char).to_ascii_uppercase())
                    }
                    Prefix::VerbatimUNC(srv, share) | Prefix::UNC(srv, share) => format!(
                        "unc:{}/{}",
                        srv.to_string_lossy(),
                        share.to_string_lossy()
                    ),
                    Prefix::Verbatim(rest) => format!("verbatim:{}", rest.to_string_lossy()),
                    Prefix::DeviceNS(dev) => format!("dev:{}", dev.to_string_lossy()),
                };
                Some(AbsToken::Prefix(norm))
            }
            Component::RootDir => Some(AbsToken::RootDir),
            Component::CurDir => None,
            Component::ParentDir => Some(AbsToken::Normal("..".to_string())),
            Component::Normal(s) => Some(AbsToken::Normal(s.to_string_lossy().into_owned())),
        })
        .collect()
}

fn entry_file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| normalize_rel_str(path))
}

pub fn git_badge_letter(kind: GitFileStatusKind) -> &'static str {
    match kind {
        GitFileStatusKind::Added => "A",
        GitFileStatusKind::Modified => "M",
        GitFileStatusKind::Deleted => "D",
        GitFileStatusKind::Untracked => "U",
        GitFileStatusKind::Renamed => "R",
    }
}

/// Renders a single Explorer row with vector icon, indentation, diagnostics, and Git badge.
pub fn render_explorer_row(row: &ExplorerRow, is_active: bool, theme: &Theme) -> Div {
    let fg = to_gpui_rgba(theme.colors.foreground);
    let muted = to_gpui_rgba(theme.colors.gutter_foreground);
    let accent = to_gpui_rgba(theme.colors.accent);
    let bg = if is_active {
        to_gpui_rgba(theme.colors.active_line)
    } else {
        to_gpui_rgba(theme.colors.gutter_background)
    };

    let indent = px((row.depth * 14 + 8) as f32);
    let mut el = div()
        .h(px(24.0))
        .w_full()
        .pl(indent)
        .pr_2()
        .flex()
        .items_center()
        .justify_between()
        .bg(bg)
        .text_xs()
        .overflow_hidden();

    let mut left = div().flex().items_center().gap_1().overflow_hidden();
    if row.is_dir {
        let chevron = if row.is_expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let folder_icon = if row.is_expanded {
            IconName::FolderOpen
        } else {
            IconName::Folder
        };
        left = left
            .child(render_icon(chevron, 12.0, muted))
            .child(render_icon(folder_icon, 14.0, accent));
    } else {
        let file_icon = if row.display_label.ends_with(".rs")
            || row.display_label.ends_with(".ts")
            || row.display_label.ends_with(".py")
            || row.display_label.ends_with(".java")
        {
            IconName::FileCode
        } else {
            IconName::File
        };
        left = left
            .child(div().w(px(12.0)))
            .child(render_icon(file_icon, 14.0, if is_active { accent } else { muted }));
    }

    let label_color = if is_active { accent } else { fg };
    left = left.child(div().text_color(label_color).child(row.display_label.clone()));

    let mut right = div().flex().items_center().gap_1();
    if row.has_error {
        right = right.child(render_icon(IconName::Error, 12.0, accent));
    } else if row.has_warning {
        right = right.child(render_icon(IconName::Warning, 12.0, muted));
    }
    if let Some(badge) = row.git_badge {
        right = right.child(div().text_xs().text_color(accent).child(git_badge_letter(badge)));
    }

    el = el.child(left).child(right);
    el
}
