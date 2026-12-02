use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Mutex;

use seef_api::{BufferId, LineEnding, Revision, TextSnapshot};

use crate::CoreError;

/// Default I/O chunk size (64 KiB) used for OS-agnostic streaming file indexing and reads.
pub const DEFAULT_STREAM_CHUNK_BYTES: usize = 64 * 1024;
/// Number of lines between sparse byte-offset checkpoints in [`StreamingFileView`].
pub const STREAM_CHECKPOINT_STRIDE: usize = 64;
/// Maximum bytes materialized for a single line read to prevent OOM on giant minified lines.
pub const MAX_STREAM_LINE_BYTES: usize = 1024 * 1024;
/// Maximum bytes materialized for a single slice or `text()` call on a streaming view.
pub const MAX_STREAM_SLICE_BYTES: usize = 16 * 1024 * 1024;

/// OS-agnostic, read-only streaming view over a large file using sparse line checkpoints.
#[derive(Debug)]
pub struct StreamingFileView {
    id: BufferId,
    path: PathBuf,
    file: Mutex<File>,
    byte_len: u64,
    char_len: usize,
    total_lines: usize,
    line_ending: LineEnding,
    chunk_bytes: usize,
    checkpoints: Vec<u64>,
}

impl StreamingFileView {
    /// Opens a file with the default 64 KiB chunk size and builds sparse line checkpoints.
    pub fn open(id: BufferId, path: PathBuf) -> Result<Self, CoreError> {
        Self::open_with_chunk_size(id, path, DEFAULT_STREAM_CHUNK_BYTES)
    }

    /// Opens a file and indexes sparse line-start checkpoints in chunks of `chunk_bytes`.
    pub fn open_with_chunk_size(
        id: BufferId,
        path: PathBuf,
        chunk_bytes: usize,
    ) -> Result<Self, CoreError> {
        let chunk_bytes = chunk_bytes.max(1);
        let mut file = File::open(&path)?;
        let byte_len = file.metadata()?.len();

        let mut buf = vec![0u8; chunk_bytes];
        let mut checkpoints = vec![0u64];
        let mut line_count: usize = 1;
        let mut offset: u64 = 0;
        let mut crlf_count: usize = 0;
        let mut lf_count: usize = 0;
        let mut prev_was_cr = false;
        let mut char_len: usize = 0;
        let mut utf8_carry: Vec<u8> = Vec::with_capacity(4);

        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];

            for (i, &b) in chunk.iter().enumerate() {
                if b == b'\n' {
                    if prev_was_cr {
                        crlf_count += 1;
                    } else {
                        lf_count += 1;
                    }
                    let next_line_start = offset + (i as u64) + 1;
                    if line_count.is_multiple_of(STREAM_CHECKPOINT_STRIDE) {
                        checkpoints.push(next_line_start);
                    }
                    line_count += 1;
                    prev_was_cr = false;
                } else {
                    prev_was_cr = b == b'\r';
                }
            }

            char_len += count_chars_streaming(&mut utf8_carry, chunk);
            offset += n as u64;
        }

        if !utf8_carry.is_empty() {
            char_len += String::from_utf8_lossy(&utf8_carry).chars().count();
            utf8_carry.clear();
        }

        let line_ending = if crlf_count > 0 && crlf_count >= lf_count {
            LineEnding::CrLf
        } else {
            LineEnding::Lf
        };

        Ok(Self {
            id,
            path,
            file: Mutex::new(file),
            byte_len,
            char_len,
            total_lines: line_count,
            line_ending,
            chunk_bytes,
            checkpoints,
        })
    }

    pub fn id(&self) -> BufferId {
        self.id
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    pub fn chunk_bytes(&self) -> usize {
        self.chunk_bytes
    }

    pub fn checkpoint_count(&self) -> usize {
        self.checkpoints.len()
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn len_bytes_u64(&self) -> u64 {
        self.byte_len
    }

    pub fn len_bytes(&self) -> usize {
        usize::try_from(self.byte_len).unwrap_or(usize::MAX)
    }

    pub fn len_chars(&self) -> usize {
        self.char_len
    }

    pub fn len_lines(&self) -> usize {
        self.total_lines
    }

    pub fn is_empty(&self) -> bool {
        self.byte_len == 0
    }

    /// Reads line `line_idx` without its trailing line ending by seeking to the nearest checkpoint.
    pub fn line_without_ending(&self, line_idx: usize) -> Option<String> {
        if line_idx >= self.total_lines {
            return None;
        }

        let cp_idx = line_idx / STREAM_CHECKPOINT_STRIDE;
        let start_line = cp_idx * STREAM_CHECKPOINT_STRIDE;
        let start_offset = self.checkpoints[cp_idx];
        let mut lines_to_skip = line_idx - start_line;

        let mut file = self.file.lock().ok()?;
        file.seek(SeekFrom::Start(start_offset)).ok()?;

        let mut chunk = vec![0u8; self.chunk_bytes];
        let mut line_bytes = Vec::new();
        let mut hit_newline = false;
        let mut capped = false;

        while !hit_newline && !capped {
            let n = file.read(&mut chunk).ok()?;
            if n == 0 {
                break;
            }
            let slice = &chunk[..n];
            let mut pos = 0usize;

            if lines_to_skip > 0 {
                for (i, &b) in slice.iter().enumerate() {
                    if b == b'\n' {
                        lines_to_skip -= 1;
                        if lines_to_skip == 0 {
                            pos = i + 1;
                            break;
                        }
                    }
                }
                if lines_to_skip > 0 {
                    continue;
                }
            }

            let remaining = &slice[pos..];
            if let Some(nl_rel) = remaining.iter().position(|&b| b == b'\n') {
                let space = MAX_STREAM_LINE_BYTES.saturating_sub(line_bytes.len());
                let take = space.min(nl_rel);
                line_bytes.extend_from_slice(&remaining[..take]);
                if take < nl_rel {
                    capped = true;
                }
                hit_newline = true;
            } else {
                let space = MAX_STREAM_LINE_BYTES.saturating_sub(line_bytes.len());
                if remaining.len() >= space {
                    line_bytes.extend_from_slice(&remaining[..space]);
                    capped = true;
                } else {
                    line_bytes.extend_from_slice(remaining);
                }
            }
        }

        if capped {
            trim_incomplete_utf8_tail(&mut line_bytes);
        } else if line_bytes.last() == Some(&b'\r') {
            line_bytes.pop();
        }

        Some(String::from_utf8_lossy(&line_bytes).into_owned())
    }

    /// Reads an arbitrary byte range safely across chunk boundaries and decodes with lossy UTF-8.
    pub fn slice_bytes_lossy(&self, range: Range<usize>) -> Option<String> {
        if range.start > range.end {
            return None;
        }
        let start_u64 = u64::try_from(range.start).ok()?;
        let end_u64 = u64::try_from(range.end).ok()?;
        if end_u64 > self.byte_len {
            return None;
        }
        let len = range.end - range.start;
        if len == 0 {
            return Some(String::new());
        }
        if len > MAX_STREAM_SLICE_BYTES {
            return None;
        }

        let mut file = self.file.lock().ok()?;
        file.seek(SeekFrom::Start(start_u64)).ok()?;

        let mut bytes = Vec::with_capacity(len);
        let mut chunk = vec![0u8; self.chunk_bytes.min(len)];
        let mut remaining = len;
        while remaining > 0 {
            let to_read = chunk.len().min(remaining);
            let n = file.read(&mut chunk[..to_read]).ok()?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..n]);
            remaining -= n;
        }

        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

impl TextSnapshot for StreamingFileView {
    fn buffer_id(&self) -> BufferId {
        self.id
    }

    fn revision(&self) -> Revision {
        Revision(0)
    }

    fn path(&self) -> Option<&PathBuf> {
        Some(&self.path)
    }

    fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    fn len_bytes(&self) -> usize {
        self.len_bytes()
    }

    fn len_chars(&self) -> usize {
        self.char_len
    }

    fn len_lines(&self) -> usize {
        self.total_lines
    }

    fn line_str(&self, line_idx: usize) -> Option<String> {
        self.line_without_ending(line_idx)
    }

    fn text(&self) -> String {
        let capped_len = self.len_bytes().min(MAX_STREAM_SLICE_BYTES);
        self.slice_bytes_lossy(0..capped_len).unwrap_or_default()
    }

    fn byte_slice_string(&self, range: Range<usize>) -> Option<String> {
        self.slice_bytes_lossy(range)
    }
}

fn decode_utf8_prefix_count(bytes: &[u8]) -> (usize, usize, bool) {
    let mut idx = 0usize;
    let mut chars = 0usize;
    while idx < bytes.len() {
        match std::str::from_utf8(&bytes[idx..]) {
            Ok(s) => {
                chars += s.chars().count();
                return (bytes.len(), chars, false);
            }
            Err(err) => {
                let valid = err.valid_up_to();
                if valid > 0 {
                    if let Ok(s) = std::str::from_utf8(&bytes[idx..idx + valid]) {
                        chars += s.chars().count();
                    }
                    idx += valid;
                }
                match err.error_len() {
                    Some(bad_len) => {
                        chars += 1;
                        idx += bad_len;
                    }
                    None => {
                        return (idx, chars, true);
                    }
                }
            }
        }
    }
    (idx, chars, false)
}

fn count_chars_streaming(carry: &mut Vec<u8>, mut chunk: &[u8]) -> usize {
    let mut chars = 0usize;
    while !carry.is_empty() && !chunk.is_empty() {
        carry.push(chunk[0]);
        chunk = &chunk[1..];
        let (consumed, count, incomplete) = decode_utf8_prefix_count(carry);
        chars += count;
        if consumed > 0 {
            carry.drain(..consumed);
        }
        if !incomplete && carry.is_empty() {
            break;
        }
    }
    if !carry.is_empty() {
        return chars;
    }
    let (consumed, count, incomplete) = decode_utf8_prefix_count(chunk);
    chars += count;
    if incomplete {
        carry.extend_from_slice(&chunk[consumed..]);
    }
    chars
}

fn trim_incomplete_utf8_tail(bytes: &mut Vec<u8>) {
    let tail_start = bytes.len().saturating_sub(4);
    let check_from = (tail_start..bytes.len())
        .find(|&i| (bytes[i] & 0xC0) != 0x80)
        .unwrap_or(bytes.len());
    if let Err(err) = std::str::from_utf8(&bytes[check_from..])
        && err.error_len().is_none()
    {
        bytes.truncate(check_from + err.valid_up_to());
    }
}
