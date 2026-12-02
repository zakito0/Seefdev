use seef_api::{Revision, TextEdit};

use crate::{CoreError, SelectionSet};

pub type UndoStep<'a> = (&'a [Vec<TextEdit>], &'a SelectionSet);

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Default,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct UndoNodeId(pub usize);

#[derive(Debug, Clone)]
pub struct UndoNode {
    pub id: UndoNodeId,
    pub parent: Option<UndoNodeId>,
    pub children: Vec<UndoNodeId>,
    pub active_child: Option<usize>,
    pub forward_batches: Vec<Vec<TextEdit>>,
    pub inverse_batches: Vec<Vec<TextEdit>>,
    pub selections_before: SelectionSet,
    pub selections_after: SelectionSet,
    pub label: Option<String>,
    pub revision_created: Revision,
}

impl UndoNode {
    pub fn forward_edits(&self) -> &[TextEdit] {
        self.forward_batches.first().map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn inverse_edits(&self) -> &[TextEdit] {
        self.inverse_batches.first().map(Vec::as_slice).unwrap_or(&[])
    }
}

#[derive(Debug, Clone)]
pub struct UndoTree {
    nodes: Vec<UndoNode>,
    current: UndoNodeId,
}

impl Default for UndoTree {
    fn default() -> Self {
        Self::new()
    }
}

impl UndoTree {
    pub fn new() -> Self {
        let root = UndoNode {
            id: UndoNodeId(0),
            parent: None,
            children: Vec::new(),
            active_child: None,
            forward_batches: Vec::new(),
            inverse_batches: Vec::new(),
            selections_before: SelectionSet::default(),
            selections_after: SelectionSet::default(),
            label: Some("root".to_string()),
            revision_created: Revision(0),
        };
        Self {
            nodes: vec![root],
            current: UndoNodeId(0),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push(
        &mut self,
        forward_edits: Vec<TextEdit>,
        inverse_edits: Vec<TextEdit>,
        selections_before: SelectionSet,
        selections_after: SelectionSet,
        label: Option<String>,
        revision_created: Revision,
    ) -> UndoNodeId {
        self.push_batches(
            vec![forward_edits],
            vec![inverse_edits],
            selections_before,
            selections_after,
            label,
            revision_created,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_batches(
        &mut self,
        forward_batches: Vec<Vec<TextEdit>>,
        inverse_batches: Vec<Vec<TextEdit>>,
        selections_before: SelectionSet,
        selections_after: SelectionSet,
        label: Option<String>,
        revision_created: Revision,
    ) -> UndoNodeId {
        let new_id = UndoNodeId(self.nodes.len());
        let parent_id = self.current;

        let node = UndoNode {
            id: new_id,
            parent: Some(parent_id),
            children: Vec::new(),
            active_child: None,
            forward_batches,
            inverse_batches,
            selections_before,
            selections_after,
            label,
            revision_created,
        };
        self.nodes.push(node);

        let parent = &mut self.nodes[parent_id.0];
        let branch_idx = parent.children.len();
        parent.children.push(new_id);
        parent.active_child = Some(branch_idx);
        self.current = new_id;
        new_id
    }

    pub fn undo(&mut self) -> Option<UndoStep<'_>> {
        let curr_idx = self.current.0;
        let parent_id = self.nodes[curr_idx].parent?;
        let child_pos = self.nodes[parent_id.0]
            .children
            .iter()
            .position(|&c| c == self.current);
        if let Some(pos) = child_pos {
            self.nodes[parent_id.0].active_child = Some(pos);
        }
        self.current = parent_id;
        let node = &self.nodes[curr_idx];
        Some((&node.inverse_batches, &node.selections_before))
    }

    pub fn redo(&mut self) -> Option<UndoStep<'_>> {
        let curr = &self.nodes[self.current.0];
        if curr.children.is_empty() {
            return None;
        }
        let branch_idx = curr
            .active_child
            .filter(|&i| i < curr.children.len())
            .unwrap_or(curr.children.len() - 1);
        let next_id = curr.children[branch_idx];
        self.current = next_id;
        let next_node = &self.nodes[next_id.0];
        Some((&next_node.forward_batches, &next_node.selections_after))
    }

    pub fn branch_count(&self) -> usize {
        self.nodes[self.current.0].children.len()
    }

    pub fn active_branch(&self) -> Option<usize> {
        self.nodes[self.current.0].active_child
    }

    pub fn select_branch(&mut self, branch: usize) -> Result<(), CoreError> {
        let curr = &mut self.nodes[self.current.0];
        if branch >= curr.children.len() {
            return Err(CoreError::InvalidUndoBranch {
                branch,
                count: curr.children.len(),
            });
        }
        curr.active_child = Some(branch);
        Ok(())
    }

    pub fn redo_branch(&mut self, branch: usize) -> Result<Option<UndoStep<'_>>, CoreError> {
        self.select_branch(branch)?;
        Ok(self.redo())
    }

    pub fn can_undo(&self) -> bool {
        self.nodes[self.current.0].parent.is_some()
    }

    pub fn can_redo(&self) -> bool {
        !self.nodes[self.current.0].children.is_empty()
    }

    pub fn current_node_id(&self) -> UndoNodeId {
        self.current
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn node(&self, id: UndoNodeId) -> Option<&UndoNode> {
        self.nodes.get(id.0)
    }
}
