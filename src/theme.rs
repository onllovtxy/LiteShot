use crate::config::{AccentPreset, ThemeMode};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    pub primary_grad_start: Rgba,
    pub primary_grad_end: Rgba,
    pub primary_glow: Rgba,
    pub aurora_bg_top: Rgba,
    pub aurora_bg_bot: Rgba,
    pub aurora_border: Rgba,
    pub aurora_chip: Rgba,
    pub hud_dark_bg: Rgba,
    pub hud_dark_border: Rgba,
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
        let (
            primary,
            primary_hover,
            primary_bg,
            primary_border,
            primary_grad_start,
            primary_grad_end,
            primary_glow,
        ) = match (accent, is_dark) {
            (AccentPreset::Purple, false) => (
                Rgba::hex(0x8B5CF6),
                Rgba::hex(0x7C3AED),
                Rgba::hex(0xF3EEFF),
                Rgba::hex(0xD3ADF7),
                Rgba::hex(0x7C3AED),
                Rgba::hex(0x6366F1),
                Rgba::rgba(139, 92, 246, 86),
            ),
            (AccentPreset::Purple, true) => (
                Rgba::hex(0x8B5CF6),
                Rgba::hex(0xA78BFA),
                Rgba::rgba(139, 92, 246, 56),
                Rgba::rgba(167, 139, 250, 118),
                Rgba::hex(0x7C3AED),
                Rgba::hex(0x6366F1),
                Rgba::rgba(139, 92, 246, 108),
            ),
            (AccentPreset::Blue, false) => (
                Rgba::hex(0x1677FF),
                Rgba::hex(0x4096FF),
                Rgba::hex(0xE8F3FF),
                Rgba::hex(0x91CAFF),
                Rgba::hex(0x2563EB),
                Rgba::hex(0x0EA5E9),
                Rgba::rgba(22, 119, 255, 82),
            ),
            (AccentPreset::Blue, true) => (
                Rgba::hex(0x1677FF),
                Rgba::hex(0x4096FF),
                Rgba::rgba(22, 119, 255, 52),
                Rgba::rgba(64, 150, 255, 118),
                Rgba::hex(0x2563EB),
                Rgba::hex(0x0EA5E9),
                Rgba::rgba(22, 119, 255, 104),
            ),
        };

        if is_dark {
            Self {
                is_dark: true,
                bg_layout: Rgba::hex(0x111216),
                bg_container: Rgba::hex(0x1B1D24),
                bg_elevated: Rgba::hex(0x22252E),
                bg_sidebar: Rgba::hex(0x16181E),
                bg_hover: Rgba::hex(0x272A35),
                bg_active: Rgba::hex(0x323645),
                border: Rgba::rgba(255, 255, 255, 30),
                border_secondary: Rgba::rgba(255, 255, 255, 18),
                text: Rgba::hex(0xF3F4F6),
                text_secondary: Rgba::hex(0xA1A8B8),
                text_muted: Rgba::hex(0x7C8496),
                primary,
                primary_hover,
                primary_bg,
                primary_border,
                primary_grad_start,
                primary_grad_end,
                primary_glow,
                aurora_bg_top: Rgba::hex(0x1E202C),
                aurora_bg_bot: Rgba::hex(0x161822),
                aurora_border: Rgba::rgba(148, 163, 255, 52),
                aurora_chip: Rgba::rgba(255, 255, 255, 18),
                hud_dark_bg: Rgba::rgba(17, 20, 27, 232),
                hud_dark_border: Rgba::rgba(255, 255, 255, 36),
                success: Rgba::hex(0x22C55E),
                success_bg: Rgba::hex(0x162312),
                warning: Rgba::hex(0xF59E0B),
                error: Rgba::hex(0xEF4444),
                error_bg: Rgba::rgba(239, 68, 68, 40),
                error_border: Rgba::rgba(239, 68, 68, 92),
                overlay_mask: Rgba::rgba(10, 12, 18, 114),
                shadow: Rgba::rgba(0, 0, 0, 120),
                radius_sm: 7.0,
                radius: 10.0,
                radius_lg: 14.0,
            }
        } else {
            Self {
                is_dark: false,
                bg_layout: Rgba::hex(0xF6F7FA),
                bg_container: Rgba::hex(0xFFFFFF),
                bg_elevated: Rgba::hex(0xFFFFFF),
                bg_sidebar: Rgba::hex(0xFFFFFF),
                bg_hover: Rgba::hex(0xF1F3F8),
                bg_active: Rgba::hex(0xE6E9F2),
                border: Rgba::rgba(15, 23, 42, 28),
                border_secondary: Rgba::rgba(15, 23, 42, 18),
                text: Rgba::hex(0x111827),
                text_secondary: Rgba::hex(0x4B5563),
                text_muted: Rgba::hex(0x6B7280),
                primary,
                primary_hover,
                primary_bg,
                primary_border,
                primary_grad_start,
                primary_grad_end,
                primary_glow,
                aurora_bg_top: Rgba::hex(0xFFFFFF),
                aurora_bg_bot: Rgba::hex(0xF5F7FF),
                aurora_border: Rgba::rgba(99, 102, 241, 48),
                aurora_chip: Rgba::rgba(15, 23, 42, 13),
                hud_dark_bg: Rgba::rgba(17, 20, 27, 230),
                hud_dark_border: Rgba::rgba(255, 255, 255, 34),
                success: Rgba::hex(0x22C55E),
                success_bg: Rgba::hex(0xECFDF5),
                warning: Rgba::hex(0xF59E0B),
                error: Rgba::hex(0xEF4444),
                error_bg: Rgba::hex(0xFEF2F2),
                error_border: Rgba::hex(0xFECACA),
                overlay_mask: Rgba::rgba(10, 12, 18, 108),
                shadow: Rgba::rgba(15, 23, 42, 34),
                radius_sm: 7.0,
                radius: 10.0,
                radius_lg: 14.0,
            }
        }
    }
}
