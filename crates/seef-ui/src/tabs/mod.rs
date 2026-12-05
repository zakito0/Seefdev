use std::collections::HashMap;
use std::path::Path;

use gpui::{App, Entity};
use seef_api::PaneLayoutSnapshot;

use crate::editor_view::EditorView;

/// Stable identifier for a leaf editor group inside a [`PaneTree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PaneId(pub u64);

/// Orientation of a split container node in the pane tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitAxis {
    Horizontal,
    Vertical,
}

/// Target region when dragging and docking a tab onto an existing pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropZone {
    Center,
    Left,
    Right,
    Top,
    Bottom,
}

/// A single tab entry hosted inside a [`PaneLeaf`].
#[derive(Clone)]
pub struct TabItem {
    pub editor: Entity<EditorView>,
    pub is_preview: bool,
    pub is_pinned: bool,
}

/// Leaf pane holding an ordered list of tabs and its active tab index.
#[derive(Clone)]
pub struct PaneLeaf {
    pub id: PaneId,
    pub tabs: Vec<TabItem>,
    pub active_tab: usize,
}

/// Recursive binary/n-ary split tree structure for editor panes.
#[derive(Debug, Clone)]
pub enum PaneNode {
    Leaf(PaneId),
    Split {
        axis: SplitAxis,
        ratios: Vec<f32>,
        children: Vec<PaneNode>,
    },
}

/// Non-blocking modal state raised when closing a dirty tab without `force`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingClosePrompt {
    pub pane_id: PaneId,
    pub tab_index: usize,
    pub label: String,
}

/// Context-menu actions supported on individual editor tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabContextAction {
    Close,
    CloseOthers,
    CloseToRight,
    CloseSaved,
    TogglePin,
    CopyPath,
    CopyRelativePath,
}

/// Recursive split-pane and tab-group state manager.
pub struct PaneTree {
    root: PaneNode,
    leaves: HashMap<PaneId, PaneLeaf>,
    active_pane: PaneId,
    next_pane_id: u64,
}

impl PaneTree {
    /// Creates a tree with a single pane containing one permanent initial editor tab.
    pub fn new_single(initial_editor: Entity<EditorView>) -> Self {
        let root_id = PaneId(1);
        let mut leaves = HashMap::new();
        leaves.insert(
            root_id,
            PaneLeaf {
                id: root_id,
                tabs: vec![TabItem {
                    editor: initial_editor,
                    is_preview: false,
                    is_pinned: false,
                }],
                active_tab: 0,
            },
        );
        Self {
            root: PaneNode::Leaf(root_id),
            leaves,
            active_pane: root_id,
            next_pane_id: 2,
        }
    }

    /// Creates a tree with a single empty root pane.
    pub fn new_empty() -> Self {
        let root_id = PaneId(1);
        let mut leaves = HashMap::new();
        leaves.insert(
            root_id,
            PaneLeaf {
                id: root_id,
                tabs: Vec::new(),
                active_tab: 0,
            },
        );
        Self {
            root: PaneNode::Leaf(root_id),
            leaves,
            active_pane: root_id,
            next_pane_id: 2,
        }
    }

    /// Returns the root [`PaneNode`] of the split tree.
    pub fn root(&self) -> &PaneNode {
        &self.root
    }

    /// Returns the currently focused [`PaneId`].
    pub fn active_pane(&self) -> PaneId {
        self.active_pane
    }

    /// Updates the active pane if `pane_id` exists in the tree.
    pub fn set_active_pane(&mut self, pane_id: PaneId) {
        if self.leaves.contains_key(&pane_id) {
            self.active_pane = pane_id;
        }
    }

    /// Returns an immutable reference to the leaf for `pane_id`.
    pub fn leaf(&self, pane_id: PaneId) -> Option<&PaneLeaf> {
        self.leaves.get(&pane_id)
    }

    /// Returns a mutable reference to the leaf for `pane_id`.
    pub fn leaf_mut(&mut self, pane_id: PaneId) -> Option<&mut PaneLeaf> {
        self.leaves.get_mut(&pane_id)
    }

    /// Returns the active editor entity in the currently focused pane, if any.
    pub fn active_editor(&self) -> Option<&Entity<EditorView>> {
        let leaf = self.leaves.get(&self.active_pane)?;
        leaf.tabs.get(leaf.active_tab).map(|t| &t.editor)
    }

    /// Returns the total number of open tabs across all leaf panes.
    pub fn total_tabs(&self) -> usize {
        self.leaves.values().map(|l| l.tabs.len()).sum()
    }

    /// Returns all `(pane_id, tab_index, editor)` tuples in pre-order traversal.
    pub fn all_editors(&self) -> Vec<(PaneId, usize, Entity<EditorView>)> {
        let mut out = Vec::new();
        for pane_id in self.leaf_ids() {
            if let Some(leaf) = self.leaves.get(&pane_id) {
                for (idx, tab) in leaf.tabs.iter().enumerate() {
                    out.push((pane_id, idx, tab.editor.clone()));
                }
            }
        }
        out
    }

    /// Returns the split ratios at `split_path`, if it addresses a `PaneNode::Split`.
    pub fn split_ratios(&self, split_path: &[usize]) -> Option<Vec<f32>> {
        let mut node = &self.root;
        for &idx in split_path {
            match node {
                PaneNode::Split { children, .. } => node = children.get(idx)?,
                PaneNode::Leaf(_) => return None,
            }
        }
        match node {
            PaneNode::Split { ratios, .. } => Some(ratios.clone()),
            PaneNode::Leaf(_) => None,
        }
    }

    /// Updates the split ratios at `split_path` when lengths match.
    pub fn set_split_ratios(&mut self, split_path: &[usize], new_ratios: Vec<f32>) {
        let mut node = &mut self.root;
        for &idx in split_path {
            match node {
                PaneNode::Split { children, .. } => {
                    let Some(next) = children.get_mut(idx) else {
                        return;
                    };
                    node = next;
                }
                PaneNode::Leaf(_) => return,
            }
        }
        if let PaneNode::Split { ratios, children, .. } = node
            && new_ratios.len() == children.len()
        {
            *ratios = new_ratios;
        }
    }

    /// Reconstructs a [`PaneTree`] from a [`PaneLayoutSnapshot`].
    pub fn from_layout_snapshot<F>(snapshot: &PaneLayoutSnapshot, open_editor: &mut F) -> Self
    where
        F: FnMut(&Path) -> Option<Entity<EditorView>>,
    {
        let mut leaves = HashMap::new();
        let mut next_id = 1u64;
        let root = build_node_from_snapshot(snapshot, &mut next_id, &mut leaves, open_editor);
        let mut tree = Self {
            root,
            leaves,
            active_pane: PaneId(1),
            next_pane_id: next_id.max(2),
        };
        tree.collapse_empty_leaves();
        if let Some(first) = tree.leaf_ids().into_iter().next() {
            tree.active_pane = first;
        }
        tree
    }

    /// Returns all leaf IDs in deterministic left-to-right / top-to-bottom pre-order.
    pub fn leaf_ids(&self) -> Vec<PaneId> {
        let mut ids = Vec::with_capacity(self.leaves.len());
        collect_leaf_ids(&self.root, &mut ids);
        ids
    }

    /// Opens an editor in `pane_id`, replacing an existing unpinned preview tab when `as_preview` is true.
    pub fn open_in_pane(&mut self, pane_id: PaneId, editor: Entity<EditorView>, as_preview: bool) {
        let Some(leaf) = self.leaves.get_mut(&pane_id) else {
            return;
        };

        if let Some(existing_idx) = leaf.tabs.iter().position(|t| t.editor == editor) {
            leaf.active_tab = existing_idx;
            if !as_preview {
                leaf.tabs[existing_idx].is_preview = false;
            }
            return;
        }

        if as_preview
            && let Some(preview_idx) = leaf.tabs.iter().position(|t| t.is_preview && !t.is_pinned)
        {
            leaf.tabs[preview_idx] = TabItem {
                editor,
                is_preview: true,
                is_pinned: false,
            };
            leaf.active_tab = preview_idx;
            return;
        }

        leaf.tabs.push(TabItem {
            editor,
            is_preview: as_preview,
            is_pinned: false,
        });
        leaf.active_tab = leaf.tabs.len() - 1;
    }

    /// Promotes a preview tab to a permanent tab.
    pub fn promote_preview(&mut self, pane_id: PaneId, tab_idx: usize) {
        if let Some(leaf) = self.leaves.get_mut(&pane_id)
            && let Some(tab) = leaf.tabs.get_mut(tab_idx)
        {
            tab.is_preview = false;
        }
    }

    /// Splits `pane_id` along `axis`, creating a new pane holding `new_editor` and returning its [`PaneId`].
    pub fn split_pane(
        &mut self,
        pane_id: PaneId,
        axis: SplitAxis,
        new_editor: Entity<EditorView>,
    ) -> PaneId {
        if !self.leaves.contains_key(&pane_id) {
            return self.active_pane;
        }
        let new_id = self.alloc_pane_id();
        self.leaves.insert(
            new_id,
            PaneLeaf {
                id: new_id,
                tabs: vec![TabItem {
                    editor: new_editor,
                    is_preview: false,
                    is_pinned: false,
                }],
                active_tab: 0,
            },
        );
        replace_leaf_with_split(&mut self.root, pane_id, axis, new_id, false);
        self.active_pane = new_id;
        new_id
    }

    /// Moves a tab from `(src_pane, src_idx)` into `dst_pane` at `zone`.
    pub fn dock_tab_to_zone(
        &mut self,
        src_pane: PaneId,
        src_idx: usize,
        dst_pane: PaneId,
        zone: DropZone,
    ) {
        let Some(src_len) = self.leaves.get(&src_pane).map(|l| l.tabs.len()) else {
            return;
        };
        if src_idx >= src_len || !self.leaves.contains_key(&dst_pane) {
            return;
        }

        if src_pane == dst_pane {
            if src_len <= 1 {
                return;
            }
            if zone == DropZone::Center {
                if let Some(leaf) = self.leaves.get_mut(&src_pane) {
                    leaf.active_tab = src_idx;
                }
                self.active_pane = dst_pane;
                return;
            }
        }

        let tab = {
            let src_leaf = self.leaves.get_mut(&src_pane).expect("validated src_pane");
            let removed = src_leaf.tabs.remove(src_idx);
            adjust_active_tab_after_remove(&mut src_leaf.active_tab, src_idx, src_leaf.tabs.len());
            removed
        };

        if zone == DropZone::Center {
            let dst_leaf = self.leaves.get_mut(&dst_pane).expect("validated dst_pane");
            let insert_idx = if tab.is_pinned {
                dst_leaf.tabs.iter().take_while(|t| t.is_pinned).count()
            } else {
                dst_leaf.tabs.len()
            };
            dst_leaf.tabs.insert(insert_idx, tab);
            dst_leaf.active_tab = insert_idx;
            self.active_pane = dst_pane;
        } else {
            let (axis, source_first) = match zone {
                DropZone::Left => (SplitAxis::Horizontal, true),
                DropZone::Right => (SplitAxis::Horizontal, false),
                DropZone::Top => (SplitAxis::Vertical, true),
                DropZone::Bottom => (SplitAxis::Vertical, false),
                DropZone::Center => unreachable!(),
            };
            let new_id = self.alloc_pane_id();
            self.leaves.insert(
                new_id,
                PaneLeaf {
                    id: new_id,
                    tabs: vec![tab],
                    active_tab: 0,
                },
            );
            replace_leaf_with_split(&mut self.root, dst_pane, axis, new_id, source_first);
            self.active_pane = new_id;
        }

        self.collapse_empty_leaves();
    }

    /// Closes a tab at `(pane_id, idx)`. Returns `Some(PendingClosePrompt)` without mutating when dirty and `!force`.
    pub fn close_tab(
        &mut self,
        pane_id: PaneId,
        idx: usize,
        force: bool,
        cx: &App,
    ) -> Option<PendingClosePrompt> {
        let leaf = self.leaves.get_mut(&pane_id)?;
        let tab = leaf.tabs.get(idx)?;
        if !force && tab.editor.read(cx).buffer().is_dirty() {
            return Some(PendingClosePrompt {
                pane_id,
                tab_index: idx,
                label: tab_label(&tab.editor, cx),
            });
        }

        leaf.tabs.remove(idx);
        adjust_active_tab_after_remove(&mut leaf.active_tab, idx, leaf.tabs.len());
        self.collapse_empty_leaves();
        None
    }

    /// Executes a tab context-menu action and optionally returns a dirty-close prompt or copied path string.
    pub fn apply_tab_context_action(
        &mut self,
        pane_id: PaneId,
        idx: usize,
        action: TabContextAction,
        workspace_root: Option<&Path>,
        cx: &mut App,
    ) -> (Option<PendingClosePrompt>, Option<String>) {
        match action {
            TabContextAction::Close => (self.close_tab(pane_id, idx, false, cx), None),
            TabContextAction::CloseOthers => {
                (self.close_matching(pane_id, idx, CloseFilter::Others, cx), None)
            }
            TabContextAction::CloseToRight => {
                (self.close_matching(pane_id, idx, CloseFilter::ToRight, cx), None)
            }
            TabContextAction::CloseSaved => {
                (self.close_matching(pane_id, idx, CloseFilter::Saved, cx), None)
            }
            TabContextAction::TogglePin => {
                self.toggle_pin(pane_id, idx);
                (None, None)
            }
            TabContextAction::CopyPath => (None, self.tab_path_string(pane_id, idx, None, cx)),
            TabContextAction::CopyRelativePath => {
                (None, self.tab_path_string(pane_id, idx, workspace_root, cx))
            }
        }
    }

    /// Recursively removes empty leaves when >1 leaf exists and unwraps single-child splits.
    pub fn collapse_empty_leaves(&mut self) {
        if self.leaves.len() <= 1 {
            return;
        }
        if let Some(pruned) = prune_empty_nodes(&self.root, &mut self.leaves) {
            self.root = pruned;
        }
        if !self.leaves.contains_key(&self.active_pane)
            && let Some(first_id) = self.leaf_ids().into_iter().next()
        {
            self.active_pane = first_id;
        }
    }

    /// Serializes the pane split tree and open file paths into a [`PaneLayoutSnapshot`].
    pub fn to_layout_snapshot(&self, cx: &App) -> PaneLayoutSnapshot {
        self.node_to_snapshot(&self.root, cx)
    }

    fn alloc_pane_id(&mut self) -> PaneId {
        let id = PaneId(self.next_pane_id);
        self.next_pane_id += 1;
        id
    }

    fn toggle_pin(&mut self, pane_id: PaneId, idx: usize) {
        let Some(leaf) = self.leaves.get_mut(&pane_id) else {
            return;
        };
        if idx >= leaf.tabs.len() {
            return;
        }
        let was_active = leaf.active_tab == idx;
        let mut tab = leaf.tabs.remove(idx);
        let active_after_remove = if leaf.active_tab > idx {
            leaf.active_tab - 1
        } else {
            leaf.active_tab
        };

        tab.is_pinned = !tab.is_pinned;
        if tab.is_pinned {
            tab.is_preview = false;
        }

        let insert_idx = leaf.tabs.iter().take_while(|t| t.is_pinned).count();
        leaf.tabs.insert(insert_idx, tab);
        leaf.active_tab = if was_active {
            insert_idx
        } else if active_after_remove >= insert_idx {
            active_after_remove + 1
        } else {
            active_after_remove
        };
    }

    fn close_matching(
        &mut self,
        pane_id: PaneId,
        idx: usize,
        filter: CloseFilter,
        cx: &App,
    ) -> Option<PendingClosePrompt> {
        let leaf = self.leaves.get_mut(&pane_id)?;
        if idx >= leaf.tabs.len() {
            return None;
        }

        let old_active = leaf.active_tab;
        let old_tabs = std::mem::take(&mut leaf.tabs);
        let mut new_tabs = Vec::with_capacity(old_tabs.len());
        let mut new_active = None;
        let mut new_target = None;
        let mut first_dirty: Option<(usize, String)> = None;

        for (i, tab) in old_tabs.into_iter().enumerate() {
            let is_dirty = tab.editor.read(cx).buffer().is_dirty();
            let candidate = match filter {
                CloseFilter::Others => i != idx && !tab.is_pinned,
                CloseFilter::ToRight => i > idx && !tab.is_pinned,
                CloseFilter::Saved => !tab.is_pinned && !is_dirty,
            };

            if candidate && !is_dirty {
                continue;
            }

            let new_idx = new_tabs.len();
            if i == old_active {
                new_active = Some(new_idx);
            }
            if i == idx {
                new_target = Some(new_idx);
            }
            if candidate && is_dirty && first_dirty.is_none() {
                first_dirty = Some((new_idx, tab_label(&tab.editor, cx)));
            }
            new_tabs.push(tab);
        }

        leaf.tabs = new_tabs;
        leaf.active_tab = if let Some(active) = new_active {
            active
        } else if let Some(target) = new_target {
            target
        } else {
            leaf.tabs.len().saturating_sub(1)
        };

        self.collapse_empty_leaves();
        first_dirty.map(|(tab_index, label)| PendingClosePrompt {
            pane_id,
            tab_index,
            label,
        })
    }

    fn tab_path_string(
        &self,
        pane_id: PaneId,
        idx: usize,
        workspace_root: Option<&Path>,
        cx: &App,
    ) -> Option<String> {
        let leaf = self.leaves.get(&pane_id)?;
        let tab = leaf.tabs.get(idx)?;
        let path = tab.editor.read(cx).buffer().path()?.as_path();
        if let Some(root) = workspace_root
            && let Ok(rel) = path.strip_prefix(root)
        {
            return Some(rel.to_string_lossy().into_owned());
        }
        Some(path.to_string_lossy().into_owned())
    }

    fn node_to_snapshot(&self, node: &PaneNode, cx: &App) -> PaneLayoutSnapshot {
        match node {
            PaneNode::Leaf(id) => {
                let Some(leaf) = self.leaves.get(id) else {
                    return PaneLayoutSnapshot::default();
                };
                let mut tabs = Vec::new();
                let mut pinned_tabs = Vec::new();
                let mut mapped_active = 0usize;
                for (orig_idx, tab) in leaf.tabs.iter().enumerate() {
                    if let Some(path) = tab.editor.read(cx).buffer().path() {
                        let snap_idx = tabs.len();
                        if orig_idx == leaf.active_tab {
                            mapped_active = snap_idx;
                        }
                        if tab.is_pinned {
                            pinned_tabs.push(snap_idx);
                        }
                        tabs.push(path.clone());
                    }
                }
                if tabs.is_empty() {
                    mapped_active = 0;
                }
                PaneLayoutSnapshot::Leaf {
                    tabs,
                    active_tab: mapped_active,
                    pinned_tabs,
                }
            }
            PaneNode::Split {
                axis,
                ratios,
                children,
            } => PaneLayoutSnapshot::Split {
                horizontal: *axis == SplitAxis::Horizontal,
                ratios: ratios.clone(),
                children: children
                    .iter()
                    .map(|child| self.node_to_snapshot(child, cx))
                    .collect(),
            },
        }
    }
}

#[derive(Clone, Copy)]
enum CloseFilter {
    Others,
    ToRight,
    Saved,
}

fn tab_label(editor: &Entity<EditorView>, cx: &App) -> String {
    editor
        .read(cx)
        .buffer()
        .path()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Untitled".to_string())
}

fn adjust_active_tab_after_remove(active_tab: &mut usize, removed_idx: usize, new_len: usize) {
    if new_len == 0 {
        *active_tab = 0;
    } else if *active_tab >= new_len {
        *active_tab = new_len - 1;
    } else if removed_idx < *active_tab {
        *active_tab = active_tab.saturating_sub(1);
    }
}

fn collect_leaf_ids(node: &PaneNode, out: &mut Vec<PaneId>) {
    match node {
        PaneNode::Leaf(id) => out.push(*id),
        PaneNode::Split { children, .. } => {
            for child in children {
                collect_leaf_ids(child, out);
            }
        }
    }
}

fn replace_leaf_with_split(
    node: &mut PaneNode,
    target: PaneId,
    axis: SplitAxis,
    new_id: PaneId,
    source_first: bool,
) -> bool {
    match node {
        PaneNode::Leaf(id) if *id == target => {
            let children = if source_first {
                vec![PaneNode::Leaf(new_id), PaneNode::Leaf(target)]
            } else {
                vec![PaneNode::Leaf(target), PaneNode::Leaf(new_id)]
            };
            *node = PaneNode::Split {
                axis,
                ratios: vec![0.5, 0.5],
                children,
            };
            true
        }
        PaneNode::Leaf(_) => false,
        PaneNode::Split { children, .. } => {
            for child in children {
                if replace_leaf_with_split(child, target, axis, new_id, source_first) {
                    return true;
                }
            }
            false
        }
    }
}

fn prune_empty_nodes(
    node: &PaneNode,
    leaves: &mut HashMap<PaneId, PaneLeaf>,
) -> Option<PaneNode> {
    match node {
        PaneNode::Leaf(id) => {
            let is_empty = leaves.get(id).is_none_or(|l| l.tabs.is_empty());
            if is_empty && leaves.len() > 1 {
                leaves.remove(id);
                None
            } else {
                Some(PaneNode::Leaf(*id))
            }
        }
        PaneNode::Split {
            axis,
            ratios,
            children,
        } => {
            let mut kept_children = Vec::with_capacity(children.len());
            let mut kept_ratios = Vec::with_capacity(children.len());
            for (idx, child) in children.iter().enumerate() {
                if let Some(kept) = prune_empty_nodes(child, leaves) {
                    let ratio = ratios
                        .get(idx)
                        .copied()
                        .unwrap_or(1.0 / children.len().max(1) as f32);
                    kept_children.push(kept);
                    kept_ratios.push(ratio);
                }
            }

            if kept_children.is_empty() {
                None
            } else if kept_children.len() == 1 {
                kept_children.into_iter().next()
            } else {
                let sum: f32 = kept_ratios.iter().sum();
                if sum > 0.0 {
                    for r in &mut kept_ratios {
                        *r /= sum;
                    }
                } else {
                    let uniform = 1.0 / kept_children.len() as f32;
                    kept_ratios.fill(uniform);
                }
                Some(PaneNode::Split {
                    axis: *axis,
                    ratios: kept_ratios,
                    children: kept_children,
                })
            }
        }
    }
}

fn build_node_from_snapshot<F>(
    snapshot: &PaneLayoutSnapshot,
    next_id: &mut u64,
    leaves: &mut HashMap<PaneId, PaneLeaf>,
    open_editor: &mut F,
) -> PaneNode
where
    F: FnMut(&Path) -> Option<Entity<EditorView>>,
{
    match snapshot {
        PaneLayoutSnapshot::Leaf {
            tabs,
            active_tab,
            pinned_tabs,
        } => {
            let id = PaneId(*next_id);
            *next_id += 1;
            let mut built_tabs = Vec::new();
            let mut resolved_active = 0usize;
            for (orig_idx, path) in tabs.iter().enumerate() {
                if let Some(editor) = open_editor(path) {
                    if orig_idx == *active_tab {
                        resolved_active = built_tabs.len();
                    }
                    built_tabs.push(TabItem {
                        editor,
                        is_preview: false,
                        is_pinned: pinned_tabs.contains(&orig_idx),
                    });
                }
            }
            if resolved_active >= built_tabs.len() {
                resolved_active = built_tabs.len().saturating_sub(1);
            }
            leaves.insert(
                id,
                PaneLeaf {
                    id,
                    tabs: built_tabs,
                    active_tab: resolved_active,
                },
            );
            PaneNode::Leaf(id)
        }
        PaneLayoutSnapshot::Split {
            horizontal,
            ratios,
            children,
        } => {
            if children.is_empty() {
                return build_node_from_snapshot(
                    &PaneLayoutSnapshot::default(),
                    next_id,
                    leaves,
                    open_editor,
                );
            }
            let built_children: Vec<PaneNode> = children
                .iter()
                .map(|c| build_node_from_snapshot(c, next_id, leaves, open_editor))
                .collect();
            let mut normalized_ratios = if ratios.len() == built_children.len() {
                ratios.clone()
            } else {
                vec![1.0 / built_children.len() as f32; built_children.len()]
            };
            let sum: f32 = normalized_ratios.iter().sum();
            if sum > 0.0 {
                for r in &mut normalized_ratios {
                    *r /= sum;
                }
            } else {
                normalized_ratios.fill(1.0 / built_children.len() as f32);
            }
            PaneNode::Split {
                axis: if *horizontal {
                    SplitAxis::Horizontal
                } else {
                    SplitAxis::Vertical
                },
                ratios: normalized_ratios,
                children: built_children,
            }
        }
    }
}
