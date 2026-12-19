use crate::config::{AppConfig, ScrollMode};
use crate::d2d::{
    draw_bitmap, draw_button, draw_line, draw_text, fill_circle, fill_rect, fill_round_rect,
    stroke_rect, stroke_round_rect, Align, BtnKind, D2dCtx, FRect, FontWeight,
};
use crate::events::{post_event, AppEvent, WM_APP_SCROLL_UPDATE};
use crate::icon::VecIcon;
use crate::image_buf::{capture_rect, virtual_screen_rect, ImageBuf, ScreenRect};
use crate::stitch::{StitchOutcome, StitchState};
use crate::theme::Palette;
use crate::win_util::{
    dpi_scale_for_window, enable_rounded_corners, exclude_from_capture, focus_window_at,
    register_window_class_default, send_wheel_scroll,
};
use crate::{log_info, log_warn};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, EndPaint, GetStockObject,
    InvalidateRect, Rectangle, SelectObject, NULL_BRUSH, PAINTSTRUCT, PS_SOLID,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, PostMessageW, SetLayeredWindowAttributes,
    SetWindowPos, ShowWindow, HWND_TOPMOST, LWA_COLORKEY, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_SHOW,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CtrlBtn {
    ModeToggle,
    PauseResume,
    Ocr,
    Translate,
    Save,
    Cancel,
    FinishCopy,
}

struct SharedScroll {
    stitch: StitchState,
    auto_mode: bool,
    paused: bool,
    stopped_bottom: bool,
    limit_reached: bool,
    status_text: String,
    dirty_preview: bool,
}

struct ScrollSession {
    frame_hwnd: HWND,
    bar_hwnd: HWND,
    preview_hwnd: HWND,
    palette: Palette,
    scale: f32,
    stop_flag: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedScroll>>,
    bar_d2d: D2dCtx,
    bar_size: (u32, u32),
    bar_btns: Vec<(CtrlBtn, FRect)>,
    hovered_btn: Option<CtrlBtn>,
    preview_d2d: D2dCtx,
    preview_size: (u32, u32),
    preview_bmp: Option<ID2D1Bitmap>,
    preview_scroll_y: f32,
}

thread_local! {
    static SCROLL_SESS: RefCell<Option<ScrollSession>> = const { RefCell::new(None) };
    static SCROLL_CLASSES: RefCell<bool> = const { RefCell::new(false) };
}

pub fn start_scroll_session(
    cfg: AppConfig,
    first: ImageBuf,
    rect: ScreenRect,
) -> Result<(), String> {
    close_scroll_session();

    SCROLL_CLASSES.with(|init| {
        if !*init.borrow() {
            register_window_class_default(w!("LiteShotScrollFrame"), Some(frame_wnd_proc));
            register_window_class_default(w!("LiteShotScrollBar"), Some(bar_wnd_proc));
            register_window_class_default(w!("LiteShotScrollPreview"), Some(preview_wnd_proc));
            *init.borrow_mut() = true;
        }
    });

    let palette = Palette::from_config(cfg.theme, cfg.accent);
    let auto_mode = cfg.scroll_mode == ScrollMode::Auto;
    let init_status = if auto_mode {
        "自动滚动中".to_string()
    } else {
        "请在选区内向下滚动".to_string()
    };

    log_info!(
        "scroll session start rect={}x{} auto_mode={auto_mode}",
        rect.w,
        rect.h
    );
    // Return input focus to the app underneath the selection. Otherwise physical wheel
    // gestures and injected wheel events may be delivered to LiteShot's hidden host window.
    let focus_ok = focus_window_at(rect.x + rect.w / 2, rect.y + rect.h / 2);
    log_info!("scroll input target focused={focus_ok}");
    let shared = Arc::new(Mutex::new(SharedScroll {
        stitch: StitchState::new(first),
        auto_mode,
        paused: false,
        stopped_bottom: false,
        limit_reached: false,
        status_text: init_status,
        dirty_preview: true,
    }));
    let stop_flag = Arc::new(AtomicBool::new(false));
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let vrect = virtual_screen_rect();

    // 1. Hollow border window around capture region (click-through, color-keyed transparent hole).
    let border_pad = 3;
    let frame_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
            w!("LiteShotScrollFrame"),
            w!("LiteShot Frame"),
            WS_POPUP,
            rect.x - border_pad,
            rect.y - border_pad,
            rect.w + border_pad * 2,
            rect.h + border_pad * 2,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("创建长截图框失败: {e}"))?
    };
    unsafe {
        let _ = SetLayeredWindowAttributes(frame_hwnd, COLORREF(0x00FF00FF), 255, LWA_COLORKEY);
    }
    exclude_from_capture(frame_hwnd);

    let scale = dpi_scale_for_window(frame_hwnd);

    // 2. Floating control bar below (or above) the region.
    let bar_w = (540.0 * scale) as i32;
    let bar_h = (48.0 * scale) as i32;
    let mut bx = rect.x + (rect.w - bar_w) / 2;
    bx = bx.clamp(vrect.x + 8, (vrect.right() - bar_w - 8).max(vrect.x + 8));
    let mut by = rect.bottom() + 10;
    if by + bar_h > vrect.bottom() - 8 {
        by = (rect.y - bar_h - 10).max(vrect.y + 8);
    }

    let bar_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("LiteShotScrollBar"),
            w!("LiteShot 长截图控制栏"),
            WS_POPUP,
            bx,
            by,
            bar_w,
            bar_h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("创建长截图控制栏失败: {e}"))?
    };
    exclude_from_capture(bar_hwnd);
    enable_rounded_corners(bar_hwnd);

    // 3. Live vertical thumbnail preview strip beside selection.
    let pw = (148.0 * scale) as i32;
    let ph = rect.h.clamp((220.0 * scale) as i32, (520.0 * scale) as i32);
    let px = if rect.right() + pw + 18 <= vrect.right() {
        rect.right() + 12
    } else {
        (rect.x - pw - 12).max(vrect.x + 8)
    };
    let py = rect
        .y
        .clamp(vrect.y + 8, (vrect.bottom() - ph - 8).max(vrect.y + 8));

    let preview_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("LiteShotScrollPreview"),
            w!("LiteShot 实时预览"),
            WS_POPUP,
            px,
            py,
            pw,
            ph,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("创建长截图预览窗失败: {e}"))?
    };
    exclude_from_capture(preview_hwnd);
    enable_rounded_corners(preview_hwnd);

    let bar_d2d = D2dCtx::new().map_err(|e| format!("初始化 Direct2D 失败: {e}"))?;
    let preview_d2d = D2dCtx::new().map_err(|e| format!("初始化 Direct2D 失败: {e}"))?;

    SCROLL_SESS.with(|slot| {
        *slot.borrow_mut() = Some(ScrollSession {
            frame_hwnd,
            bar_hwnd,
            preview_hwnd,
            palette,
            scale,
            stop_flag: stop_flag.clone(),
            shared: shared.clone(),
            bar_d2d,
            bar_size: (bar_w as u32, bar_h as u32),
            bar_btns: Vec::new(),
            hovered_btn: None,
            preview_d2d,
            preview_size: (pw as u32, ph as u32),
            preview_bmp: None,
            preview_scroll_y: 0.0,
        });
    });

    unsafe {
        for h in [frame_hwnd, bar_hwnd, preview_hwnd] {
            let _ = SetWindowPos(
                h,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE
                    | SWP_SHOWWINDOW
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
            );
            let _ = ShowWindow(h, SW_SHOW);
            let _ = InvalidateRect(Some(h), None, false);
        }
    }

    // Background capture & stitching worker thread.
    let bar_hwnd_raw = bar_hwnd.0 as isize;
    let configured_step = cfg.auto_scroll_step.max(1);
    let step_notches = safe_auto_scroll_step(configured_step, rect.h);
    let interval = Duration::from_millis(cfg.auto_scroll_interval_ms.clamp(120, 1500));
    let initial_auto_mode = auto_mode;
    log_info!(
        "scroll worker config auto_step={configured_step} effective_step={step_notches} interval_ms={}",
        interval.as_millis()
    );

    thread::spawn(move || {
        let mut stale_count = 0u32;
        let mut no_match_count = 0u32;
        let mut last_auto_mode = initial_auto_mode;
        let mut was_paused = false;
        let mut last_capture_error: Option<Instant> = None;
        let settle = Duration::from_millis(((interval.as_millis() as u64 * 4) / 5).clamp(150, 400));
        // Brief settle so overlay closes cleanly before first auto-scroll tick.
        thread::sleep(Duration::from_millis(140));
        let mut last_auto_scroll = Instant::now() - interval;

        while !stop_flag.load(Ordering::Relaxed) {
            let (auto_mode_now, paused) = if let Ok(g) = shared.lock() {
                (g.auto_mode, g.paused)
            } else {
                break;
            };

            if auto_mode_now != last_auto_mode {
                last_auto_mode = auto_mode_now;
                stale_count = 0;
                no_match_count = 0;
                was_paused = false;
                last_auto_scroll = Instant::now() - interval;
            }
            if paused {
                was_paused = true;
                thread::sleep(Duration::from_millis(60));
                continue;
            }
            if was_paused {
                was_paused = false;
                stale_count = 0;
                no_match_count = 0;
                last_auto_scroll = Instant::now() - interval;
            }

            if auto_mode_now {
                let elapsed = last_auto_scroll.elapsed();
                if elapsed < interval {
                    // Never busy-loop captures while waiting for the next wheel tick: repeated
                    // unchanged frames used to trigger a false "reached bottom" pause.
                    let wait = (interval - elapsed).min(Duration::from_millis(50));
                    thread::sleep(wait);
                    continue;
                }
                let cx = rect.x + rect.w / 2;
                let cy = rect.y + rect.h / 2;
                send_wheel_scroll(cx, cy, step_notches);
                last_auto_scroll = Instant::now();
                // Allow browser/app smooth scroll animation to settle before capturing.
                thread::sleep(settle);
            } else {
                thread::sleep(Duration::from_millis(90));
            }

            if stop_flag.load(Ordering::Relaxed) {
                break;
            }

            let frame = match capture_rect(rect) {
                Ok(frame) => frame,
                Err(err) => {
                    let should_log = last_capture_error
                        .map(|t| t.elapsed() >= Duration::from_secs(2))
                        .unwrap_or(true);
                    if should_log {
                        log_warn!("scroll capture failed: {err}");
                        last_capture_error = Some(Instant::now());
                    }
                    thread::sleep(Duration::from_millis(50));
                    continue;
                }
            };

            let mut notify = false;
            let mut appended_log: Option<(u32, u32, u32)> = None;
            let mut pause_log: Option<&'static str> = None;
            if let Ok(mut g) = shared.lock() {
                let outcome = g.stitch.push_frame(frame);
                match outcome {
                    StitchOutcome::Appended(dy) => {
                        stale_count = 0;
                        no_match_count = 0;
                        g.dirty_preview = true;
                        g.stopped_bottom = false;
                        g.status_text = format!(
                            "{} · {} 帧",
                            if g.auto_mode {
                                "自动滚动中"
                            } else {
                                "手动监听中"
                            },
                            g.stitch.frame_count
                        );
                        appended_log = Some((dy, g.stitch.height, g.stitch.frame_count));
                        notify = true;
                    }
                    StitchOutcome::Unchanged => {
                        if g.auto_mode {
                            stale_count += 1;
                            no_match_count = 0;
                            if stale_count >= 4 {
                                g.paused = true;
                                g.stopped_bottom = true;
                                g.status_text = "已到底部".to_string();
                                notify = true;
                                pause_log = Some("reached bottom");
                            }
                        }
                    }
                    StitchOutcome::LimitReached => {
                        g.paused = true;
                        g.limit_reached = true;
                        g.status_text = "已达最大高度".to_string();
                        notify = true;
                        pause_log = Some("maximum height reached");
                    }
                    StitchOutcome::NoMatch => {
                        if g.auto_mode {
                            no_match_count += 1;
                            stale_count = 0;
                            if no_match_count >= 3 {
                                g.paused = true;
                                g.status_text = "页面变化无法拼接，已暂停".to_string();
                                notify = true;
                                pause_log = Some("frames did not overlap");
                            }
                        }
                    }
                    StitchOutcome::Initialized => {}
                }
            }
            if let Some((dy, total_h, frames)) = appended_log {
                log_info!("scroll appended dy={dy} total_h={total_h} frames={frames}");
            }
            if let Some(reason) = pause_log {
                let (total_h, frames) = shared
                    .lock()
                    .map(|g| (g.stitch.height, g.stitch.frame_count))
                    .unwrap_or((0, 0));
                log_info!("scroll auto paused reason={reason} total_h={total_h} frames={frames}");
            }
            if notify {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(bar_hwnd_raw as *mut _)),
                        WM_APP_SCROLL_UPDATE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    });

    Ok(())
}

/// Windows reports wheel movement in whole notches; a browser/app typically scrolls about
/// 80-120 px per notch. Cap automatic steps against the capture height so consecutive frames
/// retain enough overlap for the stitcher even when the configured step is large.
fn safe_auto_scroll_step(configured: i32, region_h: i32) -> i32 {
    let configured = configured.max(1);
    let safe = ((region_h.max(1) as f32 * 0.50) / 90.0).floor() as i32;
    configured.min(safe.max(1))
}

pub fn close_scroll_session() {
    let sess = SCROLL_SESS.with(|slot| slot.borrow_mut().take());
    if let Some(s) = sess {
        log_info!("scroll session close");
        s.stop_flag.store(true, Ordering::Relaxed);
        unsafe {
            let _ = DestroyWindow(s.frame_hwnd);
            let _ = DestroyWindow(s.bar_hwnd);
            let _ = DestroyWindow(s.preview_hwnd);
        }
    }
}

fn finish_with_action(btn: CtrlBtn) {
    let img_opt = SCROLL_SESS.with(|slot| {
        let guard = slot.borrow();
        let s = guard.as_ref()?;
        match btn {
            CtrlBtn::ModeToggle => {
                if let Ok(mut g) = s.shared.lock() {
                    g.auto_mode = !g.auto_mode;
                    g.paused = false;
                    g.stopped_bottom = false;
                    g.status_text = if g.auto_mode {
                        "自动滚动中".to_string()
                    } else {
                        "请在选区内向下滚动".to_string()
                    };
                }
                unsafe {
                    let _ = InvalidateRect(Some(s.bar_hwnd), None, false);
                }
                return None;
            }
            CtrlBtn::PauseResume => {
                if let Ok(mut g) = s.shared.lock() {
                    g.paused = !g.paused;
                    g.status_text = if g.paused {
                        "已暂停".to_string()
                    } else {
                        if g.auto_mode {
                            "自动滚动中".to_string()
                        } else {
                            "手动监听中".to_string()
                        }
                    };
                }
                unsafe {
                    let _ = InvalidateRect(Some(s.bar_hwnd), None, false);
                }
                return None;
            }
            CtrlBtn::Cancel => return Some(None),
            _ => {
                let img = s.shared.lock().ok()?.stitch.to_image_buf();
                Some(Some(img))
            }
        }
    });

    let Some(maybe_img) = img_opt else {
        return;
    };
    close_scroll_session();
    post_event(AppEvent::ScrollSessionClosed);

    if let Some(img) = maybe_img {
        match btn {
            CtrlBtn::FinishCopy => post_event(AppEvent::CopyImage(img)),
            CtrlBtn::Save => post_event(AppEvent::SaveImage(img)),
            CtrlBtn::Ocr => post_event(AppEvent::OpenOcr(img)),
            CtrlBtn::Translate => post_event(AppEvent::OpenTranslateFromImage(img)),
            _ => {}
        }
    }
}

extern "system" fn frame_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut r = windows::Win32::Foundation::RECT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut r);
                let bg = CreateSolidBrush(COLORREF(0x00FF00FF));
                windows::Win32::Graphics::Gdi::FillRect(hdc, &r, bg);
                let _ = DeleteObject(bg.into());

                let accent = SCROLL_SESS.with(|slot| {
                    slot.borrow()
                        .as_ref()
                        .map(|s| s.palette.primary.to_colorref())
                        .unwrap_or(0x00DE5492)
                });
                let pen = CreatePen(PS_SOLID, 3, COLORREF(accent));
                let old_pen = SelectObject(hdc, pen.into());
                let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                let _ = Rectangle(hdc, 1, 1, r.right - 1, r.bottom - 1);
                SelectObject(hdc, old_brush);
                SelectObject(hdc, old_pen);
                let _ = DeleteObject(pen.into());
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn paint_bar(sess: &mut ScrollSession) {
    let (w, h) = sess.bar_size;
    if sess.bar_d2d.ensure_rt(sess.bar_hwnd, w, h).is_err() {
        return;
    }
    let Some(rt_hwnd) = sess.bar_d2d.rt.as_ref() else {
        return;
    };
    let rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget = rt_hwnd;
    let p = sess.palette;
    let s = sess.scale;

    let (auto_mode, paused, stopped_bottom, img_w, img_h, frames) =
        if let Ok(g) = sess.shared.lock() {
            (
                g.auto_mode,
                g.paused,
                g.stopped_bottom,
                g.stitch.width,
                g.stitch.height,
                g.stitch.frame_count,
            )
        } else {
            return;
        };

    unsafe { rt.BeginDraw() };
    fill_rect(rt, FRect::new(0.0, 0.0, w as f32, h as f32), p.bg_elevated);
    stroke_rect(
        rt,
        FRect::new(0.5, 0.5, w as f32 - 1.0, h as f32 - 1.0),
        p.border,
        1.0,
    );

    // Status dot + dimension badge
    let dot_color = if stopped_bottom {
        p.primary
    } else if paused {
        p.warning
    } else {
        p.success
    };
    fill_circle(rt, 16.0 * s, h as f32 * 0.5, 4.5 * s, dot_color);
    let dim_txt = format!("{img_w} × {img_h} · {frames} 帧");
    draw_text(
        &sess.bar_d2d,
        rt,
        &dim_txt,
        FRect::new(26.0 * s, 0.0, 108.0 * s, h as f32),
        11.5 * s,
        FontWeight::SemiBold,
        p.text,
        Align::Left,
        false,
    );

    let cy = 9.0 * s;
    let bh = 30.0 * s;
    let gap = 5.0 * s;
    let mut cx = 138.0 * s;

    let defs: &[(CtrlBtn, f32, &str, Option<VecIcon>, BtnKind)] = &[
        (
            CtrlBtn::ModeToggle,
            56.0 * s,
            if auto_mode { "自动" } else { "手动" },
            None,
            if auto_mode {
                BtnKind::ActiveSoft
            } else {
                BtnKind::Default
            },
        ),
        (
            CtrlBtn::PauseResume,
            32.0 * s,
            "",
            Some(if paused {
                VecIcon::Play
            } else {
                VecIcon::Pause
            }),
            BtnKind::Default,
        ),
        (
            CtrlBtn::Ocr,
            56.0 * s,
            "文字",
            Some(VecIcon::Ocr),
            BtnKind::Ghost,
        ),
        (
            CtrlBtn::Translate,
            56.0 * s,
            "翻译",
            Some(VecIcon::Translate),
            BtnKind::Ghost,
        ),
        (
            CtrlBtn::Save,
            32.0 * s,
            "",
            Some(VecIcon::Save),
            BtnKind::Ghost,
        ),
        (
            CtrlBtn::Cancel,
            32.0 * s,
            "",
            Some(VecIcon::Close),
            BtnKind::Danger,
        ),
        (
            CtrlBtn::FinishCopy,
            86.0 * s,
            "完成复制",
            Some(VecIcon::Check),
            BtnKind::Primary,
        ),
    ];

    sess.bar_btns.clear();
    for (id, bw, lbl, ic, kind) in defs {
        let r = FRect::new(cx, cy, *bw, bh);
        draw_button(
            &sess.bar_d2d,
            rt,
            &p,
            r,
            lbl,
            *ic,
            *kind,
            sess.hovered_btn == Some(*id),
            s,
        );
        sess.bar_btns.push((*id, r));
        cx += *bw + gap;
    }

    let _ = unsafe { rt.EndDraw(None, None) };
}

fn paint_preview(sess: &mut ScrollSession) {
    let (w, h) = sess.preview_size;
    if sess.preview_d2d.ensure_rt(sess.preview_hwnd, w, h).is_err() {
        return;
    }
    // Rebuild bitmap only when stitch state updates.
    let (new_prev, dims_txt, status_txt) = if let Ok(mut g) = sess.shared.lock() {
        let img = if g.dirty_preview || sess.preview_bmp.is_none() {
            g.dirty_preview = false;
            Some(g.stitch.preview.clone())
        } else {
            None
        };
        (
            img,
            format!("{} × {}", g.stitch.width, g.stitch.height),
            g.status_text.clone(),
        )
    } else {
        return;
    };
    if let Some(prev_img) = new_prev {
        if prev_img.width > 0 && prev_img.height > 0 {
            sess.preview_bmp = sess.preview_d2d.create_bitmap(&prev_img).ok();
        }
    }

    let Some(rt_hwnd) = sess.preview_d2d.rt.as_ref() else {
        return;
    };
    let rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget = rt_hwnd;
    let p = sess.palette;
    let s = sess.scale;
    let header_h = 28.0 * s;
    let footer_h = 40.0 * s;

    unsafe { rt.BeginDraw() };
    fill_rect(rt, FRect::new(0.0, 0.0, w as f32, h as f32), p.bg_elevated);
    stroke_rect(
        rt,
        FRect::new(0.5, 0.5, w as f32 - 1.0, h as f32 - 1.0),
        p.border,
        1.0,
    );

    draw_text(
        &sess.preview_d2d,
        rt,
        "长图预览",
        FRect::new(10.0 * s, 0.0, w as f32 - 20.0 * s, header_h),
        11.5 * s,
        FontWeight::SemiBold,
        p.text,
        Align::Left,
        false,
    );
    draw_line(
        rt,
        0.0,
        header_h,
        w as f32,
        header_h,
        p.border_secondary,
        1.0,
    );

    let body = FRect::new(
        8.0 * s,
        header_h + 6.0 * s,
        w as f32 - 16.0 * s,
        h as f32 - header_h - footer_h - 12.0 * s,
    );
    fill_round_rect(rt, body, 4.0 * s, p.bg_layout);

    if let Some(bmp) = &sess.preview_bmp {
        let bsz = unsafe { bmp.GetSize() };
        if bsz.width > 0.0 && bsz.height > 0.0 {
            let draw_w = body.w - 4.0;
            let scale_img = draw_w / bsz.width;
            let total_h = bsz.height * scale_img;
            if total_h <= body.h {
                draw_bitmap(
                    rt,
                    bmp,
                    FRect::new(body.x + 2.0, body.y + 2.0, draw_w, total_h),
                    None,
                    false,
                );
                sess.preview_scroll_y = 0.0;
            } else {
                // Auto-follow bottom of tall preview unless scrolled up manually.
                let max_src_y = (bsz.height - body.h / scale_img).max(0.0);
                let src_y = max_src_y - sess.preview_scroll_y.clamp(0.0, max_src_y);
                let src_h = (body.h / scale_img).min(bsz.height);
                draw_bitmap(
                    rt,
                    bmp,
                    FRect::new(body.x + 2.0, body.y + 2.0, draw_w, body.h - 4.0),
                    Some(FRect::new(0.0, src_y, bsz.width, src_h)),
                    false,
                );
                // Minimal scrollbar thumb
                let thumb_h = ((body.h / total_h) * body.h).max(20.0);
                let thumb_y = body.y + (src_y / bsz.height) * body.h;
                fill_round_rect(
                    rt,
                    FRect::new(body.x + body.w - 4.0, thumb_y, 3.0, thumb_h),
                    1.5,
                    p.primary.with_alpha(180),
                );
            }
        }
    }
    stroke_round_rect(rt, body, 4.0 * s, p.border_secondary, 1.0);

    draw_line(
        rt,
        0.0,
        h as f32 - footer_h,
        w as f32,
        h as f32 - footer_h,
        p.border_secondary,
        1.0,
    );
    draw_text(
        &sess.preview_d2d,
        rt,
        &dims_txt,
        FRect::new(
            8.0 * s,
            h as f32 - footer_h + 2.0 * s,
            w as f32 - 16.0 * s,
            18.0 * s,
        ),
        10.5 * s,
        FontWeight::SemiBold,
        p.text,
        Align::Center,
        false,
    );
    draw_text(
        &sess.preview_d2d,
        rt,
        &status_txt,
        FRect::new(
            6.0 * s,
            h as f32 - footer_h + 19.0 * s,
            w as f32 - 12.0 * s,
            18.0 * s,
        ),
        9.5 * s,
        FontWeight::Normal,
        p.text_muted,
        Align::Center,
        false,
    );

    let _ = unsafe { rt.EndDraw(None, None) };
}

extern "system" fn bar_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_APP_SCROLL_UPDATE => {
            SCROLL_SESS.with(|slot| {
                if let Some(s) = slot.borrow().as_ref() {
                    unsafe {
                        let _ = InvalidateRect(Some(s.bar_hwnd), None, false);
                        let _ = InvalidateRect(Some(s.preview_hwnd), None, false);
                    }
                }
            });
            LRESULT(0)
        }
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                SCROLL_SESS.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        paint_bar(s);
                    }
                });
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            SCROLL_SESS.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    let mut hit = None;
                    for (id, r) in &s.bar_btns {
                        if r.contains(x, y) {
                            hit = Some(*id);
                            break;
                        }
                    }
                    if hit != s.hovered_btn {
                        s.hovered_btn = hit;
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let hit = SCROLL_SESS.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                for (id, r) in &s.bar_btns {
                    if r.contains(x, y) {
                        return Some(*id);
                    }
                }
                None
            });
            if let Some(btn) = hit {
                finish_with_action(btn);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == 0x1B {
                finish_with_action(CtrlBtn::Cancel);
            } else if vk == 0x0D {
                finish_with_action(CtrlBtn::FinishCopy);
            } else if vk == 0x20 {
                finish_with_action(CtrlBtn::PauseResume);
            }
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

extern "system" fn preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                SCROLL_SESS.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        paint_preview(s);
                    }
                });
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
            SCROLL_SESS.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    s.preview_scroll_y = (s.preview_scroll_y + delta * 0.6).max(0.0);
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            });
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::safe_auto_scroll_step;

    #[test]
    fn auto_scroll_step_respects_region_overlap() {
        assert_eq!(safe_auto_scroll_step(4, 347), 1);
        assert_eq!(safe_auto_scroll_step(4, 500), 2);
        assert_eq!(safe_auto_scroll_step(4, 760), 4);
        assert_eq!(safe_auto_scroll_step(0, 760), 1);
        assert_eq!(safe_auto_scroll_step(4, 1), 1);
    }
}
