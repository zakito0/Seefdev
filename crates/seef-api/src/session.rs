use std::path::{Path, PathBuf};

/// Dock panel layout and visibility state persisted per workspace.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DockLayoutState {
    pub left_visible: bool,
    pub left_width: f32,
    pub left_tab: String,
    pub right_visible: bool,
    pub right_width: f32,
    pub right_tab: String,
    pub bottom_visible: bool,
    pub bottom_height: f32,
    pub bottom_tab: String,
    pub bottom_maximized: bool,
    pub zen_mode: bool,
}

impl Default for DockLayoutState {
    fn default() -> Self {
        Self {
            left_visible: true,
            left_width: 260.0,
            left_tab: "explorer".to_string(),
            right_visible: false,
            right_width: 260.0,
            right_tab: "outline".to_string(),
            bottom_visible: false,
            bottom_height: 200.0,
            bottom_tab: "terminal".to_string(),
            bottom_maximized: false,
            zen_mode: false,
        }
    }
}

/// Recursive snapshot of editor split panes and open file tabs.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PaneLayoutSnapshot {
    Leaf {
        tabs: Vec<PathBuf>,
        active_tab: usize,
        #[serde(default)]
        pinned_tabs: Vec<usize>,
    },
    Split {
        horizontal: bool,
        ratios: Vec<f32>,
        children: Vec<PaneLayoutSnapshot>,
    },
}

impl Default for PaneLayoutSnapshot {
    fn default() -> Self {
        Self::Leaf {
            tabs: Vec::new(),
            active_tab: 0,
            pinned_tabs: Vec::new(),
        }
    }
}

/// Complete serializable UI session state for a workspace root.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WorkspaceSessionState {
    pub dock: DockLayoutState,
    pub panes: PaneLayoutSnapshot,
    pub open_files: Vec<PathBuf>,
    pub active_file: Option<PathBuf>,
    pub expanded_dirs: Vec<PathBuf>,
}

/// Persistence contract for workspace session layouts and recent workspace history.
pub trait SessionStore: Send + Sync {
    fn load_session(&self, root: &Path) -> WorkspaceSessionState;
    fn save_session(&self, root: &Path, state: &WorkspaceSessionState) -> anyhow::Result<()>;
    fn recent_workspaces(&self) -> Vec<PathBuf>;
    fn record_recent_workspace(&self, root: &Path) -> anyhow::Result<()>;
}
