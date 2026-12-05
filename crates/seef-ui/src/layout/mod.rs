use seef_api::DockLayoutState;

use crate::icons::IconName;
use crate::tabs::SplitAxis;

pub const LEFT_MIN_WIDTH: f32 = 160.0;
pub const LEFT_MAX_WIDTH: f32 = 520.0;
pub const LEFT_DEFAULT_WIDTH: f32 = 260.0;

pub const RIGHT_MIN_WIDTH: f32 = 180.0;
pub const RIGHT_MAX_WIDTH: f32 = 480.0;
pub const RIGHT_DEFAULT_WIDTH: f32 = 260.0;

pub const BOTTOM_MIN_HEIGHT: f32 = 120.0;
pub const BOTTOM_MAX_HEIGHT: f32 = 520.0;
pub const BOTTOM_DEFAULT_HEIGHT: f32 = 200.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LeftSidebarTab {
    #[default]
    Explorer,
    Search,
    SourceControl,
    Debug,
    Extensions,
}

impl LeftSidebarTab {
    pub const ALL: [Self; 5] = [
        Self::Explorer,
        Self::Search,
        Self::SourceControl,
        Self::Debug,
        Self::Extensions,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Explorer => "explorer",
            Self::Search => "search",
            Self::SourceControl => "source_control",
            Self::Debug => "debug",
            Self::Extensions => "extensions",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "search" => Self::Search,
            "source_control" | "git" | "scm" => Self::SourceControl,
            "debug" => Self::Debug,
            "extensions" | "plugins" => Self::Extensions,
            _ => Self::Explorer,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Explorer => "Explorer",
            Self::Search => "Search",
            Self::SourceControl => "Source Control",
            Self::Debug => "Run & Debug",
            Self::Extensions => "Extensions",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Explorer => IconName::Explorer,
            Self::Search => IconName::Search,
            Self::SourceControl => IconName::Git,
            Self::Debug => IconName::Debug,
            Self::Extensions => IconName::Extensions,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RightSidebarTab {
    #[default]
    Outline,
    Inspector,
}

impl RightSidebarTab {
    pub const ALL: [Self; 2] = [Self::Outline, Self::Inspector];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Outline => "outline",
            Self::Inspector => "inspector",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "inspector" => Self::Inspector,
            _ => Self::Outline,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Outline => "Outline",
            Self::Inspector => "Inspector",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BottomDockTab {
    #[default]
    Terminal,
    Problems,
    Output,
    DebugConsole,
}

impl BottomDockTab {
    pub const ALL: [Self; 4] = [
        Self::Terminal,
        Self::Problems,
        Self::Output,
        Self::DebugConsole,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Problems => "problems",
            Self::Output => "output",
            Self::DebugConsole => "debug_console",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "problems" => Self::Problems,
            "output" => Self::Output,
            "debug_console" | "debug" => Self::DebugConsole,
            _ => Self::Terminal,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal",
            Self::Problems => "Problems",
            Self::Output => "Output",
            Self::DebugConsole => "Debug Console",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SashTarget {
    LeftSidebar,
    RightSidebar,
    BottomDock,
    PaneSplit {
        path: Vec<usize>,
        divider_idx: usize,
        axis: SplitAxis,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreZenDockSnapshot {
    left_visible: bool,
    right_visible: bool,
    bottom_visible: bool,
    bottom_maximized: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DockState {
    pub left_visible: bool,
    pub left_width: f32,
    pub left_tab: LeftSidebarTab,
    pub right_visible: bool,
    pub right_width: f32,
    pub right_tab: RightSidebarTab,
    pub bottom_visible: bool,
    pub bottom_height: f32,
    pub bottom_tab: BottomDockTab,
    pub bottom_maximized: bool,
    pub zen_mode: bool,
    pre_zen: Option<PreZenDockSnapshot>,
}

impl Default for DockState {
    fn default() -> Self {
        Self {
            left_visible: true,
            left_width: LEFT_DEFAULT_WIDTH,
            left_tab: LeftSidebarTab::Explorer,
            right_visible: false,
            right_width: RIGHT_DEFAULT_WIDTH,
            right_tab: RightSidebarTab::Outline,
            bottom_visible: false,
            bottom_height: BOTTOM_DEFAULT_HEIGHT,
            bottom_tab: BottomDockTab::Terminal,
            bottom_maximized: false,
            zen_mode: false,
            pre_zen: None,
        }
    }
}

impl DockState {
    pub fn with_left_visible(left_visible: bool) -> Self {
        Self {
            left_visible,
            ..Self::default()
        }
    }

    pub fn set_left_width(&mut self, width: f32) {
        if width.is_finite() {
            self.left_width = width.clamp(LEFT_MIN_WIDTH, LEFT_MAX_WIDTH);
        }
    }

    pub fn set_right_width(&mut self, width: f32) {
        if width.is_finite() {
            self.right_width = width.clamp(RIGHT_MIN_WIDTH, RIGHT_MAX_WIDTH);
        }
    }

    pub fn set_bottom_height(&mut self, height: f32) {
        if height.is_finite() {
            self.bottom_height = height.clamp(BOTTOM_MIN_HEIGHT, BOTTOM_MAX_HEIGHT);
        }
    }

    pub fn toggle_left(&mut self) {
        self.left_visible = !self.left_visible;
    }

    pub fn toggle_right(&mut self) {
        self.right_visible = !self.right_visible;
    }

    pub fn toggle_bottom(&mut self) {
        self.bottom_visible = !self.bottom_visible;
        if !self.bottom_visible {
            self.bottom_maximized = false;
        }
    }

    pub fn toggle_bottom_maximized(&mut self) {
        if !self.bottom_visible {
            self.bottom_visible = true;
            self.bottom_maximized = true;
        } else {
            self.bottom_maximized = !self.bottom_maximized;
        }
    }

    pub fn toggle_zen_mode(&mut self) {
        if !self.zen_mode {
            self.pre_zen = Some(PreZenDockSnapshot {
                left_visible: self.left_visible,
                right_visible: self.right_visible,
                bottom_visible: self.bottom_visible,
                bottom_maximized: self.bottom_maximized,
            });
            self.zen_mode = true;
            self.left_visible = false;
            self.right_visible = false;
            self.bottom_visible = false;
            self.bottom_maximized = false;
        } else {
            self.zen_mode = false;
            if let Some(prev) = self.pre_zen.take() {
                self.left_visible = prev.left_visible;
                self.right_visible = prev.right_visible;
                self.bottom_visible = prev.bottom_visible;
                self.bottom_maximized = prev.bottom_maximized;
            }
        }
    }

    pub fn to_api(&self) -> DockLayoutState {
        DockLayoutState {
            left_visible: self.left_visible,
            left_width: self.left_width,
            left_tab: self.left_tab.as_str().to_string(),
            right_visible: self.right_visible,
            right_width: self.right_width,
            right_tab: self.right_tab.as_str().to_string(),
            bottom_visible: self.bottom_visible,
            bottom_height: self.bottom_height,
            bottom_tab: self.bottom_tab.as_str().to_string(),
            bottom_maximized: self.bottom_maximized,
            zen_mode: self.zen_mode,
        }
    }

    pub fn from_api(api: &DockLayoutState) -> Self {
        let mut state = Self {
            left_visible: api.left_visible,
            left_width: LEFT_DEFAULT_WIDTH,
            left_tab: LeftSidebarTab::parse(&api.left_tab),
            right_visible: api.right_visible,
            right_width: RIGHT_DEFAULT_WIDTH,
            right_tab: RightSidebarTab::parse(&api.right_tab),
            bottom_visible: api.bottom_visible,
            bottom_height: BOTTOM_DEFAULT_HEIGHT,
            bottom_tab: BottomDockTab::parse(&api.bottom_tab),
            bottom_maximized: api.bottom_maximized && api.bottom_visible,
            zen_mode: api.zen_mode,
            pre_zen: if api.zen_mode {
                Some(PreZenDockSnapshot {
                    left_visible: true,
                    right_visible: false,
                    bottom_visible: false,
                    bottom_maximized: false,
                })
            } else {
                None
            },
        };
        state.set_left_width(api.left_width);
        state.set_right_width(api.right_width);
        state.set_bottom_height(api.bottom_height);
        state
    }
}

impl From<DockLayoutState> for DockState {
    fn from(value: DockLayoutState) -> Self {
        Self::from_api(&value)
    }
}

impl From<&DockState> for DockLayoutState {
    fn from(value: &DockState) -> Self {
        value.to_api()
    }
}

/// Adjusts two adjacent split ratios in-place, enforcing a minimum `0.10` share per pane.
pub fn adjust_split_ratios(ratios: &mut [f32], divider_idx: usize, delta_ratio: f32) {
    if !delta_ratio.is_finite() || divider_idx + 1 >= ratios.len() {
        return;
    }
    let min_share = 0.10_f32;
    let a = ratios[divider_idx];
    let b = ratios[divider_idx + 1];
    let pair_sum = a + b;
    if pair_sum <= min_share * 2.0 {
        return;
    }
    let next_a = (a + delta_ratio).clamp(min_share, pair_sum - min_share);
    let next_b = pair_sum - next_a;
    ratios[divider_idx] = next_a;
    ratios[divider_idx + 1] = next_b;
}
