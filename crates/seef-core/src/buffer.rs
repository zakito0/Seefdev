use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use ropey::Rope;
use seef_api::{
    BufferId, BufferReader, LARGE_FILE_BYTES, LargeFileTier, LineEnding, Position, Revision,
    STREAMING_FILE_BYTES, TextEdit, TextSnapshot,
};

use crate::{
    BufferSnapshot, CoreError, CursorMotion, Selection, SelectionSet, StreamingFileView,
    UndoNodeId, UndoTree, coords, selection,
};

#[derive(Debug, Clone)]
struct ActiveTransaction {
    label: Option<String>,
    selections_before: SelectionSet,
    forward_batches: Vec<Vec<TextEdit>>,
    inverse_batches: Vec<Vec<TextEdit>>,
}

#[derive(Debug, Clone)]
pub struct TextBuffer {
    id: BufferId,
    path: Option<Arc<PathBuf>>,
    rope: Rope,
    revision: Revision,
    line_ending: LineEnding,
    selections: SelectionSet,
    history: UndoTree,
    saved_node: UndoNodeId,
    last_saved_revision: Option<Revision>,
    revision_nodes: Vec<Option<UndoNodeId>>,
    active_tx: Option<ActiveTransaction>,
    file_tier: LargeFileTier,
    streaming_view: Option<Arc<StreamingFileView>>,
}

impl TextBuffer {
    pub fn new(id: BufferId, line_ending: LineEnding) -> Self {
        Self {
            id,
            path: None,
            rope: Rope::new(),
            revision: Revision(0),
            line_ending,
            selections: SelectionSet::default(),
            history: UndoTree::new(),
            saved_node: UndoNodeId(0),
            last_saved_revision: None,
            revision_nodes: vec![Some(UndoNodeId(0))],
            active_tx: None,
            file_tier: LargeFileTier::Full,
            streaming_view: None,
        }
    }

    pub fn new_with_path(
        id: BufferId,
        path: impl Into<PathBuf>,
        line_ending: LineEnding,
    ) -> Self {
        let mut buffer = Self::new(id, line_ending);
        buffer.path = Some(Arc::new(path.into()));
        buffer
    }

    pub fn from_str(id: BufferId, text: &str, default_line_ending: LineEnding) -> Self {
        let (rope, line_ending) = coords::build_normalized_rope(text, default_line_ending);
        Self {
            id,
            path: None,
            rope,
            revision: Revision(0),
            line_ending,
            selections: SelectionSet::default(),
            history: UndoTree::new(),
            saved_node: UndoNodeId(0),
            last_saved_revision: None,
            revision_nodes: vec![Some(UndoNodeId(0))],
            active_tx: None,
            file_tier: LargeFileTier::Full,
            streaming_view: None,
        }
    }

    pub fn from_reader<R: Read>(
        id: BufferId,
        mut reader: R,
        default_line_ending: LineEnding,
    ) -> Result<Self, CoreError> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        let text = String::from_utf8(bytes)?;
        Ok(Self::from_str(id, &text, default_line_ending))
    }

    pub fn open_file(
        id: BufferId,
        path: impl AsRef<Path>,
        default_line_ending: LineEnding,
    ) -> Result<Self, CoreError> {
        let path_buf = path.as_ref().to_path_buf();
        tracing::debug!(buffer_id = id.0, path = %path_buf.display(), "opening text buffer");
        let file = File::open(&path_buf)?;
        let mut buffer = Self::from_reader(id, file, default_line_ending)?;
        buffer.path = Some(Arc::new(path_buf));
        Ok(buffer)
    }

    /// Opens a file using default large-file thresholds (`LARGE_FILE_BYTES` and `STREAMING_FILE_BYTES`).
    pub fn open_file_tiered(
        id: BufferId,
        path: impl AsRef<Path>,
        default_line_ending: LineEnding,
    ) -> Result<Self, CoreError> {
        Self::open_file_with_thresholds(
            id,
            path,
            default_line_ending,
            LARGE_FILE_BYTES,
            STREAMING_FILE_BYTES,
        )
    }

    /// Opens a file classified against explicit byte thresholds, streaming `>= streaming_threshold`
    /// files in read-only mode without loading content into the rope.
    pub fn open_file_with_thresholds(
        id: BufferId,
        path: impl AsRef<Path>,
        default_line_ending: LineEnding,
        large_threshold: u64,
        streaming_threshold: u64,
    ) -> Result<Self, CoreError> {
        let path_buf = path.as_ref().to_path_buf();
        let byte_len = std::fs::metadata(&path_buf)?.len();
        let tier = if byte_len >= streaming_threshold {
            LargeFileTier::ReadOnlyStreaming
        } else if byte_len >= large_threshold {
            LargeFileTier::LargeEditable
        } else {
            LargeFileTier::Full
        };

        if tier == LargeFileTier::ReadOnlyStreaming {
            tracing::debug!(
                buffer_id = id.0,
                path = %path_buf.display(),
                byte_len,
                "opening read-only streaming buffer"
            );
            let view = Arc::new(StreamingFileView::open(id, path_buf.clone())?);
            let line_ending = view.line_ending();
            return Ok(Self {
                id,
                path: Some(Arc::new(path_buf)),
                rope: Rope::new(),
                revision: Revision(0),
                line_ending,
                selections: SelectionSet::default(),
                history: UndoTree::new(),
                saved_node: UndoNodeId(0),
                last_saved_revision: None,
                revision_nodes: vec![Some(UndoNodeId(0))],
                active_tx: None,
                file_tier: LargeFileTier::ReadOnlyStreaming,
                streaming_view: Some(view),
            });
        }

        let mut buffer = Self::open_file(id, &path_buf, default_line_ending)?;
        buffer.file_tier = tier;
        Ok(buffer)
    }

    pub fn id(&self) -> BufferId {
        self.id
    }

    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_deref()
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn set_line_ending(&mut self, line_ending: LineEnding) {
        self.line_ending = line_ending;
    }

    pub fn file_tier(&self) -> LargeFileTier {
        self.file_tier
    }

    pub fn is_read_only(&self) -> bool {
        self.file_tier == LargeFileTier::ReadOnlyStreaming || self.streaming_view.is_some()
    }

    pub fn streaming_view(&self) -> Option<&Arc<StreamingFileView>> {
        self.streaming_view.as_ref()
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    pub fn len_bytes(&self) -> usize {
        if let Some(view) = &self.streaming_view {
            view.len_bytes()
        } else {
            self.rope.len_bytes()
        }
    }

    pub fn len_chars(&self) -> usize {
        if let Some(view) = &self.streaming_view {
            view.len_chars()
        } else {
            self.rope.len_chars()
        }
    }

    pub fn len_lines(&self) -> usize {
        self.total_lines_tiered()
    }

    pub fn total_lines_tiered(&self) -> usize {
        if let Some(view) = &self.streaming_view {
            view.len_lines()
        } else {
            self.rope.len_lines()
        }
    }

    pub fn line_without_ending_tiered(&self, line_idx: usize) -> Option<String> {
        if let Some(view) = &self.streaming_view {
            view.line_without_ending(line_idx)
        } else {
            let slice = self.rope.get_line(line_idx)?;
            let len = coords::line_len_chars_no_ending(&self.rope, line_idx)?;
            Some(slice.slice(0..len).to_string())
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len_bytes() == 0
    }

    pub fn selections(&self) -> &SelectionSet {
        &self.selections
    }

    pub fn primary_position(&self) -> Position {
        let head = self.selections.primary().head;
        coords::char_to_position(&self.rope, head).unwrap_or_default()
    }

    pub fn history(&self) -> &UndoTree {
        &self.history
    }

    pub fn is_dirty(&self) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.history.current_node_id() != self.saved_node || self.active_tx.is_some()
    }

    /// Returns a rope-backed snapshot of the in-memory buffer.
    ///
    /// Callers handling tiered files should prefer [`TextBuffer::text_snapshot`], as
    /// `ReadOnlyStreaming` buffers do not load file contents into the rope.
    pub fn snapshot(&self) -> BufferSnapshot {
        BufferSnapshot::new(
            self.id,
            self.revision,
            self.path.clone(),
            self.line_ending,
            self.rope.clone(),
        )
    }

    /// Returns a tier-aware [`TextSnapshot`] backed by [`StreamingFileView`] when in
    /// `ReadOnlyStreaming` mode, or by a [`BufferSnapshot`] otherwise.
    pub fn text_snapshot(&self) -> Arc<dyn TextSnapshot> {
        if let Some(view) = &self.streaming_view {
            Arc::clone(view) as Arc<dyn TextSnapshot>
        } else {
            Arc::new(self.snapshot()) as Arc<dyn TextSnapshot>
        }
    }

    pub fn save_to_writer(&self, writer: impl std::io::Write) -> Result<(), CoreError> {
        if self.is_read_only() {
            return Err(CoreError::ReadOnlyBuffer);
        }
        self.snapshot().write_to(writer)
    }

    pub fn save_to_path(&mut self, path: impl AsRef<Path>) -> Result<(), CoreError> {
        if self.is_read_only() {
            return Err(CoreError::ReadOnlyBuffer);
        }
        let path_buf = path.as_ref().to_path_buf();
        tracing::debug!(buffer_id = self.id.0, path = %path_buf.display(), "saving text buffer");
        let snapshot = self.snapshot();
        snapshot.write_to_path(&path_buf)?;
        self.mark_saved(Some(path_buf), snapshot.revision());
        Ok(())
    }

    fn record_revision_node(&mut self) {
        let idx = self.revision.0 as usize;
        if self.revision_nodes.len() <= idx {
            self.revision_nodes.resize(idx + 1, None);
        }
        self.revision_nodes[idx] = Some(self.history.current_node_id());
    }

    pub fn mark_saved(&mut self, path: Option<PathBuf>, saved_revision: Revision) {
        if let Some(path_buf) = path {
            self.path = Some(Arc::new(path_buf));
        }
        if self
            .last_saved_revision
            .is_some_and(|prev| saved_revision < prev)
        {
            return;
        }
        if let Some(Some(node_id)) = self
            .revision_nodes
            .get(saved_revision.0 as usize)
            .copied()
        {
            self.saved_node = node_id;
            self.last_saved_revision = Some(saved_revision);
        } else if saved_revision == self.revision && self.active_tx.is_none() {
            self.saved_node = self.history.current_node_id();
            self.last_saved_revision = Some(saved_revision);
        }
    }

    fn apply_raw_edits(&mut self, sorted_edits: &[TextEdit]) -> Result<(), CoreError> {
        let len_bytes = self.rope.len_bytes();
        for edit in sorted_edits {
            if edit.range.start > edit.range.end {
                return Err(CoreError::InvalidRange {
                    start: edit.range.start,
                    end: edit.range.end,
                });
            }
            if edit.range.end > len_bytes {
                return Err(CoreError::RangeOutOfBounds {
                    start: edit.range.start,
                    end: edit.range.end,
                    len_bytes,
                });
            }
            if !coords::is_char_boundary(&self.rope, edit.range.start) {
                return Err(CoreError::InvalidUtf8Boundary {
                    byte_idx: edit.range.start,
                });
            }
            if !coords::is_char_boundary(&self.rope, edit.range.end) {
                return Err(CoreError::InvalidUtf8Boundary {
                    byte_idx: edit.range.end,
                });
            }
        }

        for edit in sorted_edits.iter().rev() {
            let char_start = self.rope.byte_to_char(edit.range.start);
            let char_end = self.rope.byte_to_char(edit.range.end);
            if char_start < char_end {
                self.rope.remove(char_start..char_end);
            }
            if !edit.new_text.is_empty() {
                self.rope.insert(char_start, &edit.new_text);
            }
        }
        Ok(())
    }

    fn execute_edit_batch(
        &mut self,
        edits: Vec<TextEdit>,
        new_selections: Option<SelectionSet>,
        label: Option<String>,
    ) -> Result<(Revision, Vec<TextEdit>), CoreError> {
        if self.is_read_only() {
            return Err(CoreError::ReadOnlyBuffer);
        }
        if edits.is_empty() {
            return Ok((self.revision, Vec::new()));
        }

        let len_bytes = self.rope.len_bytes();
        let mut normalized: Vec<TextEdit> = Vec::with_capacity(edits.len());
        for edit in edits {
            if edit.range.start > edit.range.end {
                return Err(CoreError::InvalidRange {
                    start: edit.range.start,
                    end: edit.range.end,
                });
            }
            if edit.range.end > len_bytes {
                return Err(CoreError::RangeOutOfBounds {
                    start: edit.range.start,
                    end: edit.range.end,
                    len_bytes,
                });
            }
            if !coords::is_char_boundary(&self.rope, edit.range.start) {
                return Err(CoreError::InvalidUtf8Boundary {
                    byte_idx: edit.range.start,
                });
            }
            if !coords::is_char_boundary(&self.rope, edit.range.end) {
                return Err(CoreError::InvalidUtf8Boundary {
                    byte_idx: edit.range.end,
                });
            }
            normalized.push(TextEdit {
                range: edit.range,
                new_text: coords::normalize_crlf(&edit.new_text).into_owned(),
            });
        }

        normalized.sort_by_key(|e| (e.range.start, e.range.end));

        for pair in normalized.windows(2) {
            let a = &pair[0];
            let b = &pair[1];
            if a.range.end > b.range.start || (a.range == b.range && a.range.is_empty()) {
                return Err(CoreError::OverlappingEdits);
            }
        }

        if normalized
            .iter()
            .all(|e| e.range.is_empty() && e.new_text.is_empty())
        {
            return Ok((self.revision, Vec::new()));
        }

        let mut inverse_edits = Vec::with_capacity(normalized.len());
        let mut cumulative_delta: isize = 0;
        for edit in &normalized {
            let old_text = self.rope.byte_slice(edit.range.clone()).to_string();
            let new_start = (edit.range.start as isize + cumulative_delta) as usize;
            let new_end = new_start + edit.new_text.len();
            inverse_edits.push(TextEdit {
                range: new_start..new_end,
                new_text: old_text,
            });
            cumulative_delta +=
                edit.new_text.len() as isize - (edit.range.end - edit.range.start) as isize;
        }

        let selections_before = self.selections.clone();
        self.apply_raw_edits(&normalized)?;
        self.revision = Revision(self.revision.0 + 1);

        if let Some(mut sels) = new_selections {
            sels.normalize(self.rope.len_chars());
            self.selections = sels;
        } else {
            self.selections.normalize(self.rope.len_chars());
        }

        if let Some(tx) = self.active_tx.as_mut() {
            tx.forward_batches.push(normalized.clone());
            tx.inverse_batches.push(inverse_edits);
        } else {
            self.history.push(
                normalized.clone(),
                inverse_edits,
                selections_before,
                self.selections.clone(),
                label,
                self.revision,
            );
            self.record_revision_node();
        }

        tracing::trace!(
            buffer_id = self.id.0,
            revision = self.revision.0,
            edit_count = normalized.len(),
            "applied text edits"
        );
        Ok((self.revision, normalized))
    }

    pub fn apply_edits(&mut self, edits: Vec<TextEdit>) -> Result<Revision, CoreError> {
        let (revision, _) = self.execute_edit_batch(edits, None, None)?;
        Ok(revision)
    }

    pub fn apply_transaction(
        &mut self,
        edits: Vec<TextEdit>,
        label: Option<String>,
    ) -> Result<(Revision, Vec<TextEdit>), CoreError> {
        self.execute_edit_batch(edits, None, label)
    }

    pub fn begin_transaction(&mut self, label: Option<String>) -> Result<(), CoreError> {
        if self.is_read_only() {
            return Err(CoreError::ReadOnlyBuffer);
        }
        if self.active_tx.is_some() {
            return Err(CoreError::TransactionAlreadyActive);
        }
        self.active_tx = Some(ActiveTransaction {
            label,
            selections_before: self.selections.clone(),
            forward_batches: Vec::new(),
            inverse_batches: Vec::new(),
        });
        Ok(())
    }

    pub fn commit_transaction(&mut self) -> Result<Revision, CoreError> {
        if self.is_read_only() {
            return Err(CoreError::ReadOnlyBuffer);
        }
        let tx = self
            .active_tx
            .take()
            .ok_or(CoreError::NoActiveTransaction)?;
        if !tx.forward_batches.is_empty() {
            self.history.push_batches(
                tx.forward_batches,
                tx.inverse_batches,
                tx.selections_before,
                self.selections.clone(),
                tx.label,
                self.revision,
            );
            self.record_revision_node();
        }
        Ok(self.revision)
    }

    pub fn rollback_transaction(&mut self) -> Result<Revision, CoreError> {
        if self.is_read_only() {
            return Err(CoreError::ReadOnlyBuffer);
        }
        let tx = self
            .active_tx
            .take()
            .ok_or(CoreError::NoActiveTransaction)?;
        for batch in tx.inverse_batches.iter().rev() {
            self.apply_raw_edits(batch)?;
            self.revision = Revision(self.revision.0 + 1);
        }
        self.selections = tx.selections_before;
        self.selections.normalize(self.rope.len_chars());
        self.record_revision_node();
        Ok(self.revision)
    }

    pub fn insert_text(&mut self, text: &str) -> Result<(Revision, Vec<TextEdit>), CoreError> {
        if self.is_read_only() {
            return Err(CoreError::ReadOnlyBuffer);
        }
        let normalized_text = coords::normalize_crlf(text);
        let inserted_chars = normalized_text.chars().count();
        let mut edits = Vec::with_capacity(self.selections.len());
        let mut new_selections = Vec::with_capacity(self.selections.len());
        let mut char_delta: isize = 0;
        let primary_idx = self.selections.primary_index();

        for sel in self.selections.all() {
            let start_char = sel.start();
            let end_char = sel.end();
            let start_byte = self.rope.char_to_byte(start_char);
            let end_byte = self.rope.char_to_byte(end_char);
            edits.push(TextEdit {
                range: start_byte..end_byte,
                new_text: normalized_text.as_ref().to_string(),
            });

            let new_caret = ((start_char as isize + char_delta) as usize) + inserted_chars;
            new_selections.push(Selection::caret(new_caret));
            char_delta += inserted_chars as isize - (end_char - start_char) as isize;
        }

        let target_selections = SelectionSet::from_selections_with_primary(
            new_selections,
            primary_idx,
            usize::MAX,
        );
        self.execute_edit_batch(edits, Some(target_selections), Some("insert".to_string()))
    }

    pub fn insert_newline(&mut self) -> Result<(Revision, Vec<TextEdit>), CoreError> {
        self.insert_text("\n")
    }

    fn map_pos_after_deletions(
        pos: usize,
        merged: &[Range<usize>],
        prefix_deleted: &[usize],
    ) -> usize {
        let idx = merged.partition_point(|d| d.end <= pos);
        let deleted_before = prefix_deleted[idx];
        if let Some(d) = merged.get(idx)
            && d.start < pos
        {
            d.start - deleted_before
        } else {
            pos - deleted_before
        }
    }

    fn delete_char_ranges(
        &mut self,
        char_ranges: Vec<Range<usize>>,
        pre_edit_carets: Vec<usize>,
        label: &str,
    ) -> Result<(Revision, Vec<TextEdit>), CoreError> {
        if char_ranges.is_empty() {
            return Ok((self.revision, Vec::new()));
        }

        let mut sorted = char_ranges;
        sorted.sort_by_key(|r| (r.start, r.end));

        let mut merged: Vec<Range<usize>> = Vec::with_capacity(sorted.len());
        for r in sorted {
            if r.is_empty() {
                continue;
            }
            if let Some(prev) = merged.last_mut()
                && r.start <= prev.end
            {
                prev.end = prev.end.max(r.end);
                continue;
            }
            merged.push(r);
        }

        if merged.is_empty() {
            return Ok((self.revision, Vec::new()));
        }

        let mut edits = Vec::with_capacity(merged.len());
        let mut prefix_deleted = Vec::with_capacity(merged.len() + 1);
        prefix_deleted.push(0);

        for r in &merged {
            let start_byte = self.rope.char_to_byte(r.start);
            let end_byte = self.rope.char_to_byte(r.end);
            edits.push(TextEdit {
                range: start_byte..end_byte,
                new_text: String::new(),
            });
            let prev = *prefix_deleted.last().expect("prefix_deleted non-empty");
            prefix_deleted.push(prev + (r.end - r.start));
        }

        let primary_idx = self.selections.primary_index();
        let new_selections: Vec<Selection> = pre_edit_carets
            .into_iter()
            .map(|pos| {
                Selection::caret(Self::map_pos_after_deletions(
                    pos,
                    &merged,
                    &prefix_deleted,
                ))
            })
            .collect();

        let target_selections = SelectionSet::from_selections_with_primary(
            new_selections,
            primary_idx,
            usize::MAX,
        );
        self.execute_edit_batch(edits, Some(target_selections), Some(label.to_string()))
    }

    pub fn backspace(&mut self) -> Result<(Revision, Vec<TextEdit>), CoreError> {
        if self.is_read_only() {
            return Err(CoreError::ReadOnlyBuffer);
        }
        let mut char_ranges = Vec::with_capacity(self.selections.len());
        let mut pre_edit_carets = Vec::with_capacity(self.selections.len());
        for sel in self.selections.all() {
            if !sel.is_caret() {
                char_ranges.push(sel.range());
                pre_edit_carets.push(sel.start());
            } else if sel.start() > 0 {
                let target = sel.start() - 1;
                char_ranges.push(target..sel.start());
                pre_edit_carets.push(target);
            } else {
                pre_edit_carets.push(0);
            }
        }
        self.delete_char_ranges(char_ranges, pre_edit_carets, "backspace")
    }

    pub fn delete_forward(&mut self) -> Result<(Revision, Vec<TextEdit>), CoreError> {
        if self.is_read_only() {
            return Err(CoreError::ReadOnlyBuffer);
        }
        let max_char = self.rope.len_chars();
        let mut char_ranges = Vec::with_capacity(self.selections.len());
        let mut pre_edit_carets = Vec::with_capacity(self.selections.len());
        for sel in self.selections.all() {
            if !sel.is_caret() {
                char_ranges.push(sel.range());
                pre_edit_carets.push(sel.start());
            } else if sel.end() < max_char {
                char_ranges.push(sel.end()..(sel.end() + 1));
                pre_edit_carets.push(sel.end());
            } else {
                pre_edit_carets.push(max_char);
            }
        }
        self.delete_char_ranges(char_ranges, pre_edit_carets, "delete")
    }

    pub fn move_cursors(&mut self, motion: CursorMotion, extend: bool) {
        selection::apply_motion(&self.rope, &mut self.selections, motion, extend);
    }

    pub fn add_cursor(&mut self, pos: Position) {
        let char_idx = coords::clamp_position_to_char(&self.rope, pos);
        self.selections
            .add(Selection::caret(char_idx), self.rope.len_chars());
    }

    pub fn set_cursor(&mut self, pos: Position) {
        let char_idx = coords::clamp_position_to_char(&self.rope, pos);
        self.selections
            .set_single(Selection::caret(char_idx), self.rope.len_chars());
    }

    pub fn select_all(&mut self) {
        let max_char = self.rope.len_chars();
        self.selections
            .set_single(Selection::new(0, max_char), max_char);
    }

    pub fn undo(&mut self) -> Result<Option<(Revision, Vec<TextEdit>)>, CoreError> {
        if self.is_read_only() {
            return Err(CoreError::ReadOnlyBuffer);
        }
        if self.active_tx.is_some() {
            return Err(CoreError::TransactionAlreadyActive);
        }
        let Some((batches, restored_selections)) = self.history.undo() else {
            return Ok(None);
        };
        let batches_owned: Vec<Vec<TextEdit>> = batches.to_vec();
        let mut sels_owned = restored_selections.clone();

        let mut all_applied = Vec::new();
        for batch in batches_owned.iter().rev() {
            self.apply_raw_edits(batch)?;
            self.revision = Revision(self.revision.0 + 1);
            all_applied.extend(batch.iter().cloned());
        }
        sels_owned.normalize(self.rope.len_chars());
        self.selections = sels_owned;
        self.record_revision_node();
        Ok(Some((self.revision, all_applied)))
    }

    pub fn redo(&mut self) -> Result<Option<(Revision, Vec<TextEdit>)>, CoreError> {
        if self.is_read_only() {
            return Err(CoreError::ReadOnlyBuffer);
        }
        if self.active_tx.is_some() {
            return Err(CoreError::TransactionAlreadyActive);
        }
        let Some((batches, restored_selections)) = self.history.redo() else {
            return Ok(None);
        };
        let batches_owned: Vec<Vec<TextEdit>> = batches.to_vec();
        let mut sels_owned = restored_selections.clone();

        let mut all_applied = Vec::new();
        for batch in &batches_owned {
            self.apply_raw_edits(batch)?;
            self.revision = Revision(self.revision.0 + 1);
            all_applied.extend(batch.iter().cloned());
        }
        sels_owned.normalize(self.rope.len_chars());
        self.selections = sels_owned;
        self.record_revision_node();
        Ok(Some((self.revision, all_applied)))
    }

    pub fn redo_branch(
        &mut self,
        branch_idx: usize,
    ) -> Result<Option<(Revision, Vec<TextEdit>)>, CoreError> {
        if self.is_read_only() {
            return Err(CoreError::ReadOnlyBuffer);
        }
        if self.active_tx.is_some() {
            return Err(CoreError::TransactionAlreadyActive);
        }
        self.history.select_branch(branch_idx)?;
        self.redo()
    }
}

/// Thread-safe buffer store implementing `seef_api::BufferReader` for Phase 2 AI and plugin hooks.
#[derive(Default)]
pub struct BufferStore {
    buffers: RwLock<HashMap<BufferId, TextBuffer>>,
}

impl BufferStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, buffer: TextBuffer) {
        self.buffers
            .write()
            .expect("buffer store poisoned")
            .insert(buffer.id(), buffer);
    }

    pub fn remove(&self, id: BufferId) -> Option<TextBuffer> {
        self.buffers
            .write()
            .expect("buffer store poisoned")
            .remove(&id)
    }
}

impl BufferReader for BufferStore {
    fn open_buffers(&self) -> Vec<(BufferId, Option<PathBuf>)> {
        let map = self.buffers.read().expect("buffer store poisoned");
        let mut entries: Vec<(BufferId, Option<PathBuf>)> = map
            .iter()
            .map(|(&id, buf)| (id, buf.path().cloned()))
            .collect();
        entries.sort_by_key(|(id, _)| *id);
        entries
    }

    fn snapshot(&self, id: BufferId) -> Option<Arc<dyn TextSnapshot>> {
        let map = self.buffers.read().expect("buffer store poisoned");
        map.get(&id).map(TextBuffer::text_snapshot)
    }

    fn apply_edits(&self, id: BufferId, edits: Vec<TextEdit>) -> anyhow::Result<Revision> {
        let mut map = self.buffers.write().expect("buffer store poisoned");
        let buf = map
            .get_mut(&id)
            .ok_or_else(|| anyhow::anyhow!("buffer {} not found", id.0))?;
        let revision = buf.apply_edits(edits)?;
        Ok(revision)
    }
}
