use std::collections::HashMap;

use crate::ApiError;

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
pub struct ColorToken(pub u32); // 0xRRGGBBAA

impl ColorToken {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32))
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::rgba(r, g, b, 0xFF)
    }

    pub fn from_hex(hex: &str) -> Result<Self, ApiError> {
        let clean = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
        match clean.len() {
            6 => {
                let rgb = u32::from_str_radix(clean, 16)
                    .map_err(|_| ApiError::InvalidColor(hex.to_string()))?;
                Ok(Self((rgb << 8) | 0xFF))
            }
            8 => {
                let rgba = u32::from_str_radix(clean, 16)
                    .map_err(|_| ApiError::InvalidColor(hex.to_string()))?;
                Ok(Self(rgba))
            }
            _ => Err(ApiError::InvalidColor(hex.to_string())),
        }
    }

    pub const fn to_rgba_u8(self) -> [u8; 4] {
        [
            ((self.0 >> 24) & 0xFF) as u8,
            ((self.0 >> 16) & 0xFF) as u8,
            ((self.0 >> 8) & 0xFF) as u8,
            (self.0 & 0xFF) as u8,
        ]
    }

    pub fn to_f32_rgba(self) -> [f32; 4] {
        let [r, g, b, a] = self.to_rgba_u8();
        [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            f32::from(a) / 255.0,
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ThemeColors {
    pub background: ColorToken,
    pub foreground: ColorToken,
    pub gutter_background: ColorToken,
    pub gutter_foreground: ColorToken,
    pub cursor: ColorToken,
    pub selection: ColorToken,
    pub active_line: ColorToken,
    pub status_bar_background: ColorToken,
    pub status_bar_foreground: ColorToken,
    pub border: ColorToken,
    pub accent: ColorToken,
}

impl Default for ThemeColors {
    fn default() -> Self {
        Self {
            background: ColorToken::rgb(0x1E, 0x1E, 0x2E),
            foreground: ColorToken::rgb(0xCD, 0xD6, 0xF4),
            gutter_background: ColorToken::rgb(0x18, 0x18, 0x25),
            gutter_foreground: ColorToken::rgb(0x6C, 0x70, 0x86),
            cursor: ColorToken::rgb(0xF5, 0xE0, 0xDC),
            selection: ColorToken::rgba(0x58, 0x5B, 0x70, 0x80),
            active_line: ColorToken::rgba(0x31, 0x32, 0x44, 0x99),
            status_bar_background: ColorToken::rgb(0x11, 0x11, 0x1B),
            status_bar_foreground: ColorToken::rgb(0xBA, 0xC2, 0xDE),
            border: ColorToken::rgb(0x31, 0x32, 0x44),
            accent: ColorToken::rgb(0x89, 0xB4, 0xFA),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Theme {
    pub name: String,
    pub colors: ThemeColors,
    pub syntax: HashMap<String, ColorToken>,
}

impl Default for Theme {
    fn default() -> Self {
        let mut syntax = HashMap::new();
        syntax.insert("keyword".to_string(), ColorToken::rgb(0xCB, 0xA6, 0xF7));
        syntax.insert("string".to_string(), ColorToken::rgb(0xA6, 0xE3, 0xA1));
        syntax.insert("comment".to_string(), ColorToken::rgb(0x6C, 0x70, 0x86));
        syntax.insert("function".to_string(), ColorToken::rgb(0x89, 0xB4, 0xFA));
        syntax.insert("type".to_string(), ColorToken::rgb(0xF9, 0xE2, 0xAF));
        syntax.insert("number".to_string(), ColorToken::rgb(0xFA, 0xB3, 0x87));

        Self {
            name: "seef-dark".to_string(),
            colors: ThemeColors::default(),
            syntax,
        }
    }
}

impl Theme {
    pub fn seef_light() -> Self {
        let mut syntax = HashMap::new();
        syntax.insert("keyword".to_string(), ColorToken::rgb(0x88, 0x39, 0xEF));
        syntax.insert("string".to_string(), ColorToken::rgb(0x40, 0xA0, 0x2B));
        syntax.insert("comment".to_string(), ColorToken::rgb(0x8C, 0x8F, 0xA1));
        syntax.insert("function".to_string(), ColorToken::rgb(0x1E, 0x66, 0xF5));
        syntax.insert("type".to_string(), ColorToken::rgb(0xDF, 0x8E, 0x1D));
        syntax.insert("number".to_string(), ColorToken::rgb(0xFE, 0x64, 0x0B));

        Self {
            name: "seef-light".to_string(),
            colors: ThemeColors {
                background: ColorToken::rgb(0xEF, 0xF1, 0xF5),
                foreground: ColorToken::rgb(0x4C, 0x4F, 0x69),
                gutter_background: ColorToken::rgb(0xE6, 0xE9, 0xEF),
                gutter_foreground: ColorToken::rgb(0x8C, 0x8F, 0xA1),
                cursor: ColorToken::rgb(0xDC, 0x8A, 0x78),
                selection: ColorToken::rgba(0xAC, 0xB0, 0xBE, 0x80),
                active_line: ColorToken::rgba(0xCC, 0xD0, 0xDA, 0x80),
                status_bar_background: ColorToken::rgb(0xDC, 0xE0, 0xE8),
                status_bar_foreground: ColorToken::rgb(0x4C, 0x4F, 0x69),
                border: ColorToken::rgb(0xCC, 0xD0, 0xDA),
                accent: ColorToken::rgb(0x1E, 0x66, 0xF5),
            },
            syntax,
        }
    }

    pub fn token_color(&self, token: &str) -> ColorToken {
        self.syntax
            .get(token)
            .copied()
            .unwrap_or(self.colors.foreground)
    }
}
