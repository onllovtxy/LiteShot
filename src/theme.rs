use crate::config::{AccentPreset, ThemeMode};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

#[derive(Debug, Clone, Copy)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn hex(v: u32) -> Self {
        Self {
            r: ((v >> 16) & 0xFF) as u8,
            g: ((v >> 8) & 0xFF) as u8,
            b: (v & 0xFF) as u8,
            a: 255,
        }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    pub fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r as f32 / 255.0,
            g: self.g as f32 / 255.0,
            b: self.b as f32 / 255.0,
            a: self.a as f32 / 255.0,
        }
    }

    pub fn to_colorref(self) -> u32 {
        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub is_dark: bool,
    pub bg_layout: Rgba,
    pub bg_container: Rgba,
    pub bg_elevated: Rgba,
    pub bg_sidebar: Rgba,
    pub bg_hover: Rgba,
    pub bg_active: Rgba,
    pub border: Rgba,
    pub border_secondary: Rgba,
    pub text: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub primary: Rgba,
    pub primary_hover: Rgba,
    pub primary_bg: Rgba,
    pub primary_border: Rgba,
    pub success: Rgba,
    pub success_bg: Rgba,
    pub warning: Rgba,
    pub error: Rgba,
    pub error_bg: Rgba,
    pub error_border: Rgba,
    pub overlay_mask: Rgba,
    pub shadow: Rgba,
    pub radius_sm: f32,
    pub radius: f32,
    pub radius_lg: f32,
}

impl Palette {
    pub fn from_config(mode: ThemeMode, accent: AccentPreset) -> Self {
        let is_dark = mode == ThemeMode::Dark;
        let (primary, primary_hover, primary_bg, primary_border) = match (accent, is_dark) {
            (AccentPreset::Purple, false) => (
                Rgba::hex(0x9254DE),
                Rgba::hex(0x7951C6),
                Rgba::hex(0xF3EEFF),
                Rgba::hex(0xD3ADF7),
            ),
            (AccentPreset::Purple, true) => (
                Rgba::hex(0x9254DE),
                Rgba::hex(0xAB7AE0),
                Rgba::hex(0x2A1F3D),
                Rgba::hex(0x5B3A8C),
            ),
            (AccentPreset::Blue, false) => (
                Rgba::hex(0x1677FF),
                Rgba::hex(0x4096FF),
                Rgba::hex(0xE6F4FF),
                Rgba::hex(0x91CAFF),
            ),
            (AccentPreset::Blue, true) => (
                Rgba::hex(0x1677FF),
                Rgba::hex(0x3C89E8),
                Rgba::hex(0x111D2C),
                Rgba::hex(0x1D4E89),
            ),
        };

        if is_dark {
            Self {
                is_dark: true,
                bg_layout: Rgba::hex(0x141414),
                bg_container: Rgba::hex(0x1F1F1F),
                bg_elevated: Rgba::hex(0x26262A),
                bg_sidebar: Rgba::hex(0x1A1A1D),
                bg_hover: Rgba::hex(0x2E2E35),
                bg_active: Rgba::hex(0x383842),
                border: Rgba::hex(0x3E3E47),
                border_secondary: Rgba::hex(0x2D2D34),
                text: Rgba::hex(0xE8E8EE),
                text_secondary: Rgba::hex(0xA6A6B2),
                text_muted: Rgba::hex(0x737380),
                primary,
                primary_hover,
                primary_bg,
                primary_border,
                success: Rgba::hex(0x52C41A),
                success_bg: Rgba::hex(0x162312),
                warning: Rgba::hex(0xFAAD14),
                error: Rgba::hex(0xFF4D4F),
                error_bg: Rgba::hex(0x2A1215),
                error_border: Rgba::hex(0x58181C),
                overlay_mask: Rgba::rgba(0, 0, 0, 120),
                shadow: Rgba::rgba(0, 0, 0, 110),
                radius_sm: 6.0,
                radius: 8.0,
                radius_lg: 12.0,
            }
        } else {
            Self {
                is_dark: false,
                bg_layout: Rgba::hex(0xF5F5F7),
                bg_container: Rgba::hex(0xFFFFFF),
                bg_elevated: Rgba::hex(0xFFFFFF),
                bg_sidebar: Rgba::hex(0xFFFFFF),
                bg_hover: Rgba::hex(0xF0F0F5),
                bg_active: Rgba::hex(0xE6E6EE),
                border: Rgba::hex(0xD9D9E0),
                border_secondary: Rgba::hex(0xEBEBF0),
                text: Rgba::hex(0x1F1F24),
                text_secondary: Rgba::hex(0x595966),
                text_muted: Rgba::hex(0x8C8C99),
                primary,
                primary_hover,
                primary_bg,
                primary_border,
                success: Rgba::hex(0x52C41A),
                success_bg: Rgba::hex(0xF6FFED),
                warning: Rgba::hex(0xFAAD14),
                error: Rgba::hex(0xFF4D4F),
                error_bg: Rgba::hex(0xFFF2F0),
                error_border: Rgba::hex(0xFFCCC7),
                overlay_mask: Rgba::rgba(15, 15, 22, 112),
                shadow: Rgba::rgba(20, 20, 35, 38),
                radius_sm: 6.0,
                radius: 8.0,
                radius_lg: 12.0,
            }
        }
    }
}
