use crate::icon::{draw_vec_icon, VecIcon};
use crate::image_buf::ImageBuf;
use crate::theme::{Palette, Rgba};
use windows::core::Interface;
use windows::core::{w, Result};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_BITMAP_PROPERTIES, D2D1_ELLIPSE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::Vector2;

/// Lightweight Direct2D + DirectWrite drawing context per window.
pub struct D2dCtx {
    pub d2d_factory: ID2D1Factory,
    pub dwrite: IDWriteFactory,
    pub rt: Option<ID2D1HwndRenderTarget>,
    pub size: (u32, u32),
}

impl D2dCtx {
    pub fn new() -> Result<Self> {
        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        Ok(Self {
            d2d_factory,
            dwrite,
            rt: None,
            size: (0, 0),
        })
    }

    pub fn ensure_rt(
        &mut self,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<&ID2D1HwndRenderTarget> {
        let w = width.max(1);
        let h = height.max(1);
        if self.rt.is_some() && self.size != (w, h) {
            let resize_ok = self
                .rt
                .as_ref()
                .map(|rt| {
                    unsafe {
                        rt.Resize(&D2D_SIZE_U {
                            width: w,
                            height: h,
                        })
                    }
                    .is_ok()
                })
                .unwrap_or(false);
            if resize_ok {
                self.size = (w, h);
            } else {
                // Recreate render target cleanly if Resize failed (e.g. device lost / mode change).
                self.rt = None;
            }
        }
        if self.rt.is_none() {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                dpiX: 96.0,
                dpiY: 96.0,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                ..Default::default()
            };
            let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: w,
                    height: h,
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let rt = unsafe { self.d2d_factory.CreateHwndRenderTarget(&props, &hprops)? };
            self.rt = Some(rt);
            self.size = (w, h);
        }
        Ok(self.rt.as_ref().unwrap())
    }

    pub fn handle_end_draw(&mut self, res: Result<()>) {
        if let Err(err) = res {
            // D2DERR_RECREATE_TARGET (0x8899000C) or device reset: drop RT so next paint recreates cleanly.
            if err.code().0 as u32 == 0x8899_000C {
                self.rt = None;
                self.size = (0, 0);
            }
        }
    }

    #[allow(dead_code)]
    pub fn drop_rt(&mut self) {
        self.rt = None;
        self.size = (0, 0);
    }

    pub fn text_format(
        &self,
        size: f32,
        weight: FontWeight,
        align: Align,
        wrap: bool,
    ) -> Result<IDWriteTextFormat> {
        self.text_format_with_family(w!("Microsoft YaHei UI"), size, weight, align, wrap)
    }

    pub fn mono_text_format(
        &self,
        size: f32,
        weight: FontWeight,
        align: Align,
    ) -> Result<IDWriteTextFormat> {
        self.text_format_with_family(w!("Consolas"), size, weight, align, false)
    }

    fn text_format_with_family(
        &self,
        family: windows::core::PCWSTR,
        size: f32,
        weight: FontWeight,
        align: Align,
        wrap: bool,
    ) -> Result<IDWriteTextFormat> {
        let dw_weight = match weight {
            FontWeight::Normal => DWRITE_FONT_WEIGHT_NORMAL,
            FontWeight::Medium => DWRITE_FONT_WEIGHT_MEDIUM,
            FontWeight::SemiBold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            FontWeight::Bold => DWRITE_FONT_WEIGHT_BOLD,
        };
        let fmt: IDWriteTextFormat = unsafe {
            self.dwrite.CreateTextFormat(
                family,
                None,
                dw_weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("zh-CN"),
            )?
        };
        unsafe {
            match align {
                Align::Left => {
                    let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                    let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                }
                Align::Center => {
                    let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                    let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                }
                Align::Right => {
                    let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
                    let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                }
                Align::TopLeft => {
                    let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                    let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
                }
            }
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
        }
        Ok(fmt)
    }

    pub fn measure_text_width(&self, text: &str, size: f32, weight: FontWeight) -> f32 {
        let Ok(fmt) = self.text_format(size, weight, Align::Left, false) else {
            return text.chars().count() as f32 * size * 0.8;
        };
        self.measure_with_format(text, &fmt, size)
    }

    pub fn measure_mono_text_width(&self, text: &str, size: f32, weight: FontWeight) -> f32 {
        let Ok(fmt) = self.mono_text_format(size, weight, Align::Left) else {
            return text.chars().count() as f32 * size * 0.62;
        };
        self.measure_with_format(text, &fmt, size)
    }

    fn measure_with_format(&self, text: &str, fmt: &IDWriteTextFormat, size: f32) -> f32 {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let layout: Result<IDWriteTextLayout> =
            unsafe { self.dwrite.CreateTextLayout(&utf16, fmt, 4000.0, 200.0) };
        if let Ok(layout) = layout {
            let mut m = DWRITE_TEXT_METRICS::default();
            if unsafe { layout.GetMetrics(&mut m) }.is_ok() {
                return m.widthIncludingTrailingWhitespace;
            }
        }
        text.chars().count() as f32 * size * 0.72
    }

    pub fn create_bitmap(&self, img: &ImageBuf) -> Result<ID2D1Bitmap> {
        let rt: ID2D1RenderTarget = self
            .rt
            .as_ref()
            .expect("render target initialized")
            .cast()?;
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe {
            rt.CreateBitmap(
                D2D_SIZE_U {
                    width: img.width.max(1),
                    height: img.height.max(1),
                },
                Some(img.bgra.as_ptr() as *const _),
                img.width.max(1) * 4,
                &props,
            )
        }
    }

    pub fn create_bitmap_from_rgba(
        &self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<ID2D1Bitmap> {
        let rt: ID2D1RenderTarget = self
            .rt
            .as_ref()
            .expect("render target initialized")
            .cast()?;
        let mut bgra = Vec::with_capacity(rgba.len());
        for c in rgba.chunks_exact(4) {
            // Premultiplied BGRA for Direct2D alpha blending.
            let a = c[3] as u32;
            bgra.push(((c[2] as u32 * a) / 255) as u8);
            bgra.push(((c[1] as u32 * a) / 255) as u8);
            bgra.push(((c[0] as u32 * a) / 255) as u8);
            bgra.push(c[3]);
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode:
                    windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe {
            rt.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(bgra.as_ptr() as *const _),
                width * 4,
                &props,
            )
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum FontWeight {
    Normal,
    Medium,
    SemiBold,
    Bold,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub enum Align {
    Left,
    Center,
    Right,
    TopLeft,
}

#[derive(Debug, Clone, Copy)]
pub struct FRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl FRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn inset(self, d: f32) -> Self {
        Self {
            x: self.x + d,
            y: self.y + d,
            w: (self.w - 2.0 * d).max(0.0),
            h: (self.h - 2.0 * d).max(0.0),
        }
    }
}

pub fn brush(rt: &ID2D1RenderTarget, color: Rgba) -> Result<ID2D1SolidColorBrush> {
    unsafe { rt.CreateSolidColorBrush(&color.to_d2d(), None) }
}

pub fn fill_rect(rt: &ID2D1RenderTarget, r: FRect, color: Rgba) {
    if let Ok(b) = brush(rt, color) {
        unsafe { rt.FillRectangle(&r.to_d2d(), &b) };
    }
}

pub fn stroke_rect(rt: &ID2D1RenderTarget, r: FRect, color: Rgba, width: f32) {
    if let Ok(b) = brush(rt, color) {
        unsafe { rt.DrawRectangle(&r.to_d2d(), &b, width, None) };
    }
}

pub fn fill_round_rect(rt: &ID2D1RenderTarget, r: FRect, radius: f32, color: Rgba) {
    if let Ok(b) = brush(rt, color) {
        let rr = D2D1_ROUNDED_RECT {
            rect: r.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { rt.FillRoundedRectangle(&rr, &b) };
    }
}

pub fn fill_round_rect_gradient(
    rt: &ID2D1RenderTarget,
    r: FRect,
    radius: f32,
    c0: Rgba,
    c1: Rgba,
    diagonal: bool,
) {
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: c0.to_d2d(),
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: c1.to_d2d(),
        },
    ];
    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: Vector2 { X: r.x, Y: r.y },
        endPoint: if diagonal {
            Vector2 {
                X: r.x + r.w,
                Y: r.y + r.h,
            }
        } else {
            Vector2 {
                X: r.x,
                Y: r.y + r.h,
            }
        },
    };
    unsafe {
        if let Ok(col) = rt.CreateGradientStopCollection(
            &stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        ) {
            if let Ok(gb) = rt.CreateLinearGradientBrush(&props, None, &col) {
                let rr = D2D1_ROUNDED_RECT {
                    rect: r.to_d2d(),
                    radiusX: radius,
                    radiusY: radius,
                };
                rt.FillRoundedRectangle(&rr, &gb);
            }
        }
    }
}

pub fn fill_rect_gradient_vertical(
    rt: &ID2D1RenderTarget,
    r: FRect,
    c_top: Rgba,
    c_bot: Rgba,
) {
    fill_round_rect_gradient(rt, r, 0.0, c_top, c_bot, false);
}

pub fn draw_soft_card(
    rt: &ID2D1RenderTarget,
    r: FRect,
    radius: f32,
    fill: Rgba,
    border: Rgba,
    shadow: Rgba,
    is_dark: bool,
) {
    // Subtle physical elevation shadow (cleaner and tighter than heavy popover shadows).
    let passes: &[(f32, f32, f32)] = if is_dark {
        &[(4.0, 2.5, 0.28), (1.5, 1.0, 0.35)]
    } else {
        &[(5.0, 2.5, 0.20), (2.0, 1.0, 0.30)]
    };
    for &(spread, dy, alpha_scale) in passes {
        let sr = FRect::new(
            r.x - spread * 0.4,
            r.y + dy - spread * 0.2,
            r.w + spread * 0.8,
            r.h + spread * 0.8,
        );
        let c = shadow.with_alpha((shadow.a as f32 * alpha_scale) as u8);
        fill_round_rect(rt, sr, radius + spread * 0.25, c);
    }
    fill_round_rect(rt, r, radius, fill);
    stroke_round_rect(rt, r, radius, border, 1.0);
}

pub fn stroke_round_rect(rt: &ID2D1RenderTarget, r: FRect, radius: f32, color: Rgba, width: f32) {
    if let Ok(b) = brush(rt, color) {
        let rr = D2D1_ROUNDED_RECT {
            rect: r.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { rt.DrawRoundedRectangle(&rr, &b, width, None) };
    }
}

pub fn draw_line(
    rt: &ID2D1RenderTarget,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    color: Rgba,
    width: f32,
) {
    if let Ok(b) = brush(rt, color) {
        unsafe {
            rt.DrawLine(
                Vector2 { X: x1, Y: y1 },
                Vector2 { X: x2, Y: y2 },
                &b,
                width,
                None,
            );
        }
    }
}

pub fn fill_circle(rt: &ID2D1RenderTarget, cx: f32, cy: f32, radius: f32, color: Rgba) {
    if let Ok(b) = brush(rt, color) {
        let el = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { rt.FillEllipse(&el, &b) };
    }
}

#[allow(dead_code)]
pub fn stroke_circle(
    rt: &ID2D1RenderTarget,
    cx: f32,
    cy: f32,
    radius: f32,
    color: Rgba,
    width: f32,
) {
    stroke_ellipse(rt, cx, cy, radius, radius, color, width);
}

pub fn stroke_ellipse(
    rt: &ID2D1RenderTarget,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    color: Rgba,
    width: f32,
) {
    if let Ok(b) = brush(rt, color) {
        let el = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: rx,
            radiusY: ry,
        };
        unsafe { rt.DrawEllipse(&el, &b, width, None) };
    }
}

pub fn draw_shadow_card(
    rt: &ID2D1RenderTarget,
    r: FRect,
    radius: f32,
    fill: Rgba,
    border: Rgba,
    shadow: Rgba,
) {
    // Soft 3-pass drop shadow simulating Ant Design box-shadow.
    for (spread, dy, alpha_scale) in [(6.0, 4.0, 0.28), (3.5, 2.0, 0.42), (1.5, 1.0, 0.55)] {
        let sr = FRect::new(
            r.x - spread * 0.5,
            r.y + dy - spread * 0.3,
            r.w + spread,
            r.h + spread,
        );
        let c = shadow.with_alpha((shadow.a as f32 * alpha_scale) as u8);
        fill_round_rect(rt, sr, radius + spread * 0.35, c);
    }
    fill_round_rect(rt, r, radius, fill);
    stroke_round_rect(rt, r, radius, border, 1.0);
}

pub fn draw_mono_text(
    ctx: &D2dCtx,
    rt: &ID2D1RenderTarget,
    text: &str,
    r: FRect,
    size: f32,
    weight: FontWeight,
    color: Rgba,
    align: Align,
) {
    if text.is_empty() {
        return;
    }
    let Ok(fmt) = ctx.mono_text_format(size, weight, align) else {
        draw_text(ctx, rt, text, r, size, weight, color, align, false);
        return;
    };
    let Ok(b) = brush(rt, color) else {
        return;
    };
    let utf16: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        rt.DrawText(
            &utf16,
            &fmt,
            &r.to_d2d(),
            &b,
            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

pub fn draw_text(
    ctx: &D2dCtx,
    rt: &ID2D1RenderTarget,
    text: &str,
    r: FRect,
    size: f32,
    weight: FontWeight,
    color: Rgba,
    align: Align,
    wrap: bool,
) {
    if text.is_empty() {
        return;
    }
    let Ok(fmt) = ctx.text_format(size, weight, align, wrap) else {
        return;
    };
    let Ok(b) = brush(rt, color) else {
        return;
    };
    let utf16: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        rt.DrawText(
            &utf16,
            &fmt,
            &r.to_d2d(),
            &b,
            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

pub fn draw_bitmap(
    rt: &ID2D1RenderTarget,
    bmp: &ID2D1Bitmap,
    dst: FRect,
    src: Option<FRect>,
    nearest: bool,
) {
    let mode = if nearest {
        D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR
    } else {
        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR
    };
    let src_d2d = src.map(|s| s.to_d2d());
    unsafe {
        rt.DrawBitmap(
            bmp,
            Some(&dst.to_d2d()),
            1.0,
            mode,
            src_d2d.as_ref().map(|r| r as *const _),
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Default,
    Primary,
    Ghost,
    Danger,
    Success,
    ActiveSoft,
}

pub fn draw_button(
    ctx: &D2dCtx,
    rt: &ID2D1RenderTarget,
    p: &Palette,
    r: FRect,
    label: &str,
    icon: Option<VecIcon>,
    kind: BtnKind,
    hovered: bool,
    scale: f32,
) {
    draw_button_with_radius(
        ctx,
        rt,
        p,
        r,
        label,
        icon,
        kind,
        hovered,
        scale,
        p.radius_sm * scale,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn draw_button_with_radius(
    ctx: &D2dCtx,
    rt: &ID2D1RenderTarget,
    p: &Palette,
    r: FRect,
    label: &str,
    icon: Option<VecIcon>,
    kind: BtnKind,
    hovered: bool,
    scale: f32,
    radius: f32,
) {
    let (bg, border, fg) = match kind {
        BtnKind::Primary => (
            if hovered { p.primary_hover } else { p.primary },
            if hovered { p.primary_hover } else { p.primary },
            Rgba::rgb(255, 255, 255),
        ),
        BtnKind::Default => (
            if hovered { p.bg_hover } else { p.bg_container },
            if hovered { p.primary } else { p.border },
            if hovered { p.primary } else { p.text },
        ),
        BtnKind::Ghost => (
            if hovered {
                p.bg_hover
            } else {
                Rgba::rgba(0, 0, 0, 0)
            },
            Rgba::rgba(0, 0, 0, 0),
            if hovered { p.text } else { p.text_secondary },
        ),
        BtnKind::Danger => (
            if hovered {
                p.error_bg
            } else {
                Rgba::rgba(0, 0, 0, 0)
            },
            if hovered {
                p.error_border
            } else {
                Rgba::rgba(0, 0, 0, 0)
            },
            p.error,
        ),
        BtnKind::Success => (
            if hovered {
                p.success_bg
            } else {
                Rgba::rgba(0, 0, 0, 0)
            },
            if hovered {
                p.success.with_alpha(96)
            } else {
                Rgba::rgba(0, 0, 0, 0)
            },
            p.success,
        ),
        BtnKind::ActiveSoft => (p.primary_bg, p.primary_border, p.primary),
    };
    if bg.a > 0 {
        fill_round_rect(rt, r, radius, bg);
    }
    if border.a > 0 {
        stroke_round_rect(rt, r, radius, border, 1.0);
    }
    let font_sz = 12.5 * scale;
    if let Some(ic) = icon {
        if label.is_empty() {
            let icon_sz = (17.0 * scale).min(r.h - 6.0 * scale);
            let ir = FRect::new(
                r.x + (r.w - icon_sz) * 0.5,
                r.y + (r.h - icon_sz) * 0.5,
                icon_sz,
                icon_sz,
            );
            let _ = draw_vec_icon(rt, ic, ir.to_d2d(), fg, 1.55 * scale);
        } else {
            let icon_sz = 15.0 * scale;
            let gap = 5.0 * scale;
            let tw = ctx.measure_text_width(label, font_sz, FontWeight::Medium);
            let total = icon_sz + gap + tw;
            let sx = r.x + (r.w - total) * 0.5;
            let ir = FRect::new(sx, r.y + (r.h - icon_sz) * 0.5, icon_sz, icon_sz);
            let _ = draw_vec_icon(rt, ic, ir.to_d2d(), fg, 1.5 * scale);
            let tr = FRect::new(sx + icon_sz + gap, r.y, tw + 6.0 * scale, r.h);
            draw_text(
                ctx,
                rt,
                label,
                tr,
                font_sz,
                FontWeight::Medium,
                fg,
                Align::Left,
                false,
            );
        }
    } else {
        draw_text(
            ctx,
            rt,
            label,
            r,
            font_sz,
            FontWeight::Medium,
            fg,
            Align::Center,
            false,
        );
    }
}
