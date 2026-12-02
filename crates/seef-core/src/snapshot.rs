use std::fs::File;
use std::io::{BufWriter, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ropey::Rope;
use seef_api::{BufferId, LineEnding, Position, Revision, TextSnapshot};

use crate::{CoreError, coords};

#[derive(Debug, Clone)]
pub struct BufferSnapshot {
    id: BufferId,
    revision: Revision,
    path: Option<Arc<PathBuf>>,
    line_ending: LineEnding,
    rope: Rope,
}

impl BufferSnapshot {
    pub(crate) fn new(
        id: BufferId,
        revision: Revision,
        path: Option<Arc<PathBuf>>,
        line_ending: LineEnding,
        rope: Rope,
    ) -> Self {
        Self {
            id,
            revision,
            path,
            line_ending,
            rope,
        }
    }

    pub fn id(&self) -> BufferId {
        self.id
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_deref()
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    pub fn is_empty(&self) -> bool {
        self.rope.len_bytes() == 0
    }

    pub fn line(&self, line_idx: usize) -> Option<ropey::RopeSlice<'_>> {
        self.rope.get_line(line_idx)
    }

    pub fn line_without_ending(&self, line_idx: usize) -> Option<String> {
        let slice = self.rope.get_line(line_idx)?;
        let len = coords::line_len_chars_no_ending(&self.rope, line_idx)?;
        Some(slice.slice(0..len).to_string())
    }

    pub fn line_string(&self, line_idx: usize) -> Option<String> {
        self.rope.get_line(line_idx).map(|s| s.to_string())
    }

    pub fn slice_bytes(&self, range: Range<usize>) -> Result<String, CoreError> {
        if range.start > range.end {
            return Err(CoreError::InvalidRange {
                start: range.start,
                end: range.end,
            });
        }
        if range.end > self.rope.len_bytes() {
            return Err(CoreError::RangeOutOfBounds {
                start: range.start,
                end: range.end,
                len_bytes: self.rope.len_bytes(),
            });
        }
        if !coords::is_char_boundary(&self.rope, range.start) {
            return Err(CoreError::InvalidUtf8Boundary {
                byte_idx: range.start,
            });
        }
        if !coords::is_char_boundary(&self.rope, range.end) {
            return Err(CoreError::InvalidUtf8Boundary {
                byte_idx: range.end,
            });
        }
        Ok(self.rope.byte_slice(range).to_string())
    }

    pub fn position_to_char(&self, pos: Position) -> Result<usize, CoreError> {
        coords::position_to_char(&self.rope, pos)
    }

    pub fn char_to_position(&self, char_idx: usize) -> Result<Position, CoreError> {
        coords::char_to_position(&self.rope, char_idx)
    }

    pub fn position_to_byte(&self, pos: Position) -> Result<usize, CoreError> {
        coords::position_to_byte(&self.rope, pos)
    }

    pub fn byte_to_position(&self, byte_idx: usize) -> Result<Position, CoreError> {
        coords::byte_to_position(&self.rope, byte_idx)
    }

    pub fn write_to<W: Write>(&self, mut writer: W) -> Result<(), CoreError> {
        match self.line_ending {
            LineEnding::Lf => {
                for chunk in self.rope.chunks() {
                    writer.write_all(chunk.as_bytes())?;
                }
            }
            LineEnding::CrLf => {
                for chunk in self.rope.chunks() {
                    let mut first = true;
                    for part in chunk.split('\n') {
                        if !first {
                            writer.write_all(b"\r\n")?;
                        }
                        first = false;
                        writer.write_all(part.as_bytes())?;
                    }
                }
            }
        }
        writer.flush()?;
        Ok(())
    }

    pub fn write_to_path(&self, path: impl AsRef<Path>) -> Result<(), CoreError> {
        let file = File::create(path.as_ref())?;
        let writer = BufWriter::new(file);
        self.write_to(writer)
    }
}

impl TextSnapshot for BufferSnapshot {
    fn buffer_id(&self) -> BufferId {
        self.id
    }

    fn revision(&self) -> Revision {
        self.revision
    }

    fn path(&self) -> Option<&PathBuf> {
        self.path.as_deref()
    }

    fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    fn line_str(&self, line_idx: usize) -> Option<String> {
        self.line_without_ending(line_idx)
    }

    fn text(&self) -> String {
        self.rope.to_string()
    }

    fn byte_slice_string(&self, range: Range<usize>) -> Option<String> {
        self.slice_bytes(range).ok()
    }
}
