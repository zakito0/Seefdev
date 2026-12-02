use std::collections::HashMap;

use gpui::Keystroke;
use seef_api::{KeyShortcut, Modifiers};
use seef_core::CursorMotion;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorAction {
    InsertText(String),
    InsertNewline,
    InsertTab,
    Backspace,
    DeleteForward,
    Move { motion: CursorMotion, extend: bool },
    SelectAll,
    Undo,
    Redo,
    Save,
    ToggleCommandPalette,
    ToggleFuzzyFinder,
    ToggleProjectSearch,
    ToggleSidebar,
    SplitPane,
    ToggleTerminal,
    OpenFolder,
    OpenFile,
    NewFile,
    NewFolder,
    CloseTab,
    ToggleZenMode,
    ToggleRightSidebar,
    ToggleBottomDock,
    ToggleMinimap,
    ToggleCompactFolders,
    DispatchCommand(String),
}

impl EditorAction {
    pub fn is_workspace_action(&self) -> bool {
        matches!(
            self,
            Self::ToggleCommandPalette
                | Self::ToggleFuzzyFinder
                | Self::ToggleProjectSearch
                | Self::ToggleSidebar
                | Self::SplitPane
                | Self::ToggleTerminal
                | Self::OpenFolder
                | Self::OpenFile
                | Self::NewFile
                | Self::NewFolder
                | Self::CloseTab
                | Self::ToggleZenMode
                | Self::ToggleRightSidebar
                | Self::ToggleBottomDock
                | Self::ToggleMinimap
                | Self::ToggleCompactFolders
        )
    }
}

pub fn extract_printable_char(keystroke: &Keystroke) -> Option<String> {
    let mods = to_api_modifiers(&keystroke.modifiers);
    let key = keystroke.key.as_str();
    let is_plain_typing = !mods.ctrl && !mods.alt && !mods.meta;
    let is_altgr_typing = mods.ctrl && mods.alt && !mods.meta;

    if (is_plain_typing || is_altgr_typing)
        && let Some(ch) = &keystroke.key_char
        && !ch.is_empty()
        && !ch.chars().all(char::is_control)
    {
        return Some(ch.clone());
    }

    if is_plain_typing {
        if key == "space" {
            return Some(" ".to_string());
        }
        if key.chars().count() == 1 {
            let text = if mods.shift {
                key.to_uppercase()
            } else {
                key.to_string()
            };
            return Some(text);
        }
    }

    None
}

pub fn to_api_modifiers(gpui_mods: &gpui::Modifiers) -> Modifiers {
    let mut mods = Modifiers {
        ctrl: gpui_mods.control,
        alt: gpui_mods.alt,
        shift: gpui_mods.shift,
        meta: gpui_mods.platform,
    };
    if gpui_mods.secondary() {
        mods = mods.union(Modifiers::PRIMARY);
    }
    mods
}

pub fn action_for_command_id(command_id: &str) -> EditorAction {
    match command_id {
        "editor.save" => EditorAction::Save,
        "editor.undo" => EditorAction::Undo,
        "editor.redo" => EditorAction::Redo,
        "editor.select_all" => EditorAction::SelectAll,
        "editor.close_tab" => EditorAction::CloseTab,
        "palette.open" => EditorAction::ToggleCommandPalette,
        "workspace.fuzzy_find" => EditorAction::ToggleFuzzyFinder,
        "workspace.search" => EditorAction::ToggleProjectSearch,
        "workspace.toggle_sidebar" => EditorAction::ToggleSidebar,
        "workspace.open_folder" => EditorAction::OpenFolder,
        "workspace.open_file" => EditorAction::OpenFile,
        "workspace.new_file" => EditorAction::NewFile,
        "workspace.new_folder" => EditorAction::NewFolder,
        "editor.split" => EditorAction::SplitPane,
        "terminal.toggle" => EditorAction::ToggleTerminal,
        "view.zen_mode" => EditorAction::ToggleZenMode,
        "view.toggle_right_sidebar" => EditorAction::ToggleRightSidebar,
        "view.toggle_bottom_dock" => EditorAction::ToggleBottomDock,
        "view.toggle_minimap" => EditorAction::ToggleMinimap,
        "explorer.compact_folders" => EditorAction::ToggleCompactFolders,
        other => EditorAction::DispatchCommand(other.to_string()),
    }
}

pub fn match_custom_keymap(
    keystroke: &Keystroke,
    keymaps: &HashMap<String, String>,
) -> Option<EditorAction> {
    let mods = to_api_modifiers(&keystroke.modifiers);
    let key = keystroke.key.to_ascii_lowercase();

    for (cmd, spec) in keymaps {
        if let Ok(shortcut) = KeyShortcut::parse(spec)
            && shortcut.key == key
            && shortcut.modifiers.ctrl == mods.ctrl
            && shortcut.modifiers.alt == mods.alt
            && shortcut.modifiers.shift == mods.shift
            && shortcut.modifiers.meta == mods.meta
        {
            return Some(action_for_command_id(cmd));
        }
    }
    None
}

pub fn map_keystroke_with_keymaps(
    keystroke: &Keystroke,
    tab_size: usize,
    insert_spaces: bool,
    keymaps: &HashMap<String, String>,
) -> Option<EditorAction> {
    if let Some(custom) = match_custom_keymap(keystroke, keymaps) {
        return Some(custom);
    }
    map_keystroke_to_action(keystroke, tab_size, insert_spaces)
}

pub fn map_keystroke_to_action(
    keystroke: &Keystroke,
    tab_size: usize,
    insert_spaces: bool,
) -> Option<EditorAction> {
    let mods = to_api_modifiers(&keystroke.modifiers);
    let key = keystroke.key.as_str();
    let primary = mods.matches_primary();

    let has_printable_key_char = keystroke
        .key_char
        .as_deref()
        .is_some_and(|c| !c.is_empty() && !c.chars().all(char::is_control));

    if primary && mods.alt && !mods.shift && !has_printable_key_char {
        match key {
            "b" => return Some(EditorAction::ToggleRightSidebar),
            "j" => return Some(EditorAction::ToggleBottomDock),
            "m" => return Some(EditorAction::ToggleMinimap),
            "c" => return Some(EditorAction::ToggleCompactFolders),
            "z" => return Some(EditorAction::ToggleZenMode),
            _ => {}
        }
    }

    if primary && !mods.alt {
        match key {
            "s" if !mods.shift => return Some(EditorAction::Save),
            "z" if !mods.shift => return Some(EditorAction::Undo),
            "z" if mods.shift => return Some(EditorAction::Redo),
            "y" if !mods.shift => return Some(EditorAction::Redo),
            "a" if !mods.shift => return Some(EditorAction::SelectAll),
            "p" if mods.shift => return Some(EditorAction::ToggleCommandPalette),
            "p" if !mods.shift => return Some(EditorAction::ToggleFuzzyFinder),
            "f" if mods.shift => return Some(EditorAction::ToggleProjectSearch),
            "b" if !mods.shift => return Some(EditorAction::ToggleSidebar),
            "\\" if !mods.shift => return Some(EditorAction::SplitPane),
            "j" if !mods.shift => return Some(EditorAction::ToggleTerminal),
            "o" if !mods.shift => return Some(EditorAction::OpenFolder),
            "n" if !mods.shift => return Some(EditorAction::NewFile),
            "w" if !mods.shift => return Some(EditorAction::CloseTab),
            "left" => {
                return Some(EditorAction::Move {
                    motion: CursorMotion::WordLeft,
                    extend: mods.shift,
                });
            }
            "right" => {
                return Some(EditorAction::Move {
                    motion: CursorMotion::WordRight,
                    extend: mods.shift,
                });
            }
            "home" => {
                return Some(EditorAction::Move {
                    motion: CursorMotion::DocumentStart,
                    extend: mods.shift,
                });
            }
            "end" => {
                return Some(EditorAction::Move {
                    motion: CursorMotion::DocumentEnd,
                    extend: mods.shift,
                });
            }
            _ => return None,
        }
    }

    match key {
        "backspace" => return Some(EditorAction::Backspace),
        "delete" => return Some(EditorAction::DeleteForward),
        "enter" => return Some(EditorAction::InsertNewline),
        "tab" => {
            if insert_spaces {
                return Some(EditorAction::InsertText(" ".repeat(tab_size.max(1))));
            }
            return Some(EditorAction::InsertTab);
        }
        "left" => {
            return Some(EditorAction::Move {
                motion: CursorMotion::Left,
                extend: mods.shift,
            });
        }
        "right" => {
            return Some(EditorAction::Move {
                motion: CursorMotion::Right,
                extend: mods.shift,
            });
        }
        "up" => {
            return Some(EditorAction::Move {
                motion: CursorMotion::Up,
                extend: mods.shift,
            });
        }
        "down" => {
            return Some(EditorAction::Move {
                motion: CursorMotion::Down,
                extend: mods.shift,
            });
        }
        "home" => {
            return Some(EditorAction::Move {
                motion: CursorMotion::LineStart,
                extend: mods.shift,
            });
        }
        "end" => {
            return Some(EditorAction::Move {
                motion: CursorMotion::LineEnd,
                extend: mods.shift,
            });
        }
        "pageup" => {
            return Some(EditorAction::Move {
                motion: CursorMotion::PageUp(25),
                extend: mods.shift,
            });
        }
        "pagedown" => {
            return Some(EditorAction::Move {
                motion: CursorMotion::PageDown(25),
                extend: mods.shift,
            });
        }
        _ => {}
    }

    if let Some(text) = extract_printable_char(keystroke) {
        return Some(EditorAction::InsertText(text));
    }

    None
}
