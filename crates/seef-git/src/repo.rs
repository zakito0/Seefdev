use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use gix::bstr::{BStr, ByteSlice};
use rayon::prelude::*;
use seef_api::{
    CoreEvent, EventBus, GitFileStatus, GitFileStatusKind, GitProvider, GitStatusSummary,
    GutterDiff,
};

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
        let workdir = find_git_workdir(start_path).ok_or_else(|| {
            anyhow::anyhow!("not inside a git repository: {}", start_path.display())
        })?;
        let _repo = open_isolated(&workdir)?;
        Ok(Self {
            start_path: workdir.clone(),
            resolved_root: Mutex::new(Some(workdir)),
            event_bus,
        })
    }

    pub fn open_root(root: PathBuf, event_bus: Arc<dyn EventBus>) -> anyhow::Result<Self> {
        let _repo = open_isolated(&root)?;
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
        let workdir = find_git_workdir(&self.start_path).ok_or_else(|| {
            anyhow::anyhow!("not inside a git repository: {}", self.start_path.display())
        })?;
        *guard = Some(workdir.clone());
        Ok(workdir)
    }

    pub fn root(&self) -> PathBuf {
        self.resolve_root()
            .unwrap_or_else(|_| self.start_path.clone())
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

    fn file_statuses_in_repo(&self, repo: &gix::Repository) -> anyhow::Result<Vec<GitFileStatus>> {
        let index = repo.index_or_empty()?;
        let index_entries = collect_index_entries(&index);
        let head_entries = collect_head_tree_entries(repo)?;

        let mut combined: BTreeMap<
            String,
            (Option<GitFileStatusKind>, Option<GitFileStatusKind>),
        > = BTreeMap::new();

        for (path, (idx_oid, idx_mode)) in &index_entries {
            match head_entries.get(path) {
                Some((head_oid, head_mode)) => {
                    if idx_oid != head_oid || idx_mode != head_mode {
                        combined.entry(path.clone()).or_default().0 =
                            Some(GitFileStatusKind::Modified);
                    }
                }
                None => {
                    combined.entry(path.clone()).or_default().0 = Some(GitFileStatusKind::Added);
                }
            }
        }
        for path in head_entries.keys() {
            if !index_entries.contains_key(path) {
                combined.entry(path.clone()).or_default().0 = Some(GitFileStatusKind::Deleted);
            }
        }

        let dirwalk_opts = repo
            .dirwalk_options()?
            .emit_untracked(gix::dir::walk::EmissionMode::Matching);
        let options = gix::status::index_worktree::Options {
            sorting: None,
            dirwalk_options: Some(dirwalk_opts),
            rewrites: None,
            thread_limit: None,
        };
        let mut collector = WorktreeStatusCollector::default();
        let mut progress = gix::progress::Discard;
        let should_interrupt = AtomicBool::new(false);
        repo.index_worktree_status(
            &index,
            Vec::<gix::bstr::BString>::new(),
            &mut collector,
            gix::status::plumbing::index_as_worktree::traits::FastEq,
            NoSubmoduleStatus,
            &mut progress,
            &should_interrupt,
            options,
        )?;

        for (path, kind) in collector.items {
            combined.entry(path).or_default().1 = Some(kind);
        }

        Ok(combined
            .into_iter()
            .map(|(path, (staged, worktree))| GitFileStatus {
                relative_path: PathBuf::from(path),
                staged,
                worktree,
            })
            .collect())
    }
}

#[derive(Clone, Copy)]
struct NoSubmoduleStatus;

#[derive(Debug, thiserror::Error)]
#[error("no submodule status")]
struct NoSubmoduleError;

impl gix::status::plumbing::index_as_worktree::traits::SubmoduleStatus for NoSubmoduleStatus {
    type Output = ();
    type Error = NoSubmoduleError;

    fn status(
        &mut self,
        _entry: &gix::index::Entry,
        _rela_path: &BStr,
    ) -> Result<Option<Self::Output>, Self::Error> {
        Ok(None)
    }
}

#[derive(Default)]
struct WorktreeStatusCollector {
    items: Vec<(String, GitFileStatusKind)>,
}

impl<'index> gix::status::plumbing::index_as_worktree_with_renames::VisitEntry<'index>
    for WorktreeStatusCollector
{
    type ContentChange =
        <gix::status::plumbing::index_as_worktree::traits::FastEq as gix::status::plumbing::index_as_worktree::traits::CompareBlobs>::Output;
    type SubmoduleStatus = ();

    fn visit_entry(
        &mut self,
        entry: gix::status::plumbing::index_as_worktree_with_renames::Entry<
            'index,
            Self::ContentChange,
            Self::SubmoduleStatus,
        >,
    ) {
        use gix::status::plumbing::index_as_worktree::{Change, EntryStatus};
        use gix::status::plumbing::index_as_worktree_with_renames::Entry;

        match entry {
            Entry::DirectoryContents { entry, .. } => {
                if entry.status == gix::dir::entry::Status::Untracked
                    && !matches!(entry.disk_kind, Some(gix::dir::entry::Kind::Directory))
                {
                    let path = entry.rela_path.to_str_lossy().into_owned();
                    self.items.push((path, GitFileStatusKind::Untracked));
                }
            }
            Entry::Modification {
                rela_path, status, ..
            } => {
                let kind = match status {
                    EntryStatus::Conflict(_) => Some(GitFileStatusKind::Modified),
                    EntryStatus::Change(change) => match change {
                        Change::Removed => Some(GitFileStatusKind::Deleted),
                        Change::Type
                        | Change::Modification { .. }
                        | Change::SubmoduleModification(_) => Some(GitFileStatusKind::Modified),
                    },
                    EntryStatus::NeedsUpdate(_) => None,
                    EntryStatus::IntentToAdd => Some(GitFileStatusKind::Modified),
                };
                if let Some(kind) = kind {
                    let path = rela_path.to_str_lossy().into_owned();
                    self.items.push((path, kind));
                }
            }
            Entry::Rewrite {
                dirwalk_entry,
                copy,
                ..
            } => {
                let path = dirwalk_entry.rela_path.to_str_lossy().into_owned();
                let kind = if copy {
                    GitFileStatusKind::Added
                } else {
                    GitFileStatusKind::Renamed
                };
                self.items.push((path, kind));
            }
        }
    }
}

fn open_isolated(workdir: &Path) -> anyhow::Result<gix::Repository> {
    Ok(gix::open_opts(workdir, gix::open::Options::isolated())?)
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

fn canonicalize_with_missing_leaf(path: &Path) -> Option<PathBuf> {
    let mut missing = Vec::new();
    let mut cur = path;
    while !cur.exists() {
        missing.push(cur.file_name()?);
        cur = cur.parent()?;
    }
    let mut resolved = std::fs::canonicalize(cur).ok()?;
    for part in missing.into_iter().rev() {
        resolved.push(part);
    }
    Some(resolved)
}

fn normalize_rel_path(root: &Path, file_path: &Path) -> anyhow::Result<String> {
    let rel = if file_path.is_absolute() {
        match file_path.strip_prefix(root) {
            Ok(p) => p.to_path_buf(),
            Err(_) => {
                let canon_root =
                    std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
                let canon_file = canonicalize_with_missing_leaf(file_path)
                    .unwrap_or_else(|| file_path.to_path_buf());
                canon_file
                    .strip_prefix(&canon_root)
                    .map(Path::to_path_buf)
                    .map_err(|_| {
                        anyhow::anyhow!(
                            "path {} is outside repository {}",
                            file_path.display(),
                            root.display()
                        )
                    })?
            }
        }
    } else {
        file_path.to_path_buf()
    };

    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                anyhow::bail!("invalid repository-relative path: {}", file_path.display());
            }
        }
    }
    if parts.is_empty() {
        anyhow::bail!("path refers to repository root, expected a file path");
    }
    Ok(parts.join("/"))
}

type TreeEntryMap = BTreeMap<String, (gix::ObjectId, gix::objs::tree::EntryMode)>;

fn collect_index_entries(index: &gix::index::State) -> TreeEntryMap {
    let mut entries = TreeEntryMap::new();
    for entry in index.entries() {
        if entry.flags.contains(gix::index::entry::Flags::REMOVE) {
            continue;
        }
        if entry.stage() != gix::index::entry::Stage::Unconflicted {
            continue;
        }
        let path = entry.path(index).to_str_lossy().into_owned();
        let mode = entry
            .mode
            .to_tree_entry_mode()
            .unwrap_or_else(|| gix::objs::tree::EntryKind::Blob.into());
        entries.insert(path, (entry.id, mode));
    }
    entries
}

fn head_tree_opt(repo: &gix::Repository) -> anyhow::Result<Option<gix::Tree<'_>>> {
    let mut head = repo.head()?;
    if head.is_unborn() {
        return Ok(None);
    }
    let commit = head.peel_to_commit_in_place()?;
    Ok(Some(commit.tree()?))
}

fn collect_head_tree_entries(repo: &gix::Repository) -> anyhow::Result<TreeEntryMap> {
    let mut entries = TreeEntryMap::new();
    let Some(tree) = head_tree_opt(repo)? else {
        return Ok(entries);
    };
    for record in tree.traverse().breadthfirst.files()? {
        if record.mode.is_tree() {
            continue;
        }
        let path = record.filepath.to_str_lossy().into_owned();
        entries.insert(path, (record.oid, record.mode));
    }
    Ok(entries)
}

fn write_index_file(index: &mut gix::index::File) -> anyhow::Result<()> {
    index.write(gix::index::write::Options {
        extensions: gix::index::write::Extensions::None,
        skip_hash: false,
    })?;
    Ok(())
}

enum TreeNode {
    Blob {
        mode: gix::objs::tree::EntryMode,
        oid: gix::ObjectId,
    },
    Dir(BTreeMap<String, TreeNode>),
}

fn build_tree_from_entries(
    repo: &gix::Repository,
    entries: &TreeEntryMap,
) -> anyhow::Result<gix::ObjectId> {
    let mut root = BTreeMap::new();
    for (rel_path, (oid, mode)) in entries {
        let components: Vec<&str> = rel_path.split('/').filter(|s| !s.is_empty()).collect();
        insert_tree_node(&mut root, &components, *mode, *oid)?;
    }
    write_tree_node(repo, &root)
}

fn insert_tree_node(
    dir: &mut BTreeMap<String, TreeNode>,
    components: &[&str],
    mode: gix::objs::tree::EntryMode,
    oid: gix::ObjectId,
) -> anyhow::Result<()> {
    let Some((&first, rest)) = components.split_first() else {
        anyhow::bail!("cannot insert empty path into git tree");
    };
    if rest.is_empty() {
        dir.insert(first.to_string(), TreeNode::Blob { mode, oid });
        return Ok(());
    }
    let sub = match dir
        .entry(first.to_string())
        .or_insert_with(|| TreeNode::Dir(BTreeMap::new()))
    {
        TreeNode::Dir(map) => map,
        TreeNode::Blob { .. } => {
            anyhow::bail!("path conflict between file and directory at '{first}'");
        }
    };
    insert_tree_node(sub, rest, mode, oid)
}

fn write_tree_node(
    repo: &gix::Repository,
    children: &BTreeMap<String, TreeNode>,
) -> anyhow::Result<gix::ObjectId> {
    let mut entries = Vec::with_capacity(children.len());
    for (name, node) in children {
        let (mode, oid) = match node {
            TreeNode::Blob { mode, oid } => (*mode, *oid),
            TreeNode::Dir(sub) => {
                let sub_oid = write_tree_node(repo, sub)?;
                (gix::objs::tree::EntryKind::Tree.into(), sub_oid)
            }
        };
        entries.push(gix::objs::tree::Entry {
            mode,
            filename: name.as_str().into(),
            oid,
        });
    }
    entries.sort();
    let tree = gix::objs::Tree { entries };
    Ok(repo.write_object(&tree)?.detach())
}

fn resolve_signature(repo: &gix::Repository) -> gix::actor::Signature {
    let config = repo.config_snapshot();
    let name = config
        .string("user.name")
        .map(|s| s.to_str_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Seef User".to_string());
    let email = config
        .string("user.email")
        .map(|s| s.to_str_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "seef@local".to_string());
    gix::actor::Signature {
        name: name.into(),
        email: email.into(),
        time: gix::date::Time::now_utc(),
    }
}

impl GitProvider for GitService {
    fn branch_name(&self) -> anyhow::Result<Option<String>> {
        let root = self.resolve_root()?;
        let repo = open_isolated(&root)?;
        Ok(repo.head_name()?.map(|n| n.shorten().to_string()))
    }

    fn status_summary(&self) -> anyhow::Result<GitStatusSummary> {
        let root = self.resolve_root()?;
        let repo = open_isolated(&root)?;
        let branch = repo.head_name()?.map(|n| n.shorten().to_string());

        let statuses = self.file_statuses_in_repo(&repo)?;
        let changed_files = statuses.iter().filter(|s| s.worktree.is_some()).count();
        let staged_files = statuses.iter().filter(|s| s.staged.is_some()).count();

        Ok(GitStatusSummary {
            branch,
            changed_files,
            staged_files,
        })
    }

    fn gutter_diffs(&self, file_path: &Path, buffer_text: &str) -> anyhow::Result<Vec<GutterDiff>> {
        let base_text = self
            .head_file_text(file_path)
            .ok()
            .flatten()
            .unwrap_or_default();
        Ok(compute_gutter_diffs(&base_text, buffer_text))
    }

    fn stage_path(&self, file_path: &Path) -> anyhow::Result<()> {
        let root = self.resolve_root()?;
        let rel = normalize_rel_path(&root, file_path)?;
        let repo = open_isolated(&root)?;
        let mut index = (*repo.index_or_empty()?).clone();
        let rel_bstr: &BStr = rel.as_bytes().into();
        let abs_path = root.join(&rel);

        index.remove_entries(|_, path, _| path == rel_bstr);

        if let Ok(meta) = gix::index::fs::Metadata::from_path_no_follow(&abs_path) {
            anyhow::ensure!(!meta.is_dir(), "cannot stage a directory: {rel}");
            let (oid, mode) = if meta.is_symlink() {
                let target = std::fs::read_link(&abs_path)?;
                let target_bstr = gix::path::into_bstr(&target);
                (
                    repo.write_blob(target_bstr.as_ref())?.detach(),
                    gix::index::entry::Mode::SYMLINK,
                )
            } else {
                let bytes = std::fs::read(&abs_path)?;
                let mode = if meta.is_executable() {
                    gix::index::entry::Mode::FILE_EXECUTABLE
                } else {
                    gix::index::entry::Mode::FILE
                };
                (repo.write_blob(&bytes)?.detach(), mode)
            };
            let stat = gix::index::entry::Stat::from_fs(&meta).unwrap_or_default();
            index.dangerously_push_entry(
                stat,
                oid,
                gix::index::entry::Flags::empty(),
                mode,
                rel_bstr,
            );
            index.sort_entries();
        }

        write_index_file(&mut index)?;
        self.notify_status_changed();
        Ok(())
    }

    fn unstage_path(&self, file_path: &Path) -> anyhow::Result<()> {
        let root = self.resolve_root()?;
        let rel = normalize_rel_path(&root, file_path)?;
        let repo = open_isolated(&root)?;
        let mut index = (*repo.index_or_empty()?).clone();
        let rel_bstr: &BStr = rel.as_bytes().into();

        index.remove_entries(|_, path, _| path == rel_bstr);

        if let Some(tree) = head_tree_opt(&repo)?
            && let Some(entry) = tree.lookup_entry_by_path(&rel)?
            && entry.mode().is_blob_or_symlink()
        {
            let oid = entry.object_id();
            let mode = gix::index::entry::Mode::from(entry.mode());
            // Use zeroed stat so worktree status hashes/compares against restored HEAD blob.
            index.dangerously_push_entry(
                gix::index::entry::Stat::default(),
                oid,
                gix::index::entry::Flags::empty(),
                mode,
                rel_bstr,
            );
            index.sort_entries();
        }

        write_index_file(&mut index)?;
        self.notify_status_changed();
        Ok(())
    }

    fn file_statuses(&self) -> anyhow::Result<Vec<GitFileStatus>> {
        let root = self.resolve_root()?;
        let repo = open_isolated(&root)?;
        self.file_statuses_in_repo(&repo)
    }

    fn head_file_text(&self, file_path: &Path) -> anyhow::Result<Option<String>> {
        let root = self.resolve_root()?;
        let Ok(rel) = normalize_rel_path(&root, file_path) else {
            return Ok(None);
        };
        let repo = open_isolated(&root)?;
        let Some(tree) = head_tree_opt(&repo)? else {
            return Ok(None);
        };
        let Some(entry) = tree.lookup_entry_by_path(&rel)? else {
            return Ok(None);
        };
        if !entry.mode().is_blob_or_symlink() {
            return Ok(None);
        }
        let obj = entry.object()?;
        Ok(String::from_utf8(obj.data.clone()).ok())
    }

    fn commit_staged(&self, message: &str) -> anyhow::Result<String> {
        anyhow::ensure!(!message.trim().is_empty(), "commit message cannot be empty");

        let root = self.resolve_root()?;
        let mut repo = open_isolated(&root)?;
        let index = repo.index_or_empty()?;
        let index_entries = collect_index_entries(&index);
        let head_entries = collect_head_tree_entries(&repo)?;

        let parents: Vec<gix::ObjectId> = {
            let mut head = repo.head()?;
            if head.is_unborn() {
                anyhow::ensure!(!index_entries.is_empty(), "nothing staged to commit");
                Vec::new()
            } else {
                anyhow::ensure!(index_entries != head_entries, "nothing staged to commit");
                let commit = head.peel_to_commit_in_place()?;
                vec![commit.id]
            }
        };

        let tree_oid = build_tree_from_entries(&repo, &index_entries)?;
        let sig = resolve_signature(&repo);
        let has_valid_committer = matches!(
            repo.committer(),
            Some(Ok(c)) if !c.name.trim().is_empty() && !c.email.trim().is_empty()
        );
        if !has_valid_committer {
            let mut cfg = repo.config_snapshot_mut();
            cfg.set_value(&gix::config::tree::User::NAME, sig.name.as_bstr())?;
            cfg.set_value(&gix::config::tree::User::EMAIL, sig.email.as_bstr())?;
            cfg.set_value(&gix::config::tree::Committer::NAME, sig.name.as_bstr())?;
            cfg.set_value(&gix::config::tree::Committer::EMAIL, sig.email.as_bstr())?;
            cfg.commit()?;
        }
        let commit_id = repo.commit_as(
            sig.to_ref(),
            sig.to_ref(),
            "HEAD",
            message,
            tree_oid,
            parents,
        )?;

        let hex = commit_id.to_hex().to_string();
        let short = hex[..hex.len().min(7)].to_string();
        self.notify_status_changed();
        Ok(short)
    }
}
