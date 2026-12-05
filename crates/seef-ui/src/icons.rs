use std::borrow::Cow;

use gpui::{AssetSource, Rgba, SharedString, Styled, Svg, px, svg};

/// Bundled monochrome vector SVG icons embedded at compile time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconName {
    Explorer,
    Search,
    Git,
    Debug,
    Extensions,
    Terminal,
    Folder,
    FolderOpen,
    File,
    FileCode,
    ChevronRight,
    ChevronDown,
    Plus,
    NewFolder,
    Close,
    Split,
    Zen,
    PanelLeft,
    PanelBottom,
    PanelRight,
    Refresh,
    CollapseAll,
    Warning,
    Error,
    Check,
    GitBranch,
    Trash,
}

impl IconName {
    const ALL: &'static [IconName] = &[
        Self::Explorer,
        Self::Search,
        Self::Git,
        Self::Debug,
        Self::Extensions,
        Self::Terminal,
        Self::Folder,
        Self::FolderOpen,
        Self::File,
        Self::FileCode,
        Self::ChevronRight,
        Self::ChevronDown,
        Self::Plus,
        Self::NewFolder,
        Self::Close,
        Self::Split,
        Self::Zen,
        Self::PanelLeft,
        Self::PanelBottom,
        Self::PanelRight,
        Self::Refresh,
        Self::CollapseAll,
        Self::Warning,
        Self::Error,
        Self::Check,
        Self::GitBranch,
        Self::Trash,
    ];

    /// Returns all bundled SVG icon variants.
    pub fn all() -> &'static [IconName] {
        Self::ALL
    }

    const fn asset(self) -> (&'static str, &'static [u8]) {
        match self {
            Self::Explorer => (
                "icons/explorer.svg",
                include_bytes!("../assets/icons/explorer.svg"),
            ),
            Self::Search => (
                "icons/search.svg",
                include_bytes!("../assets/icons/search.svg"),
            ),
            Self::Git => ("icons/git.svg", include_bytes!("../assets/icons/git.svg")),
            Self::Debug => (
                "icons/debug.svg",
                include_bytes!("../assets/icons/debug.svg"),
            ),
            Self::Extensions => (
                "icons/extensions.svg",
                include_bytes!("../assets/icons/extensions.svg"),
            ),
            Self::Terminal => (
                "icons/terminal.svg",
                include_bytes!("../assets/icons/terminal.svg"),
            ),
            Self::Folder => (
                "icons/folder.svg",
                include_bytes!("../assets/icons/folder.svg"),
            ),
            Self::FolderOpen => (
                "icons/folder-open.svg",
                include_bytes!("../assets/icons/folder-open.svg"),
            ),
            Self::File => ("icons/file.svg", include_bytes!("../assets/icons/file.svg")),
            Self::FileCode => (
                "icons/file-code.svg",
                include_bytes!("../assets/icons/file-code.svg"),
            ),
            Self::ChevronRight => (
                "icons/chevron-right.svg",
                include_bytes!("../assets/icons/chevron-right.svg"),
            ),
            Self::ChevronDown => (
                "icons/chevron-down.svg",
                include_bytes!("../assets/icons/chevron-down.svg"),
            ),
            Self::Plus => ("icons/plus.svg", include_bytes!("../assets/icons/plus.svg")),
            Self::NewFolder => (
                "icons/new-folder.svg",
                include_bytes!("../assets/icons/new-folder.svg"),
            ),
            Self::Close => (
                "icons/close.svg",
                include_bytes!("../assets/icons/close.svg"),
            ),
            Self::Split => (
                "icons/split.svg",
                include_bytes!("../assets/icons/split.svg"),
            ),
            Self::Zen => ("icons/zen.svg", include_bytes!("../assets/icons/zen.svg")),
            Self::PanelLeft => (
                "icons/panel-left.svg",
                include_bytes!("../assets/icons/panel-left.svg"),
            ),
            Self::PanelBottom => (
                "icons/panel-bottom.svg",
                include_bytes!("../assets/icons/panel-bottom.svg"),
            ),
            Self::PanelRight => (
                "icons/panel-right.svg",
                include_bytes!("../assets/icons/panel-right.svg"),
            ),
            Self::Refresh => (
                "icons/refresh.svg",
                include_bytes!("../assets/icons/refresh.svg"),
            ),
            Self::CollapseAll => (
                "icons/collapse-all.svg",
                include_bytes!("../assets/icons/collapse-all.svg"),
            ),
            Self::Warning => (
                "icons/warning.svg",
                include_bytes!("../assets/icons/warning.svg"),
            ),
            Self::Error => (
                "icons/error.svg",
                include_bytes!("../assets/icons/error.svg"),
            ),
            Self::Check => (
                "icons/check.svg",
                include_bytes!("../assets/icons/check.svg"),
            ),
            Self::GitBranch => (
                "icons/git-branch.svg",
                include_bytes!("../assets/icons/git-branch.svg"),
            ),
            Self::Trash => (
                "icons/trash.svg",
                include_bytes!("../assets/icons/trash.svg"),
            ),
        }
    }

    /// Returns the asset path used by [`SeefAssetSource`].
    pub fn path(self) -> &'static str {
        self.asset().0
    }

    fn bytes(self) -> &'static [u8] {
        self.asset().1
    }
}

/// Compile-time embedded GPUI asset source for Seef vector SVG icons.
#[derive(Clone, Copy, Debug, Default)]
pub struct SeefAssetSource;

impl AssetSource for SeefAssetSource {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let normalized = path.trim_start_matches('/');
        let found = IconName::all()
            .iter()
            .copied()
            .find(|icon| icon.path() == normalized)
            .map(|icon| Cow::Borrowed(icon.bytes()));
        Ok(found)
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        let normalized = path.trim_matches('/');
        if normalized.is_empty() || normalized == "icons" {
            Ok(IconName::all()
                .iter()
                .map(|icon| SharedString::from(icon.path()))
                .collect())
        } else {
            Ok(Vec::new())
        }
    }
}

/// Renders a crisp themed vector SVG icon at the given pixel size and tint color.
pub fn render_icon(icon: IconName, size_px: f32, color: Rgba) -> Svg {
    svg()
        .path(icon.path())
        .w(px(size_px))
        .h(px(size_px))
        .text_color(color)
        .flex_shrink_0()
}
