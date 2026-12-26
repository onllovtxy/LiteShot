use crate::config::{AppConfig, ScrollMode};
use crate::cursor::{set_system_cursor, track_mouse_leave, CursorKind, WM_MOUSELEAVE_MSG};
use crate::d2d::{
    draw_bitmap, draw_line, draw_mono_text, draw_text, fill_circle, fill_rect_gradient_vertical,
    fill_round_rect, fill_round_rect_gradient, stroke_round_rect, Align, D2dCtx, FRect, FontWeight,
};
use crate::events::{post_event, AppEvent, WM_APP_SCROLL_UPDATE};
use crate::icon::{draw_vec_icon, VecIcon};
use crate::image_buf::{capture_rect, ImageBuf, ScreenRect};
use crate::stitch::{frames_nearly_equal, StitchOutcome, StitchState};
use crate::theme::{Palette, Rgba};
use crate::win_util::{
    cursor_screen_pos, dpi_scale_for_window, enable_rounded_corners, exclude_from_capture,
    focus_window_at, monitor_work_area_for_rect, post_wheel_scroll, register_window_class_default,
    send_wheel_input,
};
use crate::{log_info, log_warn};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint, GetDC,
    InvalidateRect, ReleaseDC, ScreenToClient, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, KillTimer, PostMessageW, SetTimer,
    SetWindowPos, ShowWindow, UpdateLayeredWindow, HTCLIENT, HWND_TOPMOST, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_DESTROY,
    WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_SETCURSOR, WM_TIMER, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

const SCROLL_ESC_HOTKEY_ID: i32 = 9001;
const PULSE_TIMER_ID: usize = 9002;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CtrlBtn {
    ModeAuto,
    ModeManual,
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
    no_match_warn: bool,
    status_text: String,
    dirty_preview: bool,
}

struct ScrollSession {
    frame_hwnd: HWND,
    bar_hwnd: HWND,
    preview_hwnd: HWND,
    capture_rect: ScreenRect,
    palette: Palette,
    scale: f32,
    stop_flag: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedScroll>>,
    bar_d2d: D2dCtx,
    bar_size: (u32, u32),
    bar_btns: Vec<(CtrlBtn, FRect)>,
    hovered_btn: Option<CtrlBtn>,
    pulse_tick: u32,
    preview_d2d: D2dCtx,
    preview_size: (u32, u32),
    preview_bmp: Option<ID2D1Bitmap>,
    preview_scroll_y: f32,
    preview_max_scroll_y: f32,
}

thread_local! {
    static SCROLL_SESS: RefCell<Option<ScrollSession>> = const { RefCell::new(None) };
    static SCROLL_CLASSES: RefCell<bool> = const { RefCell::new(false) };
}

fn rect_contains_point(r: ScreenRect, x: i32, y: i32) -> bool {
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

/// Computes non-overlapping monitor-aware screen rects for the Style D Soft Aurora
/// control bar and live preview strip.
fn compute_scroll_chrome_layout(
    rect: ScreenRect,
    work: ScreenRect,
    scale: f32,
) -> (ScreenRect, ScreenRect) {
    let bar_w = (572.0 * scale) as i32;
    let bar_h = (50.0 * scale) as i32;
    let bx = (rect.x + (rect.w - bar_w) / 2)
        .clamp(work.x + 8, (work.right() - bar_w - 8).max(work.x + 8));
    let by = if rect.bottom() + 12 + bar_h <= work.bottom() - 8 {
        rect.bottom() + 12
    } else if rect.y - bar_h - 12 >= work.y + 8 {
        rect.y - bar_h - 12
    } else {
        // Maximized / tall capture: dock cleanly near bottom-center instead of covering top tabs.
        (work.bottom() - bar_h - 12).max(work.y + 8)
    };
    let bar_rect = ScreenRect {
        x: bx,
        y: by,
        w: bar_w,
        h: bar_h,
    };

    let pw = (144.0 * scale) as i32;
    let max_ph = (work.h - 16).max(160);
    let ph = rect
        .h
        .clamp((230.0 * scale) as i32, (520.0 * scale) as i32)
        .min(max_ph);
    let px = if rect.right() + pw + 20 <= work.right() {
        rect.right() + 14
    } else if rect.x - pw - 20 >= work.x {
        rect.x - pw - 14
    } else {
        // Inside right edge so left navigation sidebars stay unobstructed.
        (work.right() - pw - 12).max(work.x + 8)
    };
    let mut py = rect
        .y
        .clamp(work.y + 8, (work.bottom() - ph - 8).max(work.y + 8));

    // Prevent preview strip from overlapping the control bar when both dock inside the monitor.
    let horiz_overlap = px < bar_rect.right() + 6 && px + pw + 6 > bar_rect.x;
    if horiz_overlap && py + ph + 6 > bar_rect.y && py < bar_rect.bottom() + 6 {
        let above = bar_rect.y - ph - 8;
        if above >= work.y + 8 {
            py = above;
        }
    }
    let preview_rect = ScreenRect {
        x: px,
        y: py,
        w: pw,
        h: ph,
    };
    (bar_rect, preview_rect)
}

/// Renders a crisp per-pixel-alpha rounded capture frame with soft Aurora outer glow
/// via `UpdateLayeredWindow`, keeping the interior 100% transparent and click-through.
fn update_aurora_frame_window(
    hwnd: HWND,
    frame_x: i32,
    frame_y: i32,
    win_w: i32,
    win_h: i32,
    pad: i32,
    accent: Rgba,
    scale: f32,
) {
    if win_w <= 0 || win_h <= 0 {
        return;
    }
    let w = win_w as usize;
    let h = win_h as usize;
    let bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: win_w,
            biHeight: -win_h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return;
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return;
        }
        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(
            Some(mem_dc),
            &bi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            None,
            0,
        ) else {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return;
        };
        if !bits_ptr.is_null() {
            let pixels = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, w * h * 4);
            pixels.fill(0);

            let cx = w as f32 * 0.5;
            let cy = h as f32 * 0.5;
            let pad_f = pad as f32;
            let border_w = (2.0 * scale).max(1.8);
            let glow_span = (pad_f - border_w).max(2.0);
            let radius = (7.0 * scale).min((w.min(h) as f32 * 0.25).max(2.0));
            let inner_hx = (w as f32 * 0.5 - pad_f + 0.5).max(radius);
            let inner_hy = (h as f32 * 0.5 - pad_f + 0.5).max(radius);
            let margin_band = (pad as usize + radius.ceil() as usize + 2).min(w / 2).min(h / 2);

            let ar = accent.r as f32;
            let ag = accent.g as f32;
            let ab = accent.b as f32;

            for y in 0..h {
                let in_middle_y = y >= margin_band && y < h.saturating_sub(margin_band);
                let fy = y as f32 + 0.5;
                let row_off = y * w * 4;
                let mut draw_pixel = |x: usize| {
                    let fx = x as f32 + 0.5;
                    let qx = (fx - cx).abs() - (inner_hx - radius);
                    let qy = (fy - cy).abs() - (inner_hy - radius);
                    let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius;
                    if dist < -0.75 || dist > pad_f {
                        return;
                    }
                    let alpha = if dist <= border_w {
                        // Crisp 2px anti-aliased border ring.
                        let inner_aa = (dist + 0.75).clamp(0.0, 1.0);
                        let outer_aa = (border_w + 0.6 - dist).clamp(0.0, 1.0);
                        (inner_aa * outer_aa).clamp(0.0, 1.0)
                    } else {
                        // Soft Aurora outer glow halo.
                        let t = (1.0 - (dist - border_w) / glow_span).clamp(0.0, 1.0);
                        0.40 * t * t
                    };
                    if alpha <= 0.002 {
                        return;
                    }
                    let a = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
                    let idx = row_off + x * 4;
                    pixels[idx] = (ab * alpha).round().clamp(0.0, 255.0) as u8;
                    pixels[idx + 1] = (ag * alpha).round().clamp(0.0, 255.0) as u8;
                    pixels[idx + 2] = (ar * alpha).round().clamp(0.0, 255.0) as u8;
                    pixels[idx + 3] = a;
                };

                if in_middle_y {
                    for x in 0..margin_band {
                        draw_pixel(x);
                    }
                    for x in w.saturating_sub(margin_band)..w {
                        draw_pixel(x);
                    }
                } else {
                    for x in 0..w {
                        draw_pixel(x);
                    }
                }
            }
        }

        let old = SelectObject(mem_dc, dib.into());
        let dst_pt = POINT {
            x: frame_x,
            y: frame_y,
        };
        let src_pt = POINT { x: 0, y: 0 };
        let sz = SIZE {
            cx: win_w,
            cy: win_h,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            hwnd,
            Some(screen_dc),
            Some(&dst_pt),
            Some(&sz),
            Some(mem_dc),
            Some(&src_pt),
            windows::Win32::Foundation::COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(mem_dc, old);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
    }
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
        "scroll session start rect={}x{} at ({},{}) auto_mode={auto_mode}",
        rect.w,
        rect.h,
        rect.x,
        rect.y
    );
    let focus_ok = focus_window_at(rect.x + rect.w / 2, rect.y + rect.h / 2);
    log_info!("scroll input target focused={focus_ok}");

    let shared = Arc::new(Mutex::new(SharedScroll {
        stitch: StitchState::new(first),
        auto_mode,
        paused: false,
        stopped_bottom: false,
        limit_reached: false,
        no_match_warn: false,
        status_text: init_status,
        dirty_preview: true,
    }));
    let stop_flag = Arc::new(AtomicBool::new(false));
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let work_area = monitor_work_area_for_rect(rect);

    // 1. Hollow per-pixel-alpha Aurora glow frame around capture region (click-through).
    let approx_scale = dpi_scale_for_window(HWND::default());
    let frame_pad = (8.0 * approx_scale).round() as i32;
    let frame_x = rect.x - frame_pad;
    let frame_y = rect.y - frame_pad;
    let frame_w = rect.w + frame_pad * 2;
    let frame_h = rect.h + frame_pad * 2;
    let frame_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
            w!("LiteShotScrollFrame"),
            w!("LiteShot Frame"),
            WS_POPUP,
            frame_x,
            frame_y,
            frame_w,
            frame_h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("创建长截图框失败: {e}"))?
    };
    let _ = exclude_from_capture(frame_hwnd);
    let scale = dpi_scale_for_window(frame_hwnd);
    update_aurora_frame_window(
        frame_hwnd,
        frame_x,
        frame_y,
        frame_w,
        frame_h,
        frame_pad,
        palette.primary,
        scale,
    );

    let (bar_rect, preview_rect) = compute_scroll_chrome_layout(rect, work_area, scale);

    // 2. Floating Soft Aurora control bar.
    let bar_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("LiteShotScrollBar"),
            w!("LiteShot 长截图控制栏"),
            WS_POPUP,
            bar_rect.x,
            bar_rect.y,
            bar_rect.w,
            bar_rect.h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("创建长截图控制栏失败: {e}"))?
    };
    let _ = exclude_from_capture(bar_hwnd);
    enable_rounded_corners(bar_hwnd);

    // 3. Live Soft Aurora vertical thumbnail preview strip.
    let preview_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("LiteShotScrollPreview"),
            w!("LiteShot 实时预览"),
            WS_POPUP,
            preview_rect.x,
            preview_rect.y,
            preview_rect.w,
            preview_rect.h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("创建长截图预览窗失败: {e}"))?
    };
    let _ = exclude_from_capture(preview_hwnd);
    enable_rounded_corners(preview_hwnd);

    // Allow Esc to cancel an active scrolling capture even though the bar is WS_EX_NOACTIVATE.
    unsafe {
        let _ = RegisterHotKey(
            Some(bar_hwnd),
            SCROLL_ESC_HOTKEY_ID,
            MOD_NOREPEAT,
            VK_ESCAPE.0 as u32,
        );
    }

    let bar_d2d = D2dCtx::new().map_err(|e| format!("初始化 Direct2D 失败: {e}"))?;
    let preview_d2d = D2dCtx::new().map_err(|e| format!("初始化 Direct2D 失败: {e}"))?;

    SCROLL_SESS.with(|slot| {
        *slot.borrow_mut() = Some(ScrollSession {
            frame_hwnd,
            bar_hwnd,
            preview_hwnd,
            capture_rect: rect,
            palette,
            scale,
            stop_flag: stop_flag.clone(),
            shared: shared.clone(),
            bar_d2d,
            bar_size: (bar_rect.w as u32, bar_rect.h as u32),
            bar_btns: Vec::new(),
            hovered_btn: None,
            pulse_tick: 0,
            preview_d2d,
            preview_size: (preview_rect.w as u32, preview_rect.h as u32),
            preview_bmp: None,
            preview_scroll_y: 0.0,
            preview_max_scroll_y: 0.0,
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
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
            );
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            if h != frame_hwnd {
                let _ = InvalidateRect(Some(h), None, false);
            }
        }
        SetTimer(Some(bar_hwnd), PULSE_TIMER_ID, 85, None);
    }

    // Background capture & stitching worker thread.
    let bar_hwnd_raw = bar_hwnd.0 as isize;
    let configured_max_notches = cfg.auto_scroll_step.clamp(1, 6);
    let base_interval = Duration::from_millis(cfg.auto_scroll_interval_ms.clamp(120, 1500));
    let initial_auto_mode = auto_mode;
    log_info!(
        "scroll worker config configured_step={configured_max_notches} interval_ms={}",
        base_interval.as_millis()
    );

    thread::spawn(move || {
        let post_ui_update = || unsafe {
            let _ = PostMessageW(
                Some(HWND(bar_hwnd_raw as *mut _)),
                WM_APP_SCROLL_UPDATE,
                WPARAM(0),
                LPARAM(0),
            );
        };

        // Allow overlay destruction and target-window focus activation to settle, then
        // re-capture Frame 0 live so initial pixels match the active focused target state.
        thread::sleep(Duration::from_millis(110));
        if stop_flag.load(Ordering::Relaxed) {
            return;
        }
        if let Ok(live_first) = capture_rect(rect) {
            if let Ok(mut g) = shared.lock() {
                g.stitch.reset_first_frame(live_first);
                g.dirty_preview = true;
            }
            post_ui_update();
        }

        let mut stale_count = 0u32;
        let mut no_match_count = 0u32;
        let mut manual_no_match = 0u32;
        let mut last_auto_mode = initial_auto_mode;
        let mut was_paused = false;
        let mut last_capture_error: Option<Instant> = None;

        // Auto-scroll state: start gently at 1 wheel notch (-120) via non-intrusive
        // PostMessageW(WM_MOUSEWHEEL), calibrating step size from observed dy and falling
        // back to SendInput only when the target ignores posted wheel messages.
        let mut auto_delta: i32 = -120;
        let mut use_send_input_fallback = false;
        let mut post_miss_streak = 0u32;

        // Manual-mode settle tracking: captures at ~28 FPS so fast wheel flicks never lose
        // overlap, while batching tiny smooth-scroll micro-frames until displacement grows or settles.
        let mut prev_manual_poll: Option<ImageBuf> = None;
        let mut manual_has_pending_settle = false;

        let poll_step = Duration::from_millis(35);
        let min_detect_wait = Duration::from_millis(200);
        let max_settle_wait = base_interval
            .max(Duration::from_millis(420))
            .min(Duration::from_millis(750));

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
                manual_no_match = 0;
                post_miss_streak = 0;
                auto_delta = -120;
                was_paused = false;
                prev_manual_poll = None;
                manual_has_pending_settle = false;
            }
            if paused {
                was_paused = true;
                prev_manual_poll = None;
                manual_has_pending_settle = false;
                thread::sleep(Duration::from_millis(55));
                continue;
            }
            if was_paused {
                was_paused = false;
                stale_count = 0;
                no_match_count = 0;
                manual_no_match = 0;
                post_miss_streak = 0;
            }

            if auto_mode_now {
                let (mx, my) = cursor_screen_pos();
                let cursor_on_ui = rect_contains_point(bar_rect, mx, my)
                    || rect_contains_point(preview_rect, mx, my);
                let cursor_in_rect = rect_contains_point(rect, mx, my) && !cursor_on_ui;
                let (sx, sy) = if cursor_in_rect {
                    (mx, my)
                } else {
                    (rect.x + rect.w / 2, rect.y + rect.h / 2)
                };

                if !use_send_input_fallback {
                    if !post_wheel_scroll(sx, sy, auto_delta) {
                        log_info!(
                            "scroll auto switching to SendInput fallback (PostMessageW failed)"
                        );
                        use_send_input_fallback = true;
                    }
                }
                if use_send_input_fallback {
                    if cursor_on_ui {
                        thread::sleep(Duration::from_millis(60));
                        continue;
                    }
                    let _ = send_wheel_input(sx, sy, auto_delta, !cursor_in_rect);
                }

                // Dynamic settle wait: poll every 35ms until the scroll animation starts and
                // stops moving, rather than blindly capturing mid-animation.
                let tick_start = Instant::now();
                let mut prev_poll: Option<ImageBuf> = None;
                let mut saw_motion = false;
                let mut settled_frame: Option<ImageBuf> = None;

                while !stop_flag.load(Ordering::Relaxed) {
                    thread::sleep(poll_step);
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let still_running = shared
                        .lock()
                        .map(|g| g.auto_mode && !g.paused)
                        .unwrap_or(false);
                    if !still_running {
                        break;
                    }

                    let frame = match capture_rect(rect) {
                        Ok(f) => f,
                        Err(err) => {
                            let should_log = last_capture_error
                                .map(|t| t.elapsed() >= Duration::from_secs(2))
                                .unwrap_or(true);
                            if should_log {
                                log_warn!("scroll capture failed: {err}");
                                last_capture_error = Some(Instant::now());
                            }
                            continue;
                        }
                    };

                    let same_as_committed = shared
                        .lock()
                        .map(|g| g.stitch.is_nearly_same_as_last(&frame))
                        .unwrap_or(false);
                    let elapsed = tick_start.elapsed();

                    if !saw_motion {
                        if !same_as_committed {
                            saw_motion = true;
                            prev_poll = Some(frame);
                        } else if elapsed >= min_detect_wait {
                            settled_frame = Some(frame);
                            break;
                        }
                    } else {
                        let settled_now = prev_poll
                            .as_ref()
                            .is_some_and(|p| frames_nearly_equal(p, &frame));
                        if settled_now || elapsed >= max_settle_wait {
                            settled_frame = Some(frame);
                            break;
                        }
                        prev_poll = Some(frame);
                    }
                }

                let Some(frame) = settled_frame.or(prev_poll) else {
                    continue;
                };

                let mut notify = false;
                let mut appended_log: Option<(u32, u32, u32, f32, f32, u32, u32)> = None;
                let mut pause_log: Option<&'static str> = None;
                let mut need_fallback_switch = false;

                if let Ok(mut g) = shared.lock() {
                    if !g.auto_mode || g.paused {
                        continue;
                    }
                    let outcome = g.stitch.push_frame(frame);
                    match outcome {
                        StitchOutcome::Appended(dy) => {
                            stale_count = 0;
                            no_match_count = 0;
                            post_miss_streak = 0;
                            g.dirty_preview = true;
                            g.stopped_bottom = false;
                            g.no_match_warn = false;
                            g.status_text = "自动滚动中".to_string();
                            let diag = g.stitch.last_diag;
                            let body_h = (rect.h as u32)
                                .saturating_sub(diag.sticky_top + diag.sticky_bottom)
                                .max(64);
                            auto_delta = calibrate_auto_wheel_delta(
                                auto_delta,
                                dy,
                                body_h,
                                configured_max_notches,
                            );
                            appended_log = Some((
                                dy,
                                g.stitch.height,
                                g.stitch.frame_count,
                                diag.aligned_err,
                                diag.residual_gain,
                                diag.sticky_top,
                                diag.sticky_bottom,
                            ));
                            notify = true;
                        }
                        StitchOutcome::Unchanged
                        | StitchOutcome::ScrolledBack
                        | StitchOutcome::Deferred => {
                            if !use_send_input_fallback {
                                post_miss_streak += 1;
                                let threshold = if g.stitch.frame_count <= 1 { 1 } else { 2 };
                                if post_miss_streak >= threshold {
                                    need_fallback_switch = true;
                                }
                            }
                            stale_count += 1;
                            no_match_count = 0;
                            if stale_count >= 4 {
                                g.paused = true;
                                if g.stitch.frame_count <= 1 {
                                    g.stopped_bottom = false;
                                    g.no_match_warn = true;
                                    g.status_text = "无法自动滚动，请切手动".to_string();
                                    pause_log = Some("cannot auto-scroll target");
                                } else {
                                    g.stopped_bottom = true;
                                    g.no_match_warn = false;
                                    g.status_text = "已到底部".to_string();
                                    pause_log = Some("reached bottom");
                                }
                                notify = true;
                            }
                        }
                        StitchOutcome::LimitReached => {
                            g.paused = true;
                            g.limit_reached = true;
                            g.no_match_warn = false;
                            g.status_text = "已达最大高度".to_string();
                            notify = true;
                            pause_log = Some("maximum height reached");
                        }
                        StitchOutcome::NoMatch => {
                            no_match_count += 1;
                            stale_count = 0;
                            auto_delta = -((auto_delta.abs() / 2).max(60));
                            if no_match_count >= 3 {
                                g.paused = true;
                                g.no_match_warn = true;
                                g.status_text = "无法拼接，已暂停".to_string();
                                notify = true;
                                pause_log = Some("frames did not overlap");
                            }
                        }
                        StitchOutcome::Initialized => {}
                    }
                }

                if need_fallback_switch {
                    use_send_input_fallback = true;
                    stale_count = stale_count.min(1);
                    log_info!(
                        "scroll auto switching to SendInput fallback (no movement on PostMessageW)"
                    );
                }
                if let Some((dy, total_h, frames, err, gain, st_top, st_bot)) = appended_log {
                    log_info!(
                        "scroll appended mode=auto dy={dy} total_h={total_h} frames={frames} err={err:.2} gain={gain:.2} sticky=({st_top},{st_bot}) next_delta={auto_delta}"
                    );
                }
                if let Some(reason) = pause_log {
                    let (total_h, frames) = shared
                        .lock()
                        .map(|g| (g.stitch.height, g.stitch.frame_count))
                        .unwrap_or((0, 0));
                    log_info!(
                        "scroll auto paused reason={reason} total_h={total_h} frames={frames}"
                    );
                }
                if notify {
                    post_ui_update();
                }
            } else {
                // Manual mode: high-cadence (~28 FPS) polling so fast wheel flicks never lose
                // overlap, with micro-step batching during smooth-scroll animation.
                thread::sleep(poll_step);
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

                let same_as_committed = shared
                    .lock()
                    .map(|g| g.stitch.is_nearly_same_as_last(&frame))
                    .unwrap_or(true);
                if same_as_committed {
                    prev_manual_poll = Some(frame);
                    manual_has_pending_settle = false;
                    if manual_no_match > 0 {
                        manual_no_match = 0;
                        if let Ok(mut g) = shared.lock() {
                            if g.no_match_warn {
                                g.no_match_warn = false;
                                g.status_text = "手动监听中".to_string();
                                post_ui_update();
                            }
                        }
                    }
                    continue;
                }

                let settled_now = prev_manual_poll
                    .as_ref()
                    .is_some_and(|p| frames_nearly_equal(p, &frame));

                if settled_now && !manual_has_pending_settle && manual_no_match >= 3 {
                    continue;
                }

                let min_step = if settled_now { 1 } else { 20 };
                let poll_copy = frame.clone();

                let mut notify = false;
                let mut appended_log: Option<(u32, u32, u32, f32, f32, u32, u32)> = None;
                let mut warn_log = false;

                if let Ok(mut g) = shared.lock() {
                    if g.auto_mode || g.paused {
                        continue;
                    }
                    let outcome = g.stitch.push_frame_with_min_step(frame, min_step);
                    match outcome {
                        StitchOutcome::Appended(dy) => {
                            manual_no_match = 0;
                            manual_has_pending_settle = false;
                            g.dirty_preview = true;
                            g.stopped_bottom = false;
                            g.no_match_warn = false;
                            g.status_text = "手动监听中".to_string();
                            let diag = g.stitch.last_diag;
                            appended_log = Some((
                                dy,
                                g.stitch.height,
                                g.stitch.frame_count,
                                diag.aligned_err,
                                diag.residual_gain,
                                diag.sticky_top,
                                diag.sticky_bottom,
                            ));
                            notify = true;
                        }
                        StitchOutcome::Deferred => {
                            manual_has_pending_settle = true;
                            manual_no_match = 0;
                        }
                        StitchOutcome::ScrolledBack => {
                            manual_no_match = 0;
                            manual_has_pending_settle = false;
                            g.no_match_warn = false;
                            g.status_text = "向上回滚中".to_string();
                            notify = true;
                        }
                        StitchOutcome::Unchanged => {
                            manual_no_match = 0;
                            manual_has_pending_settle = false;
                        }
                        StitchOutcome::LimitReached => {
                            g.paused = true;
                            g.limit_reached = true;
                            g.no_match_warn = false;
                            g.status_text = "已达最大高度".to_string();
                            notify = true;
                        }
                        StitchOutcome::NoMatch => {
                            manual_has_pending_settle = false;
                            manual_no_match += 1;
                            if manual_no_match == 3 {
                                g.no_match_warn = true;
                                g.status_text = "滚太快，请略微上滚".to_string();
                                notify = true;
                                warn_log = true;
                            }
                        }
                        StitchOutcome::Initialized => {}
                    }
                }

                prev_manual_poll = Some(poll_copy);

                if let Some((dy, total_h, frames, err, gain, st_top, st_bot)) = appended_log {
                    log_info!(
                        "scroll appended mode=manual dy={dy} total_h={total_h} frames={frames} err={err:.2} gain={gain:.2} sticky=({st_top},{st_bot})"
                    );
                }
                if warn_log {
                    log_info!("scroll manual warning: scrolled too fast / no overlap");
                }
                if notify {
                    post_ui_update();
                }
            }
        }
    });

    Ok(())
}

/// Adaptively chooses the next negative wheel delta based on observed pixel displacement
/// so each auto-scroll tick targets ~35% of body height (keeping 55–70% overlap across
/// all DPI levels, apps, and capture heights).
fn calibrate_auto_wheel_delta(
    current_delta: i32,
    observed_dy: u32,
    body_h: u32,
    max_configured_notches: i32,
) -> i32 {
    let abs_delta = current_delta.abs().max(60) as f32;
    let body = body_h.max(64) as f32;
    let max_notches = max_configured_notches.clamp(1, 4);
    if observed_dy == 0 {
        return -120;
    }
    let dy = observed_dy as f32;
    if dy > body * 0.55 && abs_delta <= 120.0 {
        return -60;
    }
    let px_per_notch = (dy / abs_delta) * 120.0;
    if px_per_notch < 8.0 {
        return -(max_notches.min(2) * 120);
    }
    let target_dy = (body * 0.35).clamp(72.0, 420.0);
    let ideal_notches = (target_dy / px_per_notch).round() as i32;
    if ideal_notches <= 0 {
        return -60;
    }
    let notches = ideal_notches.clamp(1, max_notches.min(3));
    -(notches * 120)
}

pub fn close_scroll_session() {
    let sess = SCROLL_SESS.with(|slot| slot.borrow_mut().take());
    if let Some(s) = sess {
        log_info!("scroll session close");
        s.stop_flag.store(true, Ordering::Relaxed);
        unsafe {
            let _ = KillTimer(Some(s.bar_hwnd), PULSE_TIMER_ID);
            let _ = UnregisterHotKey(Some(s.bar_hwnd), SCROLL_ESC_HOTKEY_ID);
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
            CtrlBtn::ModeAuto | CtrlBtn::ModeManual => {
                let want_auto = btn == CtrlBtn::ModeAuto;
                if let Ok(mut g) = s.shared.lock() {
                    g.auto_mode = want_auto;
                    g.paused = false;
                    g.stopped_bottom = false;
                    g.no_match_warn = false;
                    g.status_text = if want_auto {
                        "自动滚动中".to_string()
                    } else {
                        "请在选区内向下滚动".to_string()
                    };
                }
                let _ = focus_window_at(
                    s.capture_rect.x + s.capture_rect.w / 2,
                    s.capture_rect.y + s.capture_rect.h / 2,
                );
                unsafe {
                    let _ = InvalidateRect(Some(s.bar_hwnd), None, false);
                    let _ = InvalidateRect(Some(s.preview_hwnd), None, false);
                }
                return None;
            }
            CtrlBtn::PauseResume => {
                let mut resumed = false;
                if let Ok(mut g) = s.shared.lock() {
                    g.paused = !g.paused;
                    resumed = !g.paused;
                    if resumed {
                        g.stopped_bottom = false;
                        g.no_match_warn = false;
                    }
                    g.status_text = if g.paused {
                        "已暂停".to_string()
                    } else if g.auto_mode {
                        "自动滚动中".to_string()
                    } else {
                        "手动监听中".to_string()
                    };
                }
                if resumed {
                    let _ = focus_window_at(
                        s.capture_rect.x + s.capture_rect.w / 2,
                        s.capture_rect.y + s.capture_rect.h / 2,
                    );
                }
                unsafe {
                    let _ = InvalidateRect(Some(s.bar_hwnd), None, false);
                    let _ = InvalidateRect(Some(s.preview_hwnd), None, false);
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
        WM_DESTROY => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Style D (Soft Aurora Studio): gradient-tinted glass panel, pulsing live status halo,
/// unclipped monospace dimensions + frame pill, gradient segmented Auto/Manual toggle,
/// clean icon tool strip, and Aurora gradient primary CTA.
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

    let (auto_mode, paused, stopped_bottom, no_match_warn, img_w, img_h, frames) =
        if let Ok(g) = sess.shared.lock() {
            (
                g.auto_mode,
                g.paused,
                g.stopped_bottom,
                g.no_match_warn,
                g.stitch.width,
                g.stitch.height,
                g.stitch.frame_count,
            )
        } else {
            return;
        };

    let wf = w as f32;
    let hf = h as f32;
    let full = FRect::new(0.0, 0.0, wf, hf);

    unsafe { rt.BeginDraw() };

    // Soft Aurora vertical surface gradient + top specular hairline + tinted border.
    fill_rect_gradient_vertical(rt, full, p.aurora_bg_top, p.aurora_bg_bot);
    let top_rim = if p.is_dark {
        Rgba::rgba(255, 255, 255, 24)
    } else {
        Rgba::rgba(255, 255, 255, 220)
    };
    draw_line(rt, 1.0, 1.0, wf - 1.0, 1.0, top_rim, 1.0);
    stroke_round_rect(
        rt,
        FRect::new(0.5, 0.5, wf - 1.0, hf - 1.0),
        10.0 * s,
        p.aurora_border,
        1.0,
    );

    // 1. Pulsing status dot + monospace dimensions + tinted frame pill.
    let dot_color = if no_match_warn || paused {
        p.warning
    } else if stopped_bottom {
        p.primary
    } else {
        p.success
    };
    let dot_cx = 17.0 * s;
    let dot_cy = hf * 0.5;
    if !paused && !stopped_bottom && !no_match_warn {
        let phase = ((sess.pulse_tick % 16) as f32) / 16.0;
        let halo_r = (4.5 + phase * 5.0) * s;
        let halo_a = ((1.0 - phase) * 120.0) as u8;
        fill_circle(rt, dot_cx, dot_cy, halo_r, dot_color.with_alpha(halo_a));
    } else {
        fill_circle(rt, dot_cx, dot_cy, 7.0 * s, dot_color.with_alpha(48));
    }
    fill_circle(rt, dot_cx, dot_cy, 4.2 * s, dot_color);

    let dim_txt = format!("{img_w} × {img_h}");
    draw_mono_text(
        &sess.bar_d2d,
        rt,
        &dim_txt,
        FRect::new(29.0 * s, 0.0, 96.0 * s, hf),
        11.5 * s,
        FontWeight::SemiBold,
        p.text,
        Align::Left,
    );

    let frame_txt = format!("{frames} 帧");
    let frame_pill = FRect::new(128.0 * s, (hf - 22.0 * s) * 0.5, 46.0 * s, 22.0 * s);
    fill_round_rect(rt, frame_pill, 6.0 * s, p.primary_bg);
    draw_text(
        &sess.bar_d2d,
        rt,
        &frame_txt,
        frame_pill,
        10.5 * s,
        FontWeight::SemiBold,
        p.primary,
        Align::Center,
        false,
    );

    sess.bar_btns.clear();

    // 2. Recessed Aurora segmented Auto/Manual toggle + Pause/Resume button.
    let seg_track = FRect::new(184.0 * s, (hf - 30.0 * s) * 0.5, 92.0 * s, 30.0 * s);
    fill_round_rect(rt, seg_track, 10.0 * s, p.aurora_chip);
    let r_auto = FRect::new(
        seg_track.x + 3.0 * s,
        seg_track.y + 3.0 * s,
        43.0 * s,
        24.0 * s,
    );
    let r_man = FRect::new(
        r_auto.x + r_auto.w,
        seg_track.y + 3.0 * s,
        43.0 * s,
        24.0 * s,
    );

    for (btn_id, seg_r, lbl, active) in [
        (CtrlBtn::ModeAuto, r_auto, "自动", auto_mode),
        (CtrlBtn::ModeManual, r_man, "手动", !auto_mode),
    ] {
        let hov = sess.hovered_btn == Some(btn_id);
        if active {
            fill_round_rect(
                rt,
                FRect::new(seg_r.x, seg_r.y + 1.0 * s, seg_r.w, seg_r.h),
                8.0 * s,
                p.primary_glow.with_alpha(95),
            );
            fill_round_rect_gradient(
                rt,
                seg_r,
                8.0 * s,
                p.primary_grad_start,
                p.primary_grad_end,
                true,
            );
        } else if hov {
            fill_round_rect(rt, seg_r, 8.0 * s, p.bg_hover);
        }
        draw_text(
            &sess.bar_d2d,
            rt,
            lbl,
            seg_r,
            11.0 * s,
            if active {
                FontWeight::SemiBold
            } else {
                FontWeight::Medium
            },
            if active {
                Rgba::rgb(255, 255, 255)
            } else if hov {
                p.text
            } else {
                p.text_muted
            },
            Align::Center,
            false,
        );
        sess.bar_btns.push((btn_id, seg_r));
    }

    let r_pause = FRect::new(282.0 * s, (hf - 30.0 * s) * 0.5, 30.0 * s, 30.0 * s);
    let pause_hov = sess.hovered_btn == Some(CtrlBtn::PauseResume);
    fill_round_rect(
        rt,
        r_pause,
        9.0 * s,
        if pause_hov { p.bg_active } else { p.aurora_chip },
    );
    let _ = draw_vec_icon(
        rt,
        if paused {
            VecIcon::Play
        } else {
            VecIcon::Pause
        },
        r_pause.inset(7.0 * s).to_d2d(),
        if pause_hov { p.primary } else { p.text },
        1.6 * s,
    );
    sess.bar_btns.push((CtrlBtn::PauseResume, r_pause));

    // Hairline Aurora divider
    draw_line(
        rt,
        321.0 * s,
        13.0 * s,
        321.0 * s,
        hf - 13.0 * s,
        p.aurora_border,
        1.0,
    );

    // 3. Clean rounded-xl icon actions (OCR / Translate / Save / Cancel).
    let icon_y = (hf - 30.0 * s) * 0.5;
    let icon_sz = 30.0 * s;
    let icon_gap = 4.0 * s;
    let mut ix = 330.0 * s;
    for (id, ic, is_danger) in [
        (CtrlBtn::Ocr, VecIcon::Ocr, false),
        (CtrlBtn::Translate, VecIcon::Translate, false),
        (CtrlBtn::Save, VecIcon::Save, false),
        (CtrlBtn::Cancel, VecIcon::Close, true),
    ] {
        let r = FRect::new(ix, icon_y, icon_sz, icon_sz);
        let hov = sess.hovered_btn == Some(id);
        if hov {
            fill_round_rect(
                rt,
                r,
                9.0 * s,
                if is_danger { p.error_bg } else { p.bg_hover },
            );
        }
        let fg = if is_danger {
            p.error
        } else if hov {
            p.text
        } else {
            p.text_secondary
        };
        let _ = draw_vec_icon(rt, ic, r.inset(6.5 * s).to_d2d(), fg, 1.55 * s);
        sess.bar_btns.push((id, r));
        ix += icon_sz + icon_gap;
    }

    // 4. Primary Aurora Gradient CTA ("完成复制").
    let cta_r = FRect::new(470.0 * s, (hf - 32.0 * s) * 0.5, 90.0 * s, 32.0 * s);
    let cta_hov = sess.hovered_btn == Some(CtrlBtn::FinishCopy);
    // Soft ambient glow halo behind CTA
    fill_round_rect(
        rt,
        FRect::new(
            cta_r.x - 1.0 * s,
            cta_r.y + 2.0 * s,
            cta_r.w + 2.0 * s,
            cta_r.h + 1.0 * s,
        ),
        11.0 * s,
        p.primary_glow.with_alpha(if cta_hov { 145 } else { 105 }),
    );
    let (c0, c1) = if cta_hov {
        (p.primary_hover, p.primary_grad_end)
    } else {
        (p.primary_grad_start, p.primary_grad_end)
    };
    fill_round_rect_gradient(rt, cta_r, 10.0 * s, c0, c1, true);
    stroke_round_rect(
        rt,
        FRect::new(
            cta_r.x + 0.5,
            cta_r.y + 0.5,
            cta_r.w - 1.0,
            cta_r.h - 1.0,
        ),
        10.0 * s,
        Rgba::rgba(255, 255, 255, 60),
        1.0,
    );
    let chk_r = FRect::new(
        cta_r.x + 11.0 * s,
        cta_r.y + (cta_r.h - 14.0 * s) * 0.5,
        14.0 * s,
        14.0 * s,
    );
    let _ = draw_vec_icon(rt, VecIcon::Check, chk_r.to_d2d(), Rgba::rgb(255, 255, 255), 1.8 * s);
    draw_text(
        &sess.bar_d2d,
        rt,
        "完成复制",
        FRect::new(cta_r.x + 28.0 * s, cta_r.y, cta_r.w - 34.0 * s, cta_r.h),
        11.5 * s,
        FontWeight::SemiBold,
        Rgba::rgb(255, 255, 255),
        Align::Left,
        false,
    );
    sess.bar_btns.push((CtrlBtn::FinishCopy, cta_r));

    let end_res = unsafe { rt.EndDraw(None, None) };
    sess.bar_d2d.handle_end_draw(end_res);
}

/// Style D (Soft Aurora Studio): borderless full-bleed rounded thumbnail strip with a
/// smooth translucent bottom gradient scrim displaying dimensions and live status.
fn paint_preview(sess: &mut ScrollSession) {
    let (w, h) = sess.preview_size;
    if sess.preview_d2d.ensure_rt(sess.preview_hwnd, w, h).is_err() {
        return;
    }
    let (new_prev, dims_txt, status_txt, warn_status) = if let Ok(mut g) = sess.shared.lock() {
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
            g.no_match_warn,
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
    let wf = w as f32;
    let hf = h as f32;

    unsafe { rt.BeginDraw() };

    // Soft Aurora container surface
    fill_rect_gradient_vertical(
        rt,
        FRect::new(0.0, 0.0, wf, hf),
        p.aurora_bg_top,
        p.aurora_bg_bot,
    );
    stroke_round_rect(
        rt,
        FRect::new(0.5, 0.5, wf - 1.0, hf - 1.0),
        10.0 * s,
        p.aurora_border,
        1.0,
    );

    let pad = 8.0 * s;
    let body = FRect::new(pad, pad, (wf - pad * 2.0).max(1.0), (hf - pad * 2.0).max(1.0));
    fill_round_rect(rt, body, 8.0 * s, p.bg_layout);

    let clip = body.to_d2d();
    unsafe {
        rt.PushAxisAlignedClip(
            &clip,
            windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );
    }

    if let Some(bmp) = &sess.preview_bmp {
        let bsz = unsafe { bmp.GetSize() };
        if bsz.width > 0.0 && bsz.height > 0.0 {
            let draw_w = body.w.max(1.0);
            let draw_h = body.h.max(1.0);
            let scale_img = draw_w / bsz.width;
            let total_h = bsz.height * scale_img;
            if total_h <= draw_h {
                draw_bitmap(
                    rt,
                    bmp,
                    FRect::new(body.x, body.y, draw_w, total_h),
                    None,
                    false,
                );
                sess.preview_scroll_y = 0.0;
                sess.preview_max_scroll_y = 0.0;
            } else {
                let src_h = (draw_h / scale_img).min(bsz.height);
                let max_src_y = (bsz.height - src_h).max(0.0);
                sess.preview_max_scroll_y = max_src_y;
                sess.preview_scroll_y = sess.preview_scroll_y.clamp(0.0, max_src_y);
                let src_y = max_src_y - sess.preview_scroll_y;
                draw_bitmap(
                    rt,
                    bmp,
                    FRect::new(body.x, body.y, draw_w, draw_h),
                    Some(FRect::new(0.0, src_y, bsz.width, src_h)),
                    false,
                );
                // Minimal translucent accent scrollbar thumb
                let thumb_h = ((draw_h / total_h) * (body.h - 48.0 * s)).max(18.0 * s);
                let thumb_track = (body.h - 52.0 * s - thumb_h).max(1.0);
                let frac = if max_src_y > 0.0 {
                    src_y / max_src_y
                } else {
                    1.0
                };
                let thumb_y = body.y + 4.0 * s + frac * thumb_track;
                fill_round_rect(
                    rt,
                    FRect::new(body.x + body.w - 5.0 * s, thumb_y, 3.0 * s, thumb_h),
                    1.5 * s,
                    p.primary.with_alpha(195),
                );
            }
        }
    }

    // Smooth translucent gradient scrim at the bottom of the preview (no harsh horizontal line!).
    let scrim_h = 56.0 * s;
    let scrim_r = FRect::new(body.x, body.y + body.h - scrim_h, body.w, scrim_h);
    let scrim_base = if p.is_dark {
        Rgba::hex(0x141620)
    } else {
        Rgba::hex(0xFFFFFF)
    };
    fill_rect_gradient_vertical(
        rt,
        scrim_r,
        scrim_base.with_alpha(0),
        scrim_base.with_alpha(244),
    );
    // Extra solid footing on the bottom 28px for crisp text contrast over busy pages.
    fill_rect_gradient_vertical(
        rt,
        FRect::new(body.x, body.y + body.h - 36.0 * s, body.w, 36.0 * s),
        scrim_base.with_alpha(180),
        scrim_base.with_alpha(246),
    );

    draw_mono_text(
        &sess.preview_d2d,
        rt,
        &dims_txt,
        FRect::new(
            body.x + 4.0 * s,
            body.y + body.h - 36.0 * s,
            body.w - 8.0 * s,
            16.0 * s,
        ),
        10.5 * s,
        FontWeight::SemiBold,
        p.text,
        Align::Center,
    );
    draw_text(
        &sess.preview_d2d,
        rt,
        &status_txt,
        FRect::new(
            body.x + 4.0 * s,
            body.y + body.h - 20.0 * s,
            body.w - 8.0 * s,
            16.0 * s,
        ),
        10.0 * s,
        FontWeight::Medium,
        if warn_status { p.warning } else { p.primary },
        Align::Center,
        false,
    );

    unsafe {
        rt.PopAxisAlignedClip();
    }
    stroke_round_rect(rt, body, 8.0 * s, p.border_secondary, 1.0);

    let end_res = unsafe { rt.EndDraw(None, None) };
    sess.preview_d2d.handle_end_draw(end_res);
    if sess.preview_d2d.rt.is_none() {
        sess.preview_bmp = None;
    }
}

extern "system" fn bar_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_TIMER => {
            if wparam.0 == PULSE_TIMER_ID {
                let should_repaint = SCROLL_SESS.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        let active = s
                            .shared
                            .lock()
                            .map(|g| !g.paused && !g.stopped_bottom && !g.no_match_warn)
                            .unwrap_or(false);
                        if active {
                            s.pulse_tick = s.pulse_tick.wrapping_add(1);
                            return true;
                        }
                    }
                    false
                });
                if should_repaint {
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            LRESULT(0)
        }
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
        WM_HOTKEY => {
            if wparam.0 as i32 == SCROLL_ESC_HOTKEY_ID {
                finish_with_action(CtrlBtn::Cancel);
            }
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
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let (sx, sy) = cursor_screen_pos();
                let mut pt = POINT { x: sx, y: sy };
                unsafe {
                    let _ = ScreenToClient(hwnd, &mut pt);
                }
                let on_btn = SCROLL_SESS.with(|slot| {
                    slot.borrow()
                        .as_ref()
                        .map(|s| {
                            s.bar_btns
                                .iter()
                                .any(|(_, r)| r.contains(pt.x as f32, pt.y as f32))
                        })
                        .unwrap_or(false)
                });
                set_system_cursor(if on_btn {
                    CursorKind::Hand
                } else {
                    CursorKind::Arrow
                });
                LRESULT(1)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_MOUSEMOVE => {
            track_mouse_leave(hwnd);
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let on_btn = SCROLL_SESS.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(s) = guard.as_mut() else {
                    return false;
                };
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
                hit.is_some()
            });
            set_system_cursor(if on_btn {
                CursorKind::Hand
            } else {
                CursorKind::Arrow
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            SCROLL_SESS.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    if s.hovered_btn.is_some() {
                        s.hovered_btn = None;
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
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                set_system_cursor(CursorKind::Arrow);
                LRESULT(1)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
            SCROLL_SESS.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    s.preview_scroll_y = (s.preview_scroll_y + delta * 0.6)
                        .clamp(0.0, s.preview_max_scroll_y.max(0.0));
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
    use super::{calibrate_auto_wheel_delta, compute_scroll_chrome_layout};
    use crate::image_buf::ScreenRect;

    #[test]
    fn auto_wheel_delta_calibrates_for_region_height_and_high_dpi() {
        assert_eq!(calibrate_auto_wheel_delta(-120, 100, 700, 4), -240);
        assert_eq!(calibrate_auto_wheel_delta(-120, 220, 350, 4), -60);
        assert_eq!(calibrate_auto_wheel_delta(-120, 40, 1000, 6), -360);
        assert_eq!(calibrate_auto_wheel_delta(-120, 60, 800, 1), -120);
    }

    #[test]
    fn chrome_layout_keeps_bar_and_preview_non_overlapping_on_maximized_capture() {
        let work = ScreenRect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1032,
        };
        let capture = ScreenRect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1020,
        };
        let (bar, preview) = compute_scroll_chrome_layout(capture, work, 1.0);
        assert!(bar.y > work.h / 2);
        assert!(bar.bottom() <= work.bottom());
        assert!(preview.right() <= work.right());
        let overlaps = bar.x < preview.right()
            && bar.right() > preview.x
            && bar.y < preview.bottom()
            && bar.bottom() > preview.y;
        assert!(!overlaps, "bar {bar:?} overlaps preview {preview:?}");
    }
}
