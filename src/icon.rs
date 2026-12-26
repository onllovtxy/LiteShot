use crate::theme::Rgba;
use windows::core::{Result, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    ID2D1Brush, ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{LoadImageW, HICON, IMAGE_ICON, LR_DEFAULTCOLOR};
use windows_numerics::Vector2;

const APP_ICON_RESOURCE_ID: usize = 1;
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon_256.png");

/// Loads the embedded multi-resolution LiteShot icon at the requested size.
pub fn create_app_hicon(size: u32) -> Option<HICON> {
    let dim = size.clamp(1, i32::MAX as u32) as i32;
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let handle = LoadImageW(
            Some(hinst.into()),
            PCWSTR(APP_ICON_RESOURCE_ID as *const u16),
            IMAGE_ICON,
            dim,
            dim,
            LR_DEFAULTCOLOR,
        )
        .ok()?;
        Some(HICON(handle.0))
    }
}

/// Decodes the embedded LiteShot icon and scales it to straight RGBA8 bytes for Direct2D.
pub fn generate_brand_rgba(size: u32) -> Vec<u8> {
    let src = image::load_from_memory(APP_ICON_PNG)
        .expect("embedded LiteShot icon PNG is valid")
        .to_rgba8();
    let size = size.max(1);
    if src.width() == size && src.height() == size {
        src.into_raw()
    } else {
        image::imageops::resize(&src, size, size, image::imageops::FilterType::Lanczos3).into_raw()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VecIcon {
    Capture,
    Record,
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
    Mosaic,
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
    let arc = |acx: f32, acy: f32, rad: f32, a_start: f32, a_end: f32, steps: usize| unsafe {
        let step = (a_end - a_start) / steps as f32;
        for i in 0..steps {
            let a0 = a_start + i as f32 * step;
            let a1 = a0 + step;
            rt.DrawLine(
                pt(acx + a0.cos() * rad, acy + a0.sin() * rad),
                pt(acx + a1.cos() * rad, acy + a1.sin() * rad),
                &base_brush,
                sw,
                None,
            );
        }
    };
    let join_dot = |x: f32, y: f32| unsafe {
        let el = D2D1_ELLIPSE {
            point: pt(x, y),
            radiusX: sw * 0.5,
            radiusY: sw * 0.5,
        };
        rt.FillEllipse(&el, &base_brush);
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
            VecIcon::Record => {
                // Minimal video camera outline
                rrect(2.8, 5.4, 12.8, 14.6, 2.0);
                line(12.8, 9.0, 17.2, 6.7);
                line(17.2, 6.7, 17.2, 13.3);
                line(17.2, 13.3, 12.8, 11.0);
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
                // Four rounded scan-frame corners surrounding crisp "A"
                let pi = std::f32::consts::PI;
                line(3.2, 7.3, 3.2, 5.2);
                arc(5.2, 5.2, 2.0, pi, 1.5 * pi, 5);
                line(5.2, 3.2, 7.3, 3.2);

                line(12.7, 3.2, 14.8, 3.2);
                arc(14.8, 5.2, 2.0, 1.5 * pi, 2.0 * pi, 5);
                line(16.8, 5.2, 16.8, 7.3);

                line(16.8, 12.7, 16.8, 14.8);
                arc(14.8, 14.8, 2.0, 0.0, 0.5 * pi, 5);
                line(14.8, 16.8, 12.7, 16.8);

                line(7.3, 16.8, 5.2, 16.8);
                arc(5.2, 14.8, 2.0, 0.5 * pi, pi, 5);
                line(3.2, 14.8, 3.2, 12.7);

                line(10.0, 5.7, 6.9, 14.1);
                line(10.0, 5.7, 13.1, 14.1);
                join_dot(10.0, 5.7);
                line(7.9, 11.7, 12.1, 11.7);
            }
            VecIcon::Translate => {
                // Classic "中" (top-left) & "A" (bottom-right) paired with opposite corner hooks
                let pi = std::f32::consts::PI;
                // "中"
                rrect(3.0, 4.6, 9.2, 8.9, 0.6);
                line(6.1, 2.3, 6.1, 11.4);
                // Top-right corner bracket
                line(12.0, 3.5, 14.9, 3.5);
                arc(14.9, 5.1, 1.6, 1.5 * pi, 2.0 * pi, 5);
                line(16.5, 5.1, 16.5, 7.6);
                // Bottom-left corner bracket
                line(3.5, 12.5, 3.5, 14.9);
                arc(5.1, 14.9, 1.6, 0.5 * pi, pi, 5);
                line(5.1, 16.5, 8.0, 16.5);
                // "A"
                line(13.9, 9.7, 11.0, 17.6);
                line(13.9, 9.7, 16.8, 17.6);
                join_dot(13.9, 9.7);
                line(12.0, 15.2, 15.8, 15.2);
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
                line(3.8, 10.3, 8.0, 14.6);
                line(8.0, 14.6, 16.2, 5.5);
                join_dot(8.0, 14.6);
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
            VecIcon::Mosaic => {
                // Crisp 3x3 pixelated mosaic grid inside rounded border
                rrect(3.4, 3.4, 16.6, 16.6, 1.8);
                let origin = 4.6f32;
                let cell = 3.6f32;
                for (gx, gy) in [(0, 0), (2, 0), (1, 1), (0, 2), (2, 2)] {
                    let x0 = origin + gx as f32 * cell;
                    let y0 = origin + gy as f32 * cell;
                    let cr = D2D_RECT_F {
                        left: cx + (x0 - 10.0) * u,
                        top: cy + (y0 - 10.0) * u,
                        right: cx + (x0 + cell - 10.0) * u,
                        bottom: cy + (y0 + cell - 10.0) * u,
                    };
                    rt.FillRectangle(&cr, &base_brush);
                }
            }
            VecIcon::Undo => {
                // Clean curved-back undo arrow
                line(4.4, 8.4, 7.8, 5.0);
                line(4.4, 8.4, 7.8, 11.8);
                line(4.8, 8.4, 12.2, 8.4);
                let r = 3.6 * u;
                for seg in 0..8 {
                    let a0 =
                        -std::f32::consts::FRAC_PI_2 + seg as f32 * (std::f32::consts::PI / 8.0);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_brand_png_scales_to_requested_size() {
        let rgba = generate_brand_rgba(37);
        assert_eq!(rgba.len(), 37 * 37 * 4);
        assert!(rgba.chunks_exact(4).any(|px| px[3] == 255));
        assert!(rgba.chunks_exact(4).any(|px| px[3] == 0));
    }

    #[test]
    fn embedded_windows_icon_resource_loads() {
        assert!(create_app_hicon(32).is_some());
    }
}
