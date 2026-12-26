use crate::config::AppConfig;
use crate::cursor::{set_system_cursor, track_mouse_leave, CursorKind, WM_MOUSELEAVE_MSG};
use crate::d2d::{
    draw_button, draw_text, fill_circle, fill_rect, stroke_round_rect, Align, BtnKind, D2dCtx,
    FRect, FontWeight,
};
use crate::events::{post_event, AppEvent};
use crate::icon::VecIcon;
use crate::image_buf::{virtual_screen_rect, ScreenRect};
use crate::theme::Palette;
use crate::win_util::{
    cursor_screen_pos, dpi_scale_for_window, enable_rounded_corners, exclude_from_capture,
    register_window_class_default, wide_null,
};
use crate::{log_info, log_warn};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint,
    GetDC, InvalidateRect, ReleaseDC, ScreenToClient, SelectObject, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::Media::MediaFoundation::{
    eAVEncH264VProfile_Main, IMFAttributes, IMFByteStream, IMFMediaBuffer, IMFSample,
    IMFSinkWriter, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFCreateSinkWriterFromURL, MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_H264,
    MFVideoFormat_RGB32, MFVideoInterlace_Progressive, MFSTARTUP_FULL, MF_MT_AVG_BITRATE,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DrawIconEx, GetCursorInfo, KillTimer,
    SetTimer, SetWindowPos, ShowWindow, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, HTCLIENT,
    HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_SHOWNOACTIVATE, WM_DESTROY, WM_ERASEBKGND,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WM_SIZE, WM_TIMER, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const RECORD_FPS: u32 = 30;
const RECORD_FRAME_DURATION_100NS: i64 = 10_000_000 / RECORD_FPS as i64;
const RECORD_BAR_TIMER: usize = 1;
const RECORD_BAR_WIDTH: f32 = 410.0;
const RECORD_BAR_HEIGHT: f32 = 58.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordAction {
    Run,
    Pause,
    Stop,
    Cancel,
}

struct RecorderFlags {
    paused_at: Option<Instant>,
    paused_total: Duration,
    stopping: bool,
    cancelled: bool,
}

struct RecorderShared {
    started_at: Instant,
    flags: Mutex<RecorderFlags>,
}

impl RecorderShared {
    fn new() -> Self {
        Self {
            started_at: Instant::now(),
            flags: Mutex::new(RecorderFlags {
                paused_at: None,
                paused_total: Duration::ZERO,
                stopping: false,
                cancelled: false,
            }),
        }
    }

    fn lock_flags(&self) -> std::sync::MutexGuard<'_, RecorderFlags> {
        self.flags
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn action(&self) -> RecordAction {
        let f = self.lock_flags();
        if f.cancelled {
            RecordAction::Cancel
        } else if f.stopping {
            RecordAction::Stop
        } else if f.paused_at.is_some() {
            RecordAction::Pause
        } else {
            RecordAction::Run
        }
    }

    fn elapsed(&self) -> Duration {
        let f = self.lock_flags();
        let paused = f.paused_total + f.paused_at.map(|at| at.elapsed()).unwrap_or(Duration::ZERO);
        self.started_at.elapsed().saturating_sub(paused)
    }

    fn toggle_pause(&self) {
        let mut f = self.lock_flags();
        if f.stopping || f.cancelled {
            return;
        }
        if let Some(at) = f.paused_at.take() {
            f.paused_total += at.elapsed();
            log_info!("recording resumed");
        } else {
            f.paused_at = Some(Instant::now());
            log_info!("recording paused");
        }
    }

    fn request_finish(&self) {
        let mut f = self.lock_flags();
        if !f.cancelled && !f.stopping {
            f.stopping = true;
            log_info!("recording finish requested");
        }
    }

    fn request_cancel(&self) {
        let mut f = self.lock_flags();
        if !f.cancelled {
            f.cancelled = true;
            f.stopping = true;
            log_info!("recording cancel requested");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecBarButton {
    Pause,
    Finish,
    Cancel,
}

struct RecBarState {
    hwnd: HWND,
    d2d: D2dCtx,
    palette: Palette,
    scale: f32,
    size: (u32, u32),
    shared: Arc<RecorderShared>,
    hovered: Option<RecBarButton>,
    buttons: Vec<(RecBarButton, FRect)>,
}

thread_local! {
    static REC_BAR: RefCell<Option<RecBarState>> = const { RefCell::new(None) };
    static REC_CLASS_INIT: RefCell<bool> = const { RefCell::new(false) };
}
pub fn is_active() -> bool {
    REC_BAR.with(|slot| slot.borrow().is_some())
}

pub fn start_recording(cfg: AppConfig, rect: ScreenRect) -> Result<(), String> {
    if is_active() {
        return Err("已有录制任务正在进行".to_string());
    }

    let record_rect = normalize_record_rect(rect)?;
    let save_dir = cfg.ensure_save_dir();
    fs::create_dir_all(&save_dir).map_err(|e| format!("创建录制保存目录失败：{e}"))?;
    let path = unique_recording_path(&save_dir);
    let shared = Arc::new(RecorderShared::new());

    create_rec_bar(record_rect, &cfg, shared.clone())?;

    let width = record_rect.w as u32;
    let height = record_rect.h as u32;
    let bitrate = bitrate_for(width, height);
    log_info!(
        "recording start rect={}x{} at {},{} fps={} bitrate={} file={}",
        width,
        height,
        record_rect.x,
        record_rect.y,
        RECORD_FPS,
        bitrate,
        path.file_name().unwrap_or_default().to_string_lossy()
    );

    let worker_path = path.clone();
    let worker_shared = shared;
    thread::spawn(move || {
        let outcome = run_recording(&worker_path, record_rect, worker_shared);
        match outcome {
            Ok(RecordOutcome::Finished { frames }) => {
                log_info!(
                    "recording finished frames={} file={}",
                    frames,
                    worker_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                );
                post_event(AppEvent::RecordingFinished {
                    path: Some(worker_path.to_string_lossy().into_owned()),
                    error: None,
                    cancelled: false,
                });
            }
            Ok(RecordOutcome::Cancelled) => {
                let _ = fs::remove_file(&worker_path);
                log_info!("recording cancelled; partial file removed");
                post_event(AppEvent::RecordingFinished {
                    path: None,
                    error: None,
                    cancelled: true,
                });
            }
            Err(err) => {
                let _ = fs::remove_file(&worker_path);
                log_warn!("recording failed: {err}");
                post_event(AppEvent::RecordingFinished {
                    path: None,
                    error: Some(err),
                    cancelled: false,
                });
            }
        }
    });

    Ok(())
}

pub fn finish_active_recording() -> bool {
    REC_BAR.with(|slot| {
        let guard = slot.borrow();
        let Some(state) = guard.as_ref() else {
            return false;
        };
        state.shared.request_finish();
        unsafe {
            let _ = InvalidateRect(Some(state.hwnd), None, false);
        }
        true
    })
}

#[allow(dead_code)]
pub fn cancel_active_recording() -> bool {
    REC_BAR.with(|slot| {
        let guard = slot.borrow();
        let Some(state) = guard.as_ref() else {
            return false;
        };
        state.shared.request_cancel();
        unsafe {
            let _ = InvalidateRect(Some(state.hwnd), None, false);
        }
        true
    })
}

pub fn close_recording_bar() {
    let hwnd = REC_BAR.with(|slot| {
        let mut guard = slot.borrow_mut();
        guard.take().map(|state| state.hwnd)
    });
    if let Some(hwnd) = hwnd {
        unsafe {
            let _ = KillTimer(Some(hwnd), RECORD_BAR_TIMER);
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn normalize_record_rect(rect: ScreenRect) -> Result<ScreenRect, String> {
    let w = rect.w.max(0) & !1;
    let h = rect.h.max(0) & !1;
    if w < 32 || h < 32 {
        return Err("录制区域至少需要 32 × 32 像素".to_string());
    }
    Ok(ScreenRect {
        x: rect.x,
        y: rect.y,
        w,
        h,
    })
}

fn bitrate_for(width: u32, height: u32) -> u32 {
    let raw = (width as u64)
        .saturating_mul(height as u64)
        .saturating_mul(RECORD_FPS as u64)
        / 10;
    raw.clamp(1_000_000, 20_000_000) as u32
}

fn unique_recording_path(dir: &Path) -> PathBuf {
    #[repr(C)]
    struct LocalSystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }
    extern "system" {
        fn GetLocalTime(st: *mut LocalSystemTime);
    }
    let mut st = LocalSystemTime {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        millis: 0,
    };
    unsafe { GetLocalTime(&mut st) };
    let stamp = if st.year > 0 {
        format!(
            "{:04}{:02}{:02}_{:02}{:02}{:02}",
            st.year, st.month, st.day, st.hour, st.minute, st.second
        )
    } else {
        format!(
            "{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        )
    };
    let candidate = dir.join(format!("LiteShot_Record_{stamp}.mp4"));
    if !candidate.exists() {
        return candidate;
    }
    for index in 2..10_000 {
        let candidate = dir.join(format!("LiteShot_Record_{stamp}_{index}.mp4"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("LiteShot_Record_{stamp}_2.mp4"))
}
fn create_rec_bar(
    rect: ScreenRect,
    cfg: &AppConfig,
    shared: Arc<RecorderShared>,
) -> Result<(), String> {
    REC_CLASS_INIT.with(|init| {
        if !*init.borrow() {
            register_window_class_default(w!("LiteShotRecordBar"), Some(rec_bar_wnd_proc));
            *init.borrow_mut() = true;
        }
    });

    let palette = Palette::from_config(cfg.theme, cfg.accent);
    let init_scale = dpi_scale_for_window(HWND::default()).max(1.0);
    let win_w = (RECORD_BAR_WIDTH * init_scale) as i32;
    let win_h = (RECORD_BAR_HEIGHT * init_scale) as i32;
    let vr = virtual_screen_rect();
    let max_x = (vr.right() - win_w).max(vr.x);
    let max_y = (vr.bottom() - win_h).max(vr.y);
    let x = (rect.x + (rect.w - win_w) / 2).clamp(vr.x, max_x);
    let y = if rect.h >= win_h + (40.0 * init_scale) as i32 {
        rect.bottom() - win_h - (14.0 * init_scale) as i32
    } else {
        rect.y + (rect.h - win_h) / 2
    }
    .clamp(vr.y, max_y);

    let d2d = D2dCtx::new().map_err(|e| format!("初始化录制控制条失败: {e}"))?;
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("LiteShotRecordBar"),
            w!("LiteShot Record"),
            WS_POPUP,
            x,
            y,
            win_w,
            win_h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("创建录制控制条失败: {e}"))?
    };

    exclude_from_capture(hwnd);
    enable_rounded_corners(hwnd);
    let scale = dpi_scale_for_window(hwnd).max(1.0);

    REC_BAR.with(|slot| {
        *slot.borrow_mut() = Some(RecBarState {
            hwnd,
            d2d,
            palette,
            scale,
            size: (win_w.max(1) as u32, win_h.max(1) as u32),
            shared,
            hovered: None,
            buttons: Vec::new(),
        });
    });

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            win_w,
            win_h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), RECORD_BAR_TIMER, 100, None);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    Ok(())
}

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    let x = (lp.0 & 0xFFFF) as i16 as i32;
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

fn rec_bar_button_at(state: &RecBarState, x: f32, y: f32) -> Option<RecBarButton> {
    state
        .buttons
        .iter()
        .find(|(_, rect)| rect.contains(x, y))
        .map(|(button, _)| *button)
}

fn paint_rec_bar(state: &mut RecBarState) {
    let (w, h) = state.size;
    if w == 0 || h == 0 || state.d2d.ensure_rt(state.hwnd, w, h).is_err() {
        return;
    }
    let p = state.palette;
    let sc = state.scale;
    let Some(rt_hwnd) = state.d2d.rt.as_ref() else {
        return;
    };
    let rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget = rt_hwnd;
    unsafe { rt.BeginDraw() };
    fill_rect(rt, FRect::new(0.0, 0.0, w as f32, h as f32), p.bg_elevated);
    stroke_round_rect(
        rt,
        FRect::new(0.5, 0.5, w as f32 - 1.0, h as f32 - 1.0),
        10.0 * sc,
        p.border_secondary,
        1.0,
    );

    let action = state.shared.action();
    let (status, dot_color) = match action {
        RecordAction::Run => ("录制中", p.error),
        RecordAction::Pause => ("已暂停", p.warning),
        RecordAction::Stop => ("保存中…", p.primary),
        RecordAction::Cancel => ("取消中…", p.text_muted),
    };
    let pulse = if action == RecordAction::Run {
        let phase = (state.shared.elapsed().as_millis() / 450) % 2;
        if phase == 0 {
            p.error
        } else {
            p.error.with_alpha(120)
        }
    } else {
        dot_color
    };
    fill_circle(rt, 18.0 * sc, h as f32 * 0.5, 5.0 * sc, pulse);
    draw_text(
        &state.d2d,
        rt,
        status,
        FRect::new(30.0 * sc, 0.0, 68.0 * sc, h as f32),
        12.5 * sc,
        FontWeight::SemiBold,
        p.text,
        Align::Left,
        false,
    );
    let elapsed = state.shared.elapsed().as_secs();
    let timer = format!("{:02}:{:02}", elapsed / 60, elapsed % 60);
    draw_text(
        &state.d2d,
        rt,
        &timer,
        FRect::new(103.0 * sc, 0.0, 66.0 * sc, h as f32),
        14.0 * sc,
        FontWeight::SemiBold,
        p.text_secondary,
        Align::Left,
        false,
    );

    let bh = 34.0 * sc;
    let by = (h as f32 - bh) * 0.5;
    let mut rx = w as f32 - 10.0 * sc;
    let cancel_r = FRect::new(rx - 42.0 * sc, by, 42.0 * sc, bh);
    rx = cancel_r.x - 6.0 * sc;
    let finish_r = FRect::new(rx - 78.0 * sc, by, 78.0 * sc, bh);
    rx = finish_r.x - 6.0 * sc;
    let pause_r = FRect::new(rx - 82.0 * sc, by, 82.0 * sc, bh);
    state.buttons = vec![
        (RecBarButton::Pause, pause_r),
        (RecBarButton::Finish, finish_r),
        (RecBarButton::Cancel, cancel_r),
    ];

    let stopping = matches!(action, RecordAction::Stop | RecordAction::Cancel);
    let (pause_label, pause_icon) = if action == RecordAction::Pause {
        ("继续", VecIcon::Play)
    } else {
        ("暂停", VecIcon::Pause)
    };
    let finish_label = if stopping { "保存中" } else { "完成" };
    draw_button(
        &state.d2d,
        rt,
        &p,
        pause_r,
        pause_label,
        Some(pause_icon),
        BtnKind::Default,
        !stopping && state.hovered == Some(RecBarButton::Pause),
        sc,
    );
    draw_button(
        &state.d2d,
        rt,
        &p,
        finish_r,
        finish_label,
        Some(VecIcon::Check),
        BtnKind::Primary,
        !stopping && state.hovered == Some(RecBarButton::Finish),
        sc,
    );
    draw_button(
        &state.d2d,
        rt,
        &p,
        cancel_r,
        "",
        Some(VecIcon::Close),
        BtnKind::Danger,
        !stopping && state.hovered == Some(RecBarButton::Cancel),
        sc,
    );

    let _ = unsafe { rt.EndDraw(None, None) };
}

extern "system" fn rec_bar_wnd_proc(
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
                REC_BAR.with(|slot| {
                    if let Some(state) = slot.borrow_mut().as_mut() {
                        paint_rec_bar(state);
                    }
                });
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            REC_BAR.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.size = (w.max(1), h.max(1));
                }
            });
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == RECORD_BAR_TIMER {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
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
                let on_btn = REC_BAR.with(|slot| {
                    slot.borrow()
                        .as_ref()
                        .map(|state| rec_bar_button_at(state, pt.x as f32, pt.y as f32).is_some())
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
            let (x, y) = lparam_xy(lparam);
            let on_btn = REC_BAR.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return false;
                };
                let hovered = rec_bar_button_at(state, x as f32, y as f32);
                if state.hovered != hovered {
                    state.hovered = hovered;
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                hovered.is_some()
            });
            set_system_cursor(if on_btn {
                CursorKind::Hand
            } else {
                CursorKind::Arrow
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            REC_BAR.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    if state.hovered.is_some() {
                        state.hovered = None;
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            let clicked = REC_BAR.with(|slot| {
                let guard = slot.borrow();
                let state = guard.as_ref()?;
                rec_bar_button_at(state, x as f32, y as f32)
            });
            if let Some(button) = clicked {
                REC_BAR.with(|slot| {
                    let guard = slot.borrow();
                    let Some(state) = guard.as_ref() else {
                        return;
                    };
                    match button {
                        RecBarButton::Pause => state.shared.toggle_pause(),
                        RecBarButton::Finish => state.shared.request_finish(),
                        RecBarButton::Cancel => state.shared.request_cancel(),
                    }
                    unsafe {
                        let _ = InvalidateRect(Some(state.hwnd), None, false);
                    }
                });
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                let _ = KillTimer(Some(hwnd), RECORD_BAR_TIMER);
            }
            LRESULT(0)
        }
        _ => unsafe {
            windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam)
        },
    }
}
struct ComGuard;

impl ComGuard {
    fn new() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self)
        } else {
            Err(format!("初始化 COM 失败: {hr:?}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct MfGuard;

impl MfGuard {
    fn new() -> Result<Self, String> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
            .map_err(|e| format!("初始化 Windows Media Foundation 失败: {e}"))?;
        Ok(Self)
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

struct ScreenCapturer {
    rect: ScreenRect,
    screen_dc: HDC,
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    len: usize,
}

impl ScreenCapturer {
    fn new(rect: ScreenRect) -> Result<Self, String> {
        let len = (rect.w as usize)
            .checked_mul(rect.h as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| "录制区域过大".to_string())?;
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err("无法获取屏幕 DC".to_string());
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                ReleaseDC(None, screen_dc);
                return Err("无法创建录制内存 DC".to_string());
            }
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: rect.w,
                    biHeight: -rect.h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut raw_bits = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(
                Some(screen_dc),
                &bi,
                DIB_RGB_COLORS,
                &mut raw_bits,
                None,
                0,
            ) {
                Ok(bitmap) => bitmap,
                Err(err) => {
                    let _ = DeleteDC(mem_dc);
                    ReleaseDC(None, screen_dc);
                    return Err(format!("创建录制帧缓冲失败: {err}"));
                }
            };
            if raw_bits.is_null() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return Err("录制帧缓冲地址为空".to_string());
            }
            let old_bitmap = SelectObject(mem_dc, bitmap.into());
            Ok(Self {
                rect,
                screen_dc,
                mem_dc,
                bitmap,
                old_bitmap,
                bits: raw_bits as *mut u8,
                len,
            })
        }
    }

    fn capture(&mut self) -> Result<&[u8], String> {
        unsafe {
            BitBlt(
                self.mem_dc,
                0,
                0,
                self.rect.w,
                self.rect.h,
                Some(self.screen_dc),
                self.rect.x,
                self.rect.y,
                SRCCOPY,
            )
            .map_err(|e| format!("屏幕截取 BitBlt 失败: {e}"))?;
            self.draw_cursor();
            Ok(std::slice::from_raw_parts(self.bits, self.len))
        }
    }

    fn draw_cursor(&self) {
        let mut info = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        let ok = unsafe { GetCursorInfo(&mut info).is_ok() };
        if ok && (info.flags.0 & CURSOR_SHOWING.0) != 0 && !info.hCursor.is_invalid() {
            let x = info.ptScreenPos.x - self.rect.x;
            let y = info.ptScreenPos.y - self.rect.y;
            if x >= -64 && y >= -64 && x < self.rect.w + 64 && y < self.rect.h + 64 {
                unsafe {
                    let _ = DrawIconEx(
                        self.mem_dc,
                        x,
                        y,
                        info.hCursor.into(),
                        0,
                        0,
                        0,
                        None,
                        DI_NORMAL,
                    );
                }
            }
        }
    }
}

impl Drop for ScreenCapturer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem_dc, self.old_bitmap);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.mem_dc);
            ReleaseDC(None, self.screen_dc);
        }
    }
}

fn pack_ratio(a: u32, b: u32) -> u64 {
    ((a as u64) << 32) | b as u64
}

struct VideoEncoder {
    writer: IMFSinkWriter,
    stream_index: u32,
    frame_bytes: usize,
}

impl VideoEncoder {
    fn new(path: &Path, width: u32, height: u32, fps: u32, bitrate: u32) -> Result<Self, String> {
        let wide: Vec<u16> = wide_null(&path.to_string_lossy()).into_iter().collect();
        unsafe {
            let writer = MFCreateSinkWriterFromURL(
                PCWSTR(wide.as_ptr()),
                None::<&IMFByteStream>,
                None::<&IMFAttributes>,
            )
            .map_err(|e| format!("创建 MP4 写入器失败: {e}"))?;

            let out_type = MFCreateMediaType().map_err(|e| format!("创建输出媒体类型失败: {e}"))?;
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("设置视频主类型失败: {e}"))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| format!("设置 H.264 编码失败: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
                .map_err(|e| format!("设置视频码率失败: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| format!("设置逐行扫描失败: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_ratio(width, height))
                .map_err(|e| format!("设置视频尺寸失败: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_ratio(fps, 1))
                .map_err(|e| format!("设置视频帧率失败: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_ratio(1, 1))
                .map_err(|e| format!("设置像素比例失败: {e}"))?;
            let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32);

            let stream_index = writer
                .AddStream(&out_type)
                .map_err(|e| format!("添加 H.264 视频流失败: {e}"))?;

            let in_type = MFCreateMediaType().map_err(|e| format!("创建输入媒体类型失败: {e}"))?;
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("设置输入主类型失败: {e}"))?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|e| format!("设置 RGB32 输入失败: {e}"))?;
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| format!("设置输入扫描模式失败: {e}"))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_ratio(width, height))
                .map_err(|e| format!("设置输入尺寸失败: {e}"))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_ratio(fps, 1))
                .map_err(|e| format!("设置输入帧率失败: {e}"))?;
            in_type
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_ratio(1, 1))
                .map_err(|e| format!("设置输入像素比例失败: {e}"))?;
            in_type
                .SetUINT32(&MF_MT_DEFAULT_STRIDE, width.saturating_mul(4))
                .map_err(|e| format!("设置输入行跨度失败: {e}"))?;

            writer
                .SetInputMediaType(stream_index, &in_type, None::<&IMFAttributes>)
                .map_err(|e| format!("配置 H.264 输入类型失败: {e}"))?;
            writer
                .BeginWriting()
                .map_err(|e| format!("启动 MP4 编码失败: {e}"))?;

            Ok(Self {
                writer,
                stream_index,
                frame_bytes: (width as usize) * (height as usize) * 4,
            })
        }
    }

    fn write_frame(&self, pixels: &[u8], timestamp: i64, duration: i64) -> Result<(), String> {
        if pixels.len() != self.frame_bytes {
            return Err("视频帧大小与编码尺寸不一致".to_string());
        }
        unsafe {
            let buffer: IMFMediaBuffer = MFCreateMemoryBuffer(self.frame_bytes as u32)
                .map_err(|e| format!("创建视频帧缓冲失败: {e}"))?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut ptr, None, None)
                .map_err(|e| format!("锁定视频帧缓冲失败: {e}"))?;
            if ptr.is_null() {
                let _ = buffer.Unlock();
                return Err("视频帧缓冲地址为空".to_string());
            }
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), ptr, self.frame_bytes);
            buffer
                .Unlock()
                .map_err(|e| format!("解锁视频帧缓冲失败: {e}"))?;
            buffer
                .SetCurrentLength(self.frame_bytes as u32)
                .map_err(|e| format!("设置视频帧长度失败: {e}"))?;

            let sample: IMFSample =
                MFCreateSample().map_err(|e| format!("创建视频采样失败: {e}"))?;
            sample
                .AddBuffer(&buffer)
                .map_err(|e| format!("添加视频帧缓冲失败: {e}"))?;
            sample
                .SetSampleTime(timestamp)
                .map_err(|e| format!("设置视频帧时间戳失败: {e}"))?;
            sample
                .SetSampleDuration(duration)
                .map_err(|e| format!("设置视频帧时长失败: {e}"))?;
            self.writer
                .WriteSample(self.stream_index, &sample)
                .map_err(|e| format!("写入视频帧失败: {e}"))
        }
    }

    fn finalize(&self) -> Result<(), String> {
        unsafe { self.writer.Finalize() }.map_err(|e| format!("完成 MP4 写入失败: {e}"))
    }
}
enum RecordOutcome {
    Finished { frames: u64 },
    Cancelled,
}

fn run_recording(
    path: &Path,
    rect: ScreenRect,
    shared: Arc<RecorderShared>,
) -> Result<RecordOutcome, String> {
    let _com = ComGuard::new()?;
    let _mf = MfGuard::new()?;
    let width = rect.w as u32;
    let height = rect.h as u32;
    let bitrate = bitrate_for(width, height);
    let mut capture = ScreenCapturer::new(rect)?;
    let encoder = VideoEncoder::new(path, width, height, RECORD_FPS, bitrate)?;
    let interval = Duration::from_nanos(1_000_000_000 / RECORD_FPS as u64);
    let mut next_frame = Instant::now();
    let mut frames: u64 = 0;

    loop {
        match shared.action() {
            RecordAction::Cancel => {
                drop(encoder);
                return Ok(RecordOutcome::Cancelled);
            }
            RecordAction::Stop => {
                if frames == 0 {
                    let pixels = capture.capture()?;
                    encoder.write_frame(pixels, 0, RECORD_FRAME_DURATION_100NS)?;
                    frames = 1;
                }
                break;
            }
            RecordAction::Pause => {
                thread::sleep(Duration::from_millis(15));
                next_frame = Instant::now();
                continue;
            }
            RecordAction::Run => {}
        }

        let pixels = capture.capture()?;
        let timestamp = frames.saturating_mul(RECORD_FRAME_DURATION_100NS as u64) as i64;
        encoder.write_frame(pixels, timestamp, RECORD_FRAME_DURATION_100NS)?;
        frames += 1;

        next_frame += interval;
        let now = Instant::now();
        if next_frame > now {
            thread::sleep(next_frame - now);
        } else if now.duration_since(next_frame) > interval {
            next_frame = now;
        }
    }

    encoder.finalize()?;
    drop(encoder);
    Ok(RecordOutcome::Finished { frames })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_rect_normalizes_to_even_dimensions() {
        let rect = normalize_record_rect(ScreenRect {
            x: 10,
            y: 20,
            w: 101,
            h: 77,
        })
        .unwrap();
        assert_eq!((rect.w, rect.h), (100, 76));
        assert!(normalize_record_rect(ScreenRect {
            x: 0,
            y: 0,
            w: 31,
            h: 100
        })
        .is_err());
    }

    #[test]
    fn recording_bitrate_is_bounded_and_scales_with_area() {
        assert!(bitrate_for(64, 64) >= 1_000_000);
        let hd = bitrate_for(1920, 1080);
        assert!(hd > 4_000_000 && hd < 10_000_000);
        assert_eq!(bitrate_for(7680, 4320), 20_000_000);
    }

    #[test]
    #[ignore = "writes a real MP4 using the Windows Media Foundation H.264 encoder"]
    fn media_foundation_encodes_h264_mp4() {
        let path = std::env::temp_dir().join(format!(
            "liteshot-mf-encoder-test-{}.mp4",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        {
            let _com = ComGuard::new().unwrap();
            let _mf = MfGuard::new().unwrap();
            let width = 160u32;
            let height = 120u32;
            let encoder = VideoEncoder::new(&path, width, height, RECORD_FPS, 1_000_000).unwrap();
            let mut frame = vec![0u8; (width * height * 4) as usize];
            for (index, pixel) in frame.chunks_exact_mut(4).enumerate() {
                pixel[0] = (index % width as usize) as u8;
                pixel[1] = (index / width as usize) as u8;
                pixel[2] = 220;
                pixel[3] = 255;
            }
            for i in 0..12u64 {
                encoder
                    .write_frame(
                        &frame,
                        (i * RECORD_FRAME_DURATION_100NS as u64) as i64,
                        RECORD_FRAME_DURATION_100NS,
                    )
                    .unwrap();
            }
            encoder.finalize().unwrap();
        }
        let metadata = fs::metadata(&path).unwrap();
        assert!(metadata.len() > 1_000, "encoded MP4 is unexpectedly small");
        let _ = fs::remove_file(&path);
    }
}
