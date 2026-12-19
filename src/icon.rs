use crate::theme::Rgba;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows_numerics::Vector2;
use windows::Win32::Graphics::Direct2D::{
    ID2D1Brush, ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

/// Original geometric LiteShot brand icon generator (rounded purple aperture tile + lens mark).
pub fn create_app_hicon(size: u32, accent: Rgba) -> Option<HICON> {
    let rgba = generate_brand_rgba(size, accent);
    let mut bgra = Vec::with_capacity(rgba.len());
    for chunk in rgba.chunks_exact(4) {
        bgra.push(chunk[2]);
        bgra.push(chunk[1]);
        bgra.push(chunk[0]);
        bgra.push(chunk[3]);
    }
    let mask_bytes = vec![0u8; ((size * size + 7) / 8) as usize];
    unsafe {
        let color_bmp = CreateBitmap(
            size as i32,
            size as i32,
            1,
            32,
            Some(bgra.as_ptr() as *const _),
        );
        if color_bmp.is_invalid() {
            return None;
        }
        let mask_bmp = CreateBitmap(
            size as i32,
            size as i32,
            1,
            1,
            Some(mask_bytes.as_ptr() as *const _),
        );
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(color_bmp.into());
        if !mask_bmp.is_invalid() {
            let _ = DeleteObject(mask_bmp.into());
        }
        icon
    }
}

/// Renders LiteShot's rounded-square viewfinder icon into straight RGBA8 bytes.
pub fn generate_brand_rgba(size: u32, accent: Rgba) -> Vec<u8> {
    let mut out = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    let r = s * 0.24;
    let dark_r = (accent.r as f32 * 0.72) as f32;
    let dark_g = (accent.g as f32 * 0.65) as f32;
    let dark_b = (accent.b as f32 * 0.94).min(255.0);

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let sdf = rounded_rect_sdf(px - s * 0.5, py - s * 0.5, s * 0.46, s * 0.46, r);
            if sdf > 0.75 {
                continue;
            }
            let bg_alpha = (0.75 - sdf).clamp(0.0, 1.0);
            let t = ((px + py) / (2.0 * s)).clamp(0.0, 1.0);
            let mut cr = accent.r as f32 * (1.0 - t) + dark_r * t;
            let mut cg = accent.g as f32 * (1.0 - t) + dark_g * t;
            let mut cb = accent.b as f32 * (1.0 - t) + dark_b * t;

            // Normalized coordinates [-1, 1]
            let nx = (px - s * 0.5) / (s * 0.5);
            let ny = (py - s * 0.5) / (s * 0.5);
            let stroke = (1.6 / s.max(16.0)) * 2.1;

            // Crisp viewfinder corner brackets
            let ax = nx.abs();
            let ay = ny.abs();
            let in_corner_outer = (ax - 0.52).abs() < stroke && ay > 0.22 && ay < 0.54 + stroke
                || (ay - 0.52).abs() < stroke && ax > 0.22 && ax < 0.54 + stroke;

            // Center shutter diamond/circle ring
            let dist = (nx * nx + ny * ny).sqrt();
            let in_ring = (dist - 0.20).abs() < stroke * 0.85;
            let in_dot = dist < 0.08;

            let fg_cov = if in_corner_outer || in_ring || in_dot {
                1.0
            } else {
                0.0
            };
            if fg_cov > 0.0 {
                cr = cr * (1.0 - fg_cov) + 255.0 * fg_cov;
                cg = cg * (1.0 - fg_cov) + 255.0 * fg_cov;
                cb = cb * (1.0 - fg_cov) + 255.0 * fg_cov;
            }

            let idx = ((y * size + x) * 4) as usize;
            out[idx] = cr.clamp(0.0, 255.0) as u8;
            out[idx + 1] = cg.clamp(0.0, 255.0) as u8;
            out[idx + 2] = cb.clamp(0.0, 255.0) as u8;
            out[idx + 3] = (bg_alpha * 255.0).clamp(0.0, 255.0) as u8;
        }
    }
    out
}

fn rounded_rect_sdf(px: f32, py: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = px.abs() - hx + r;
    let qy = py.abs() - hy + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VecIcon {
    Capture,
    Scroll,
    Ocr,
    Translate,
    Copy,
    Save,
    Close,
    Check,
    Pause,
    Play,
    Swap,
    Home,
    Settings,
    Info,
    Folder,
    Refresh,
    Sun,
    Moon,
    Trash,
    ChevronDown,
    Rect,
    Circle,
    Undo,
}

/// Draws a crisp 16..24px minimalist stroke vector icon centered inside `rect`.
pub fn draw_vec_icon(
    rt: &ID2D1RenderTarget,
    icon: VecIcon,
    rect: D2D_RECT_F,
    color: Rgba,
    stroke_width: f32,
) -> Result<()> {
    let brush: ID2D1SolidColorBrush = unsafe { rt.CreateSolidColorBrush(&color.to_d2d(), None)? };
    let base_brush: ID2D1Brush = brush.into();
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let sz = (rect.right - rect.left).min(rect.bottom - rect.top);
    let u = sz / 20.0;
    let sw = stroke_width;

    let pt = |x: f32, y: f32| Vector2 {
        X: cx + (x - 10.0) * u,
        Y: cy + (y - 10.0) * u,
    };
    let line = |x1: f32, y1: f32, x2: f32, y2: f32| unsafe {
        rt.DrawLine(pt(x1, y1), pt(x2, y2), &base_brush, sw, None);
    };
    let rrect = |l: f32, t: f32, r: f32, b: f32, rad: f32| unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: cx + (l - 10.0) * u,
                top: cy + (t - 10.0) * u,
                right: cx + (r - 10.0) * u,
                bottom: cy + (b - 10.0) * u,
            },
            radiusX: rad * u,
            radiusY: rad * u,
        };
        rt.DrawRoundedRectangle(&rr, &base_brush, sw, None);
    };

    unsafe {
        match icon {
            VecIcon::Capture => {
                // Four viewfinder corners + center dot
                line(3.5, 7.2, 3.5, 3.5);
                line(3.5, 3.5, 7.2, 3.5);
                line(12.8, 3.5, 16.5, 3.5);
                line(16.5, 3.5, 16.5, 7.2);
                line(16.5, 12.8, 16.5, 16.5);
                line(16.5, 16.5, 12.8, 16.5);
                line(7.2, 16.5, 3.5, 16.5);
                line(3.5, 16.5, 3.5, 12.8);
                let el = D2D1_ELLIPSE {
                    point: pt(10.0, 10.0),
                    radiusX: 2.3 * u,
                    radiusY: 2.3 * u,
                };
                rt.DrawEllipse(&el, &base_brush, sw, None);
            }
            VecIcon::Scroll => {
                // Tall frame with down arrow
                rrect(4.2, 2.8, 15.8, 17.2, 2.0);
                line(10.0, 6.4, 10.0, 13.6);
                line(7.4, 11.2, 10.0, 13.8);
                line(12.6, 11.2, 10.0, 13.8);
                line(7.6, 6.6, 10.0, 4.8);
                line(12.4, 6.6, 10.0, 4.8);
            }
            VecIcon::Ocr => {
                // Scan frame + horizontal text lines
                line(3.2, 6.6, 3.2, 3.8);
                line(3.2, 3.8, 6.2, 3.8);
                line(13.8, 3.8, 16.8, 3.8);
                line(16.8, 3.8, 16.8, 6.6);
                line(16.8, 13.4, 16.8, 16.2);
                line(16.8, 16.2, 13.8, 16.2);
                line(6.2, 16.2, 3.2, 16.2);
                line(3.2, 16.2, 3.2, 13.4);
                line(6.2, 7.6, 13.8, 7.6);
                line(6.2, 10.2, 13.8, 10.2);
                line(6.2, 12.8, 10.8, 12.8);
            }
            VecIcon::Translate => {
                // A <-> 文 minimal geometric glyph
                line(3.5, 13.0, 6.4, 5.2);
                line(6.4, 5.2, 9.2, 13.0);
                line(4.5, 10.6, 8.2, 10.6);
                line(11.4, 6.2, 16.8, 6.2);
                line(14.1, 4.4, 14.1, 6.2);
                line(12.2, 6.2, 15.8, 13.6);
                line(16.0, 6.2, 12.0, 13.6);
                line(8.2, 15.5, 14.5, 15.5);
                line(12.8, 13.8, 14.8, 15.5);
                line(12.8, 17.2, 14.8, 15.5);
            }
            VecIcon::Copy => {
                rrect(7.2, 7.0, 16.0, 16.2, 1.8);
                line(4.2, 12.6, 4.2, 4.8);
                line(4.2, 4.8, 12.2, 4.8);
            }
            VecIcon::Save => {
                // Downward arrow into tray
                line(10.0, 3.5, 10.0, 12.2);
                line(6.6, 9.0, 10.0, 12.4);
                line(13.4, 9.0, 10.0, 12.4);
                line(4.0, 12.6, 4.0, 15.8);
                line(4.0, 15.8, 16.0, 15.8);
                line(16.0, 15.8, 16.0, 12.6);
            }
            VecIcon::Close => {
                line(5.2, 5.2, 14.8, 14.8);
                line(14.8, 5.2, 5.2, 14.8);
            }
            VecIcon::Check => {
                line(4.2, 10.4, 8.2, 14.4);
                line(8.2, 14.4, 15.8, 5.8);
            }
            VecIcon::Pause => {
                line(7.2, 4.8, 7.2, 15.2);
                line(12.8, 4.8, 12.8, 15.2);
            }
            VecIcon::Play => {
                line(6.8, 4.5, 15.2, 10.0);
                line(15.2, 10.0, 6.8, 15.5);
                line(6.8, 15.5, 6.8, 4.5);
            }
            VecIcon::Swap => {
                line(4.0, 7.6, 15.8, 7.6);
                line(13.0, 4.8, 15.8, 7.6);
                line(15.8, 12.8, 4.0, 12.8);
                line(6.8, 15.6, 4.0, 12.8);
            }
            VecIcon::Home => {
                line(3.5, 9.8, 10.0, 4.0);
                line(10.0, 4.0, 16.5, 9.8);
                line(5.2, 8.6, 5.2, 16.0);
                line(5.2, 16.0, 14.8, 16.0);
                line(14.8, 16.0, 14.8, 8.6);
                line(8.4, 16.0, 8.4, 12.0);
                line(8.4, 12.0, 11.6, 12.0);
                line(11.6, 12.0, 11.6, 16.0);
            }
            VecIcon::Settings => {
                let el = D2D1_ELLIPSE {
                    point: pt(10.0, 10.0),
                    radiusX: 3.1 * u,
                    radiusY: 3.1 * u,
                };
                rt.DrawEllipse(&el, &base_brush, sw, None);
                let outer = D2D1_ELLIPSE {
                    point: pt(10.0, 10.0),
                    radiusX: 5.8 * u,
                    radiusY: 5.8 * u,
                };
                rt.DrawEllipse(&outer, &base_brush, sw, None);
                for i in 0..8 {
                    let ang = i as f32 * std::f32::consts::FRAC_PI_4;
                    let c = ang.cos();
                    let s = ang.sin();
                    line(
                        10.0 + c * 5.8,
                        10.0 + s * 5.8,
                        10.0 + c * 7.4,
                        10.0 + s * 7.4,
                    );
                }
            }
            VecIcon::Info => {
                let el = D2D1_ELLIPSE {
                    point: pt(10.0, 10.0),
                    radiusX: 6.8 * u,
                    radiusY: 6.8 * u,
                };
                rt.DrawEllipse(&el, &base_brush, sw, None);
                line(10.0, 9.2, 10.0, 14.0);
                let dot = D2D1_ELLIPSE {
                    point: pt(10.0, 6.4),
                    radiusX: 0.7 * u,
                    radiusY: 0.7 * u,
                };
                rt.FillEllipse(&dot, &base_brush);
            }
            VecIcon::Folder => {
                line(3.2, 5.8, 8.2, 5.8);
                line(8.2, 5.8, 9.8, 7.6);
                line(9.8, 7.6, 16.8, 7.6);
                line(16.8, 7.6, 16.8, 15.6);
                line(16.8, 15.6, 3.2, 15.6);
                line(3.2, 15.6, 3.2, 5.8);
            }
            VecIcon::Refresh => {
                let r = 5.6 * u;
                for seg in 0..14 {
                    let a0 = -0.3 + seg as f32 * 0.36;
                    let a1 = a0 + 0.36;
                    rt.DrawLine(
                        Vector2 {
                            X: cx + a0.cos() * r,
                            Y: cy + a0.sin() * r,
                        },
                        Vector2 {
                            X: cx + a1.cos() * r,
                            Y: cy + a1.sin() * r,
                        },
                        &base_brush,
                        sw,
                        None,
                    );
                }
                line(15.2, 4.6, 15.6, 8.6);
                line(11.8, 8.2, 15.6, 8.6);
            }
            VecIcon::Sun => {
                let el = D2D1_ELLIPSE {
                    point: pt(10.0, 10.0),
                    radiusX: 3.3 * u,
                    radiusY: 3.3 * u,
                };
                rt.DrawEllipse(&el, &base_brush, sw, None);
                for i in 0..8 {
                    let ang = i as f32 * std::f32::consts::FRAC_PI_4;
                    let c = ang.cos();
                    let s = ang.sin();
                    line(
                        10.0 + c * 5.2,
                        10.0 + s * 5.2,
                        10.0 + c * 7.2,
                        10.0 + s * 7.2,
                    );
                }
            }
            VecIcon::Moon => {
                let r = 5.8 * u;
                for seg in 0..14 {
                    let a0 = 0.7 + seg as f32 * 0.33;
                    let a1 = a0 + 0.33;
                    rt.DrawLine(
                        Vector2 {
                            X: cx + a0.cos() * r,
                            Y: cy + a0.sin() * r,
                        },
                        Vector2 {
                            X: cx + a1.cos() * r,
                            Y: cy + a1.sin() * r,
                        },
                        &base_brush,
                        sw,
                        None,
                    );
                }
                line(13.6, 5.2, 10.5, 9.5);
                line(10.5, 9.5, 14.8, 13.6);
            }
            VecIcon::Trash => {
                line(4.5, 6.2, 15.5, 6.2);
                line(8.2, 4.2, 11.8, 4.2);
                line(6.0, 6.2, 6.6, 15.8);
                line(6.6, 15.8, 13.4, 15.8);
                line(13.4, 15.8, 14.0, 6.2);
                line(8.8, 9.0, 8.8, 13.2);
                line(11.2, 9.0, 11.2, 13.2);
            }
            VecIcon::ChevronDown => {
                line(5.8, 8.0, 10.0, 12.4);
                line(10.0, 12.4, 14.2, 8.0);
            }
            VecIcon::Rect => {
                rrect(3.4, 4.4, 16.6, 15.6, 1.5);
            }
            VecIcon::Circle => {
                let el = D2D1_ELLIPSE {
                    point: pt(10.0, 10.0),
                    radiusX: 6.4 * u,
                    radiusY: 6.4 * u,
                };
                rt.DrawEllipse(&el, &base_brush, sw, None);
            }
            VecIcon::Undo => {
                // Clean curved-back undo arrow
                line(4.4, 8.4, 7.8, 5.0);
                line(4.4, 8.4, 7.8, 11.8);
                line(4.8, 8.4, 12.2, 8.4);
                let r = 3.6 * u;
                for seg in 0..8 {
                    let a0 = -std::f32::consts::FRAC_PI_2 + seg as f32 * (std::f32::consts::PI / 8.0);
                    let a1 = a0 + std::f32::consts::PI / 8.0;
                    rt.DrawLine(
                        Vector2 {
                            X: cx + 2.2 * u + a0.cos() * r,
                            Y: cy + 2.0 * u + a0.sin() * r,
                        },
                        Vector2 {
                            X: cx + 2.2 * u + a1.cos() * r,
                            Y: cy + 2.0 * u + a1.sin() * r,
                        },
                        &base_brush,
                        sw,
                        None,
                    );
                }
                line(12.2, 15.6, 8.6, 15.6);
            }
        }
    }
    Ok(())
}
