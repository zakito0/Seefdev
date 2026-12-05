use std::ops::Range;

use ropey::Rope;

use crate::coords;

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
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
    pub preferred_col: Option<usize>,
}

impl Selection {
    pub const fn caret(pos: usize) -> Self {
        Self {
            anchor: pos,
            head: pos,
            preferred_col: None,
        }
    }

    pub const fn new(anchor: usize, head: usize) -> Self {
        Self {
            anchor,
            head,
            preferred_col: None,
        }
    }

    pub const fn start(self) -> usize {
        if self.anchor <= self.head {
            self.anchor
        } else {
            self.head
        }
    }

    pub const fn end(self) -> usize {
        if self.anchor >= self.head {
            self.anchor
        } else {
            self.head
        }
    }

    pub const fn range(self) -> Range<usize> {
        self.start()..self.end()
    }

    pub const fn is_caret(self) -> bool {
        self.anchor == self.head
    }

    pub const fn is_reversed(self) -> bool {
        self.head < self.anchor
    }

    pub fn merge_with(self, other: Self) -> Self {
        let start = self.start().min(other.start());
        let end = self.end().max(other.end());
        if self.is_reversed() {
            Self {
                anchor: end,
                head: start,
                preferred_col: None,
            }
        } else {
            Self {
                anchor: start,
                head: end,
                preferred_col: None,
            }
        }
    }
}

#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct SelectionSet {
    selections: Vec<Selection>,
    primary_index: usize,
}

impl Default for SelectionSet {
    fn default() -> Self {
        Self {
            selections: vec![Selection::caret(0)],
            primary_index: 0,
        }
    }
}

impl SelectionSet {
    pub fn single(selection: Selection) -> Self {
        Self {
            selections: vec![selection],
            primary_index: 0,
        }
    }

    pub fn from_selections(selections: Vec<Selection>, max_char: usize) -> Self {
        Self::from_selections_with_primary(selections, 0, max_char)
    }

    pub fn from_selections_with_primary(
        selections: Vec<Selection>,
        primary_index: usize,
        max_char: usize,
    ) -> Self {
        if selections.is_empty() {
            return Self::default();
        }
        let mut set = Self {
            selections,
            primary_index,
        };
        set.normalize(max_char);
        set
    }

    pub fn all(&self) -> &[Selection] {
        &self.selections
    }

    pub fn all_mut(&mut self) -> &mut [Selection] {
        &mut self.selections
    }

    pub fn primary(&self) -> &Selection {
        &self.selections[self.primary_index]
    }

    pub fn primary_index(&self) -> usize {
        self.primary_index
    }

    pub fn len(&self) -> usize {
        self.selections.len()
    }

    pub fn is_empty(&self) -> bool {
        self.selections.is_empty()
    }

    pub fn add(&mut self, selection: Selection, max_char: usize) {
        self.selections.push(selection);
        self.primary_index = self.selections.len() - 1;
        self.normalize(max_char);
    }

    pub fn set_single(&mut self, selection: Selection, max_char: usize) {
        self.selections.clear();
        self.selections.push(selection);
        self.primary_index = 0;
        self.normalize(max_char);
    }

    pub fn normalize(&mut self, max_char: usize) {
        if self.selections.is_empty() {
            self.selections.push(Selection::caret(0));
            self.primary_index = 0;
            return;
        }

        let primary_idx = self.primary_index.min(self.selections.len() - 1);
        let mut tagged: Vec<(Selection, bool)> = self
            .selections
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let clamped = Selection {
                    anchor: s.anchor.min(max_char),
                    head: s.head.min(max_char),
                    preferred_col: s.preferred_col,
                };
                (clamped, i == primary_idx)
            })
            .collect();

        tagged.sort_by_key(|(s, _)| (s.start(), s.end()));

        let mut merged: Vec<(Selection, bool)> = Vec::with_capacity(tagged.len());
        for (curr, is_primary) in tagged {
            if let Some((prev, prev_primary)) = merged.last_mut() {
                let should_merge = if prev.is_caret() && curr.is_caret() {
                    prev.start() == curr.start()
                } else if curr.is_caret() {
                    curr.start() >= prev.start() && curr.start() < prev.end()
                } else if prev.is_caret() {
                    prev.start() >= curr.start() && prev.start() < curr.end()
                } else {
                    curr.start() < prev.end()
                };

                if should_merge {
                    *prev = prev.merge_with(curr);
                    *prev_primary = *prev_primary || is_primary;
                    continue;
                }
            }
            merged.push((curr, is_primary));
        }

        let mut new_primary = 0usize;
        self.selections.clear();
        for (i, (sel, is_primary)) in merged.into_iter().enumerate() {
            if is_primary {
                new_primary = i;
            }
            self.selections.push(sel);
        }
        self.primary_index = new_primary;
    }
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum CursorMotion {
    Left,
    Right,
    Up,
    Down,
    LineStart,
    LineEnd,
    DocumentStart,
    DocumentEnd,
    PageUp(usize),
    PageDown(usize),
    WordLeft,
    WordRight,
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn move_vertical(rope: &Rope, sel: Selection, delta_lines: isize) -> (usize, Option<usize>) {
    let total_lines = rope.len_lines().max(1);
    let current_pos = coords::char_to_position(rope, sel.head).unwrap_or_default();
    let target_col = sel.preferred_col.unwrap_or(current_pos.col);
    let target_line = (current_pos.line as isize + delta_lines)
        .clamp(0, (total_lines - 1) as isize) as usize;
    let max_col = coords::line_len_chars_no_ending(rope, target_line).unwrap_or(0);
    let line_start = rope.try_line_to_char(target_line).unwrap_or(0);
    (line_start + target_col.min(max_col), Some(target_col))
}

fn move_word_left(rope: &Rope, head: usize) -> usize {
    if head == 0 {
        return 0;
    }
    let mut idx = head;
    while idx > 0 {
        let ch = rope.char(idx - 1);
        if !ch.is_whitespace() {
            break;
        }
        idx -= 1;
    }
    if idx == 0 {
        return 0;
    }
    let word = is_word_char(rope.char(idx - 1));
    while idx > 0 {
        let ch = rope.char(idx - 1);
        if ch.is_whitespace() || is_word_char(ch) != word {
            break;
        }
        idx -= 1;
    }
    idx
}

fn move_word_right(rope: &Rope, head: usize) -> usize {
    let len = rope.len_chars();
    if head >= len {
        return len;
    }
    let mut idx = head;
    let first = rope.char(idx);
    if !first.is_whitespace() {
        let word = is_word_char(first);
        while idx < len {
            let ch = rope.char(idx);
            if ch.is_whitespace() || is_word_char(ch) != word {
                break;
            }
            idx += 1;
        }
    }
    while idx < len {
        let ch = rope.char(idx);
        if !ch.is_whitespace() {
            break;
        }
        idx += 1;
    }
    idx
}

pub fn apply_motion(
    rope: &Rope,
    selections: &mut SelectionSet,
    motion: CursorMotion,
    extend: bool,
) {
    let max_char = rope.len_chars();
    for sel in selections.all_mut() {
        let (new_head, new_pref) = match motion {
            CursorMotion::Left => {
                if !extend && !sel.is_caret() {
                    (sel.start(), None)
                } else {
                    (sel.head.saturating_sub(1), None)
                }
            }
            CursorMotion::Right => {
                if !extend && !sel.is_caret() {
                    (sel.end(), None)
                } else {
                    ((sel.head + 1).min(max_char), None)
                }
            }
            CursorMotion::Up => move_vertical(rope, *sel, -1),
            CursorMotion::Down => move_vertical(rope, *sel, 1),
            CursorMotion::PageUp(lines) => move_vertical(rope, *sel, -(lines as isize)),
            CursorMotion::PageDown(lines) => move_vertical(rope, *sel, lines as isize),
            CursorMotion::LineStart => {
                let line = rope.char_to_line(sel.head.min(max_char));
                (rope.line_to_char(line), None)
            }
            CursorMotion::LineEnd => {
                let line = rope.char_to_line(sel.head.min(max_char));
                let line_start = rope.line_to_char(line);
                let line_len = coords::line_len_chars_no_ending(rope, line).unwrap_or(0);
                (line_start + line_len, None)
            }
            CursorMotion::DocumentStart => (0, None),
            CursorMotion::DocumentEnd => (max_char, None),
            CursorMotion::WordLeft => (move_word_left(rope, sel.head), None),
            CursorMotion::WordRight => (move_word_right(rope, sel.head), None),
        };

        sel.head = new_head;
        sel.preferred_col = new_pref;
        if !extend {
            sel.anchor = new_head;
        }
    }
    selections.normalize(max_char);
}
