use std::fmt;

use crate::ApiError;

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
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        meta: false,
    };

    #[cfg(target_os = "macos")]
    pub const PRIMARY: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        meta: true,
    };

    #[cfg(not(target_os = "macos"))]
    pub const PRIMARY: Self = Self {
        ctrl: true,
        alt: false,
        shift: false,
        meta: false,
    };

    pub const fn with_shift(mut self) -> Self {
        self.shift = true;
        self
    }

    pub const fn with_alt(mut self) -> Self {
        self.alt = true;
        self
    }

    pub const fn with_ctrl(mut self) -> Self {
        self.ctrl = true;
        self
    }

    pub const fn with_meta(mut self) -> Self {
        self.meta = true;
        self
    }

    pub const fn union(self, other: Self) -> Self {
        Self {
            ctrl: self.ctrl || other.ctrl,
            alt: self.alt || other.alt,
            shift: self.shift || other.shift,
            meta: self.meta || other.meta,
        }
    }

    pub const fn matches_primary(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.meta
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.ctrl
        }
    }
}

#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct KeyShortcut {
    pub key: String,
    pub modifiers: Modifiers,
}

impl KeyShortcut {
    pub fn new(modifiers: Modifiers, key: impl Into<String>) -> Self {
        Self {
            key: key.into().to_ascii_lowercase(),
            modifiers,
        }
    }

    pub fn parse(spec: &str) -> Result<Self, ApiError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err(ApiError::InvalidShortcut(spec.to_string()));
        }

        let mut modifiers = Modifiers::NONE;
        let mut key: Option<String> = None;

        for part in trimmed.split('+') {
            let token = part.trim().to_ascii_lowercase();
            if token.is_empty() {
                return Err(ApiError::InvalidShortcut(spec.to_string()));
            }
            match token.as_str() {
                "primary" | "cmdorctrl" => modifiers = modifiers.union(Modifiers::PRIMARY),
                "ctrl" | "control" => modifiers = modifiers.with_ctrl(),
                "alt" | "option" => modifiers = modifiers.with_alt(),
                "shift" => modifiers = modifiers.with_shift(),
                "meta" | "cmd" | "super" | "win" => modifiers = modifiers.with_meta(),
                other => {
                    if key.is_some() {
                        return Err(ApiError::InvalidShortcut(spec.to_string()));
                    }
                    key = Some(other.to_string());
                }
            }
        }

        let key = key.ok_or_else(|| ApiError::InvalidShortcut(spec.to_string()))?;
        Ok(Self { key, modifiers })
    }
}

impl fmt::Display for KeyShortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts: Vec<&str> = Vec::new();
        if self.modifiers.ctrl {
            parts.push("ctrl");
        }
        if self.modifiers.alt {
            parts.push("alt");
        }
        if self.modifiers.shift {
            parts.push("shift");
        }
        if self.modifiers.meta {
            parts.push("meta");
        }
        for part in parts {
            f.write_str(part)?;
            f.write_str("+")?;
        }
        f.write_str(&self.key)
    }
}
