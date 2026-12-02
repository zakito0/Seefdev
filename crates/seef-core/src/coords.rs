use std::borrow::Cow;

use ropey::{Rope, RopeBuilder};
use seef_api::{LineEnding, Position};

use crate::CoreError;

pub fn is_char_boundary(rope: &Rope, byte_idx: usize) -> bool {
    if byte_idx > rope.len_bytes() {
        return false;
    }
    rope.try_byte_to_char(byte_idx)
        .map(|char_idx| rope.char_to_byte(char_idx) == byte_idx)
        .unwrap_or(false)
}

const fn is_line_break_char(ch: char) -> bool {
    matches!(
        ch,
        '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

pub fn line_len_chars_no_ending(rope: &Rope, line_idx: usize) -> Option<usize> {
    let line = rope.get_line(line_idx)?;
    let mut len = line.len_chars();
    if len > 0 {
        let last = line.char(len - 1);
        if last == '\n' {
            len -= 1;
            if len > 0 && line.char(len - 1) == '\r' {
                len -= 1;
            }
        } else if is_line_break_char(last) {
            len -= 1;
        }
    }
    Some(len)
}

pub fn position_to_char(rope: &Rope, pos: Position) -> Result<usize, CoreError> {
    let line_len = line_len_chars_no_ending(rope, pos.line).ok_or(CoreError::PositionOutOfBounds {
        line: pos.line,
        col: pos.col,
    })?;
    if pos.col > line_len {
        return Err(CoreError::PositionOutOfBounds {
            line: pos.line,
            col: pos.col,
        });
    }
    let line_start = rope
        .try_line_to_char(pos.line)
        .map_err(|_| CoreError::PositionOutOfBounds {
            line: pos.line,
            col: pos.col,
        })?;
    Ok(line_start + pos.col)
}

pub fn clamp_position_to_char(rope: &Rope, pos: Position) -> usize {
    let total_lines = rope.len_lines().max(1);
    let line = pos.line.min(total_lines - 1);
    let line_len = line_len_chars_no_ending(rope, line).unwrap_or(0);
    let col = pos.col.min(line_len);
    let line_start = rope.try_line_to_char(line).unwrap_or(0);
    (line_start + col).min(rope.len_chars())
}

pub fn char_to_position(rope: &Rope, char_idx: usize) -> Result<Position, CoreError> {
    if char_idx > rope.len_chars() {
        return Err(CoreError::PositionOutOfBounds {
            line: rope.len_lines(),
            col: char_idx,
        });
    }
    let line = rope.char_to_line(char_idx);
    let line_start = rope.line_to_char(line);
    let max_col = line_len_chars_no_ending(rope, line).unwrap_or(0);
    let col = (char_idx - line_start).min(max_col);
    Ok(Position { line, col })
}

pub fn position_to_byte(rope: &Rope, pos: Position) -> Result<usize, CoreError> {
    let char_idx = position_to_char(rope, pos)?;
    Ok(rope.char_to_byte(char_idx))
}

pub fn byte_to_position(rope: &Rope, byte_idx: usize) -> Result<Position, CoreError> {
    if byte_idx > rope.len_bytes() {
        return Err(CoreError::RangeOutOfBounds {
            start: byte_idx,
            end: byte_idx,
            len_bytes: rope.len_bytes(),
        });
    }
    if !is_char_boundary(rope, byte_idx) {
        return Err(CoreError::InvalidUtf8Boundary { byte_idx });
    }
    let char_idx = rope.byte_to_char(byte_idx);
    char_to_position(rope, char_idx)
}

pub fn detect_line_ending(bytes: &[u8], default: LineEnding) -> LineEnding {
    let mut crlf_count = 0usize;
    let mut lf_count = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            crlf_count += 1;
            i += 2;
        } else if bytes[i] == b'\n' {
            lf_count += 1;
            i += 1;
        } else {
            i += 1;
        }
    }

    if crlf_count > 0 && crlf_count >= lf_count {
        LineEnding::CrLf
    } else if lf_count > 0 {
        LineEnding::Lf
    } else {
        default
    }
}

pub fn normalize_crlf(text: &str) -> Cow<'_, str> {
    if !text.contains("\r\n") {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.replace("\r\n", "\n"))
    }
}

pub fn build_normalized_rope(text: &str, default: LineEnding) -> (Rope, LineEnding) {
    let line_ending = detect_line_ending(text.as_bytes(), default);
    if !text.contains("\r\n") {
        return (Rope::from_str(text), line_ending);
    }

    let mut builder = RopeBuilder::new();
    let mut first = true;
    for segment in text.split("\r\n") {
        if !first {
            builder.append("\n");
        }
        first = false;
        builder.append(segment);
    }
    (builder.finish(), line_ending)
}
