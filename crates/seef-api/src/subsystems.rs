use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::{BufferId, ColorToken, LineEnding, Position, Revision, TextEdit, Theme};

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
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
    Hint,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Diagnostic {
    pub range: Range<Position>,
    pub severity: DiagnosticSeverity,
    pub message: String,
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CompletionItem {
    pub label: String,
    pub detail: Option<String>,
    pub insert_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HoverInfo {
    pub contents: String,
    pub range: Option<Range<Position>>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Location {
    pub path: PathBuf,
    pub range: Range<Position>,
}

/// UI-agnostic, `ropey`-free immutable buffer snapshot view (also used by Phase 2 AI hooks).
pub trait TextSnapshot: Send + Sync {
    fn buffer_id(&self) -> BufferId;
    fn revision(&self) -> Revision;
    fn path(&self) -> Option<&PathBuf>;
    fn line_ending(&self) -> LineEnding;
    fn len_bytes(&self) -> usize;
    fn len_chars(&self) -> usize;
    fn len_lines(&self) -> usize;
    fn line_str(&self, line_idx: usize) -> Option<String>;
    fn text(&self) -> String;
    fn byte_slice_string(&self, range: Range<usize>) -> Option<String>;
}

/// Phase 2 AI & plugin buffer inspection/edit hook without touching `seef-ui` or `seef-core` internals.
pub trait BufferReader: Send + Sync {
    fn open_buffers(&self) -> Vec<(BufferId, Option<PathBuf>)>;
    fn snapshot(&self, id: BufferId) -> Option<Arc<dyn TextSnapshot>>;
    fn apply_edits(&self, id: BufferId, edits: Vec<TextEdit>) -> anyhow::Result<Revision>;
}

pub trait Renderer: Send + Sync {
    fn request_redraw(&self, buffer_id: Option<BufferId>);
    fn set_theme(&self, theme: Theme);
}

pub trait LspProvider: Send + Sync {
    fn diagnostics(&self, id: BufferId) -> Vec<Diagnostic>;
    fn all_diagnostics(&self) -> Vec<(BufferId, Vec<Diagnostic>)>;
    fn notify_buffer_opened(&self, id: BufferId, path: PathBuf, text: String);
    fn notify_buffer_changed(&self, id: BufferId, revision: Revision, text: String);
    fn notify_buffer_saved(&self, id: BufferId, path: PathBuf);
    fn notify_buffer_closed(&self, id: BufferId);
    fn hover(&self, id: BufferId, pos: Position) -> anyhow::Result<Option<HoverInfo>>;
    fn goto_definition(&self, id: BufferId, pos: Position) -> anyhow::Result<Vec<Location>>;
    fn completions(&self, id: BufferId, pos: Position) -> anyhow::Result<Vec<CompletionItem>>;
    fn active_servers(&self) -> Vec<String>;
    fn register_server_spec(&self, _spec: crate::DynamicLspRegistration) {}
    fn unregister_server_spec(&self, _language_id: &str) {}
    fn add_executable_search_dir(&self, _dir: PathBuf) {}
}

pub trait PluginHost: Send + Sync {
    fn load_plugin(&self, wasm_path: PathBuf) -> anyhow::Result<String>;
    fn unload_plugin(&self, plugin_id: &str) -> anyhow::Result<()>;
    fn loaded_plugins(&self) -> Vec<String>;
    fn registered_commands(&self) -> Vec<String>;
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HighlightSpan {
    pub range: Range<usize>, // UTF-8 byte range in buffer
    pub token: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FoldRange {
    pub start_line: usize,
    pub end_line: usize,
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
pub enum SymbolKind {
    Function,
    Method,
    Struct,
    Enum,
    Trait,
    Class,
    Interface,
    Module,
    Constant,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DocumentSymbol {
    pub name: String,
    pub kind: SymbolKind,
    pub range: Range<Position>,
    pub children: Vec<DocumentSymbol>,
}

pub trait SyntaxProvider: Send + Sync {
    fn language_for_path(&self, path: &Path) -> Option<String>;
    fn highlight_buffer(
        &self,
        id: BufferId,
        revision: Revision,
        path: Option<&Path>,
        text: &str,
    ) -> Vec<HighlightSpan>;
    fn folding_ranges(
        &self,
        id: BufferId,
        revision: Revision,
        path: Option<&Path>,
        text: &str,
    ) -> Vec<FoldRange>;
    fn document_symbols(
        &self,
        _id: BufferId,
        _revision: Revision,
        _path: Option<&Path>,
        _text: &str,
    ) -> Vec<DocumentSymbol> {
        Vec::new()
    }
    fn on_buffer_edited(
        &self,
        id: BufferId,
        old_revision: Revision,
        new_revision: Revision,
        path: Option<&Path>,
        edits: &[TextEdit],
        new_text: &str,
    );
    fn clear_buffer(&self, id: BufferId);
    fn register_dynamic_language(
        &self,
        _reg: crate::DynamicLanguageRegistration,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    fn unregister_dynamic_language(&self, _language_id: &str) {}
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileEntry {
    pub path: PathBuf,
    pub relative_path: PathBuf,
    pub is_dir: bool,
    pub depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SearchMatch {
    pub path: PathBuf,
    pub line: usize, // 0-based line index
    pub col: usize,  // 0-based byte/char column on line
    pub line_text: String,
}

pub trait WorkspaceProvider: Send + Sync {
    fn root(&self) -> &Path;
    fn list_entries(&self) -> anyhow::Result<Vec<FileEntry>>;
    fn fuzzy_find(&self, query: &str, limit: usize) -> anyhow::Result<Vec<FileEntry>>;
    fn search_text(&self, query: &str, max_results: usize) -> anyhow::Result<Vec<SearchMatch>>;

    fn list_dir(
        &self,
        _rel_dir: &Path,
        _include_hidden: bool,
        _include_ignored: bool,
    ) -> anyhow::Result<Vec<FileEntry>> {
        anyhow::bail!("list_dir is not supported by this workspace provider")
    }

    fn create_file(&self, _rel_path: &Path) -> anyhow::Result<PathBuf> {
        anyhow::bail!("create_file is not supported by this workspace provider")
    }

    fn create_dir(&self, _rel_path: &Path) -> anyhow::Result<PathBuf> {
        anyhow::bail!("create_dir is not supported by this workspace provider")
    }

    fn rename_path(&self, _from_rel: &Path, _to_rel: &Path) -> anyhow::Result<PathBuf> {
        anyhow::bail!("rename_path is not supported by this workspace provider")
    }

    fn duplicate_path(&self, _rel: &Path) -> anyhow::Result<PathBuf> {
        anyhow::bail!("duplicate_path is not supported by this workspace provider")
    }

    fn trash_path(&self, _rel: &Path) -> anyhow::Result<()> {
        anyhow::bail!("trash_path is not supported by this workspace provider")
    }

    fn move_path(&self, _from_rel: &Path, _target_dir_rel: &Path) -> anyhow::Result<PathBuf> {
        anyhow::bail!("move_path is not supported by this workspace provider")
    }

    fn reveal_in_os(&self, _rel: &Path) -> anyhow::Result<()> {
        anyhow::bail!("reveal_in_os is not supported by this workspace provider")
    }

    fn stream_fuzzy_find(
        &self,
        query: &str,
        limit: usize,
    ) -> (flume::Receiver<Vec<FileEntry>>, Arc<AtomicBool>) {
        let (tx, rx) = flume::unbounded();
        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(entries) = self.fuzzy_find(query, limit)
            && !entries.is_empty()
        {
            let _ = tx.send(entries);
        }
        (rx, cancel)
    }

    fn refresh(&self) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TerminalCell {
    pub ch: char,
    pub fg: ColorToken,
    pub bg: ColorToken,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TerminalRow {
    pub cells: Vec<TerminalCell>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TerminalGrid {
    pub rows: usize,
    pub cols: usize,
    pub lines: Vec<TerminalRow>,
}

pub trait TerminalProvider: Send + Sync {
    fn write_input(&self, bytes: &[u8]) -> anyhow::Result<()>;
    fn resize(&self, rows: u16, cols: u16) -> anyhow::Result<()>;
    fn snapshot_grid(&self) -> TerminalGrid;
    fn is_running(&self) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum GutterDiffKind {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GutterDiff {
    pub line: usize, // 0-based line index
    pub kind: GutterDiffKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum GitFileStatusKind {
    Added,
    Modified,
    Deleted,
    Untracked,
    Renamed,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GitFileStatus {
    pub relative_path: PathBuf,
    pub staged: Option<GitFileStatusKind>,
    pub worktree: Option<GitFileStatusKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct GitStatusSummary {
    pub branch: Option<String>,
    pub changed_files: usize,
    pub staged_files: usize,
}

pub trait GitProvider: Send + Sync {
    fn status_summary(&self) -> anyhow::Result<GitStatusSummary>;

    fn branch_name(&self) -> anyhow::Result<Option<String>> {
        self.status_summary().map(|s| s.branch)
    }

    fn gutter_diffs(&self, file_path: &Path, buffer_text: &str) -> anyhow::Result<Vec<GutterDiff>>;
    fn stage_path(&self, file_path: &Path) -> anyhow::Result<()>;
    fn unstage_path(&self, file_path: &Path) -> anyhow::Result<()>;

    fn file_statuses(&self) -> anyhow::Result<Vec<GitFileStatus>> {
        Ok(Vec::new())
    }

    fn head_file_text(&self, _file_path: &Path) -> anyhow::Result<Option<String>> {
        Ok(None)
    }

    fn commit_staged(&self, _message: &str) -> anyhow::Result<String> {
        anyhow::bail!("commit_staged is not supported by this git provider")
    }
}
