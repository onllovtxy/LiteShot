use crate::config::{AccentPreset, AppConfig, ScrollMode, ThemeMode, TranslateEngine};
use crate::d2d::{
    draw_bitmap, draw_button, draw_line, draw_text, fill_circle, fill_rect, fill_round_rect,
    stroke_round_rect, Align, BtnKind, D2dCtx, FRect, FontWeight,
};
use crate::events::{post_event, AppEvent, CaptureMode};
use crate::icon::{create_app_hicon, draw_vec_icon, generate_brand_rgba, VecIcon};
use crate::ocr::available_languages;
use crate::theme::Palette;
use crate::translate::{lang_label, SOURCE_LANGS, TARGET_LANGS};
use crate::win_util::{
    current_process_ram_mb, dpi_scale_for_window, enable_dark_titlebar, enable_rounded_corners,
    extend_frame_top_1px, format_vk_hotkey, is_autostart_enabled, open_folder, read_window_text,
    register_window_class_default, set_autostart_enabled, set_window_text, wide_null,
};
use std::cell::RefCell;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint,
    GetMonitorInfoW, InvalidateRect, MonitorFromWindow, SetBkColor, SetTextColor, UpdateWindow,
    HBRUSH, HDC, HFONT, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_BACK, VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    VK_SNAPSHOT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, GetClientRect,
    GetSystemMetrics, IsZoomed, PostMessageW, SendMessageW, SetForegroundWindow, SetWindowPos,
    ShowWindow, TrackPopupMenu, EN_CHANGE, ES_AUTOHSCROLL, ES_PASSWORD, HMENU, ICON_BIG,
    ICON_SMALL, MF_STRING, MINMAXINFO, NCCALCSIZE_PARAMS, SM_CXFRAME, SM_CXPADDEDBORDER,
    SM_CYFRAME, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_MAXIMIZE,
    SW_MINIMIZE, SW_RESTORE, SW_SHOW, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN, WM_CLOSE,
    WM_COMMAND, WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN,
    WM_KEYUP, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCHITTEST, WM_PAINT,
    WM_SETFONT, WM_SIZE, WM_SYSKEYDOWN, WM_SYSKEYUP, WS_CHILD, WS_EX_WINDOWEDGE,
    WS_OVERLAPPEDWINDOW,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Home,
    Settings,
    About,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitId {
    Nav(Page),
    ThemeToggle,
    CardCapture,
    CardScroll,
    CardOcr,
    CardTranslate,
    OpenTranslateWin,
    ToggleThemeLight,
    ToggleThemeDark,
    AccentPurple,
    AccentBlue,
    ToggleMagnifierShow,
    ToggleMagnifierHide,
    ToggleTrayShow,
    ToggleTrayHide,
    ToggleCloseToTray,
    ToggleCloseQuit,
    ToggleAutostartOn,
    ToggleAutostartOff,
    ToggleScrollAuto,
    ToggleScrollManual,
    OcrLangSelect,
    TrEngineSelect,
    TrSourceSelect,
    TrTargetSelect,
    RecordHotkey(u8),
    ResetHotkeys,
    OpenHotkeySettings,
    BrowseSaveDir,
    OpenSaveDir,
    OpenRepoUrl,
    WinMin,
    WinMax,
    WinClose,
}

const ID_EDIT_URL: usize = 501;
const ID_EDIT_KEY: usize = 502;
const ID_EDIT_MODEL: usize = 503;

struct MainWinState {
    hwnd: HWND,
    cfg: AppConfig,
    palette: Palette,
    scale: f32,
    size: (u32, u32),
    d2d: D2dCtx,
    logo_bmp: Option<ID2D1Bitmap>,
    logo_accent: u32,
    page: Page,
    hits: Vec<(HitId, FRect)>,
    hovered: Option<HitId>,
    recording_hotkey: Option<u8>,
    hotkey_ok: [bool; 5],
    autostart_on: bool,
    scroll_y: f32,
    max_scroll: f32,
    toast: Option<(String, std::time::Instant)>,
    ocr_lang_count: usize,
    // Settings native EDIT controls (shown only on Settings page).
    edit_url: HWND,
    edit_key: HWND,
    edit_model: HWND,
    edit_brush: HBRUSH,
    _edit_font: HFONT,
    suppress_edit: bool,
}

thread_local! {
    static MAIN_WIN: RefCell<Option<MainWinState>> = const { RefCell::new(None) };
    static MAIN_CLASS_INIT: RefCell<bool> = const { RefCell::new(false) };
}

pub fn create_main_window(cfg: AppConfig, show_initially: bool) -> Result<HWND, String> {
    MAIN_CLASS_INIT.with(|init| {
        if !*init.borrow() {
            register_window_class_default(w!("LiteShotMainWin"), Some(main_wnd_proc));
            *init.borrow_mut() = true;
        }
    });

    let palette = Palette::from_config(cfg.theme, cfg.accent);
    let d2d = D2dCtx::new().map_err(|e| format!("初始化 Direct2D 失败: {e}"))?;
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let init_scale = dpi_scale_for_window(HWND::default());
    let win_w = (900.0 * init_scale) as i32;
    let win_h = (600.0 * init_scale) as i32;
    let (win_x, win_y) = unsafe {
        let sw = windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
            windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN,
        );
        let sh = windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
            windows::Win32::UI::WindowsAndMessaging::SM_CYSCREEN,
        );
        (((sw - win_w) / 2).max(0), ((sh - win_h) / 2).max(0))
    };
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_WINDOWEDGE,
            w!("LiteShotMainWin"),
            w!("LiteShot"),
            WS_OVERLAPPEDWINDOW,
            win_x,
            win_y,
            win_w,
            win_h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("创建主窗口失败: {e}"))?
    };

    let scale = dpi_scale_for_window(hwnd);
    enable_dark_titlebar(hwnd, palette.is_dark);
    enable_rounded_corners(hwnd);
    extend_frame_top_1px(hwnd);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
        );
    }
    if let Some(ic) = create_app_hicon(32, palette.primary) {
        unsafe {
            SendMessageW(hwnd, windows::Win32::UI::WindowsAndMessaging::WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(ic.0 as isize)));
            SendMessageW(hwnd, windows::Win32::UI::WindowsAndMessaging::WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(ic.0 as isize)));
        }
    }

    let make_edit = |id: usize, password: bool, text: &str| -> HWND {
        let extra = if password { ES_PASSWORD } else { 0 };
        let h = unsafe {
            CreateWindowExW(
                windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                        (ES_AUTOHSCROLL | extra) as u32,
                    ),
                0,
                0,
                100,
                24,
                Some(hwnd),
                Some(HMENU(id as *mut _)),
                Some(hinst.into()),
                None,
            )
            .unwrap_or_default()
        };
        set_window_text(h, text);
        h
    };
    let edit_url = make_edit(ID_EDIT_URL, false, &cfg.custom_api_url);
    let edit_key = make_edit(ID_EDIT_KEY, true, &cfg.custom_api_key);
    let edit_model = make_edit(ID_EDIT_MODEL, false, &cfg.custom_api_model);

    let edit_font = unsafe {
        CreateFontW(
            -(12.5 * scale) as i32,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            windows::Win32::Graphics::Gdi::FONT_CHARSET(1),
            windows::Win32::Graphics::Gdi::FONT_OUTPUT_PRECISION(0),
            windows::Win32::Graphics::Gdi::FONT_CLIP_PRECISION(0),
            windows::Win32::Graphics::Gdi::FONT_QUALITY(5),
            0,
            w!("Microsoft YaHei UI"),
        )
    };
    unsafe {
        for e in [edit_url, edit_key, edit_model] {
            SendMessageW(e, WM_SETFONT, Some(WPARAM(edit_font.0 as usize)), Some(LPARAM(1)));
        }
    }
    let edit_brush = unsafe { CreateSolidBrush(COLORREF(palette.bg_container.to_colorref())) };

    let mut cr = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut cr);
    }
    let ocr_lang_count = available_languages().len();
    let autostart_on = is_autostart_enabled();

    MAIN_WIN.with(|slot| {
        *slot.borrow_mut() = Some(MainWinState {
            hwnd,
            cfg,
            palette,
            scale,
            size: (cr.right.max(1) as u32, cr.bottom.max(1) as u32),
            d2d,
            logo_bmp: None,
            logo_accent: 0,
            page: Page::Home,
            hits: Vec::new(),
            hovered: None,
            recording_hotkey: None,
            hotkey_ok: [true; 5],
            autostart_on,
            scroll_y: 0.0,
            max_scroll: 0.0,
            toast: None,
            ocr_lang_count,
            edit_url,
            edit_key,
            edit_model,
            edit_brush,
            _edit_font: edit_font,
            suppress_edit: false,
        });
    });

    if show_initially {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
    Ok(hwnd)
}

pub fn show_main_window() {
    MAIN_WIN.with(|slot| {
        if let Some(s) = slot.borrow().as_ref() {
            unsafe {
                let _ = ShowWindow(s.hwnd, SW_RESTORE);
                let _ = ShowWindow(s.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(s.hwnd);
                let _ = InvalidateRect(Some(s.hwnd), None, false);
            }
        }
    });
}

pub fn hide_main_window() {
    MAIN_WIN.with(|slot| {
        if let Some(s) = slot.borrow().as_ref() {
            unsafe {
                let _ = ShowWindow(s.hwnd, SW_HIDE);
            }
        }
    });
}

pub fn show_toast(msg: String) {
    MAIN_WIN.with(|slot| {
        if let Some(s) = slot.borrow_mut().as_mut() {
            s.toast = Some((msg, std::time::Instant::now()));
            unsafe {
                let _ = InvalidateRect(Some(s.hwnd), None, false);
            }
        }
    });
}

pub fn set_hotkey_states(states: [bool; 5]) {
    MAIN_WIN.with(|slot| {
        if let Some(s) = slot.borrow_mut().as_mut() {
            s.hotkey_ok = states;
            unsafe {
                let _ = InvalidateRect(Some(s.hwnd), None, false);
            }
        }
    });
}

pub fn sync_config(cfg: &AppConfig) {
    MAIN_WIN.with(|slot| {
        if let Some(s) = slot.borrow_mut().as_mut() {
            s.cfg = cfg.clone();
            s.palette = Palette::from_config(cfg.theme, cfg.accent);
            s.logo_bmp = None;
            unsafe {
                let _ = DeleteObject(s.edit_brush.into());
                s.edit_brush = CreateSolidBrush(COLORREF(s.palette.bg_container.to_colorref()));
                enable_dark_titlebar(s.hwnd, s.palette.is_dark);
                let _ = InvalidateRect(Some(s.hwnd), None, true);
            }
        }
    });
}

fn hide_settings_edits(s: &MainWinState) {
    unsafe {
        for e in [s.edit_url, s.edit_key, s.edit_model] {
            let _ = ShowWindow(e, SW_HIDE);
        }
    }
}

fn paint_main(s: &mut MainWinState) {
    // Always sync render target size to live client rect to prevent stale frames on maximize/restore.
    let mut cr = RECT::default();
    if unsafe { GetClientRect(s.hwnd, &mut cr) }.is_ok() {
        let cw = (cr.right - cr.left).max(1) as u32;
        let ch = (cr.bottom - cr.top).max(1) as u32;
        s.size = (cw, ch);
    }
    let (w, h) = s.size;
    if s.d2d.ensure_rt(s.hwnd, w, h).is_err() {
        return;
    }
    let accent_key = s.palette.primary.to_colorref();
    if s.logo_bmp.is_none() || s.logo_accent != accent_key {
        let rgba = generate_brand_rgba(64, s.palette.primary);
        s.logo_bmp = s.d2d.create_bitmap_from_rgba(64, 64, &rgba).ok();
        s.logo_accent = accent_key;
    }
    let Some(rt_hwnd) = s.d2d.rt.as_ref().cloned() else {
        return;
    };
    let rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget = &rt_hwnd;
    let p = s.palette;
    let sc = s.scale;
    let side_w = 204.0 * sc;

    s.hits.clear();

    unsafe {
        rt.BeginDraw();
        rt.Clear(Some(&p.bg_layout.to_d2d()));
    }

    // Main canvas background
    fill_rect(rt, FRect::new(0.0, 0.0, w as f32, h as f32), p.bg_layout);

    // Left navigation sidebar (204px fixed width)
    fill_rect(rt, FRect::new(0.0, 0.0, side_w, h as f32), p.bg_sidebar);
    draw_line(rt, side_w, 0.0, side_w, h as f32, p.border_secondary, 1.0);

    // Brand mark + LiteShot wordmark
    if let Some(bmp) = &s.logo_bmp {
        draw_bitmap(rt, bmp, FRect::new(20.0 * sc, 20.0 * sc, 30.0 * sc, 30.0 * sc), None, false);
    }
    draw_text(
        &s.d2d,
        rt,
        "LiteShot",
        FRect::new(58.0 * sc, 18.0 * sc, 130.0 * sc, 34.0 * sc),
        17.0 * sc,
        FontWeight::Bold,
        p.primary,
        Align::Left,
        false,
    );

    // Sidebar nav items
    let nav_items = [
        (Page::Home, "首页", VecIcon::Home),
        (Page::Settings, "设置", VecIcon::Settings),
        (Page::About, "关于", VecIcon::Info),
    ];
    let mut ny = 76.0 * sc;
    for (pg, lbl, ic) in nav_items {
        let nr = FRect::new(12.0 * sc, ny, side_w - 24.0 * sc, 38.0 * sc);
        let active = s.page == pg;
        let hov = s.hovered == Some(HitId::Nav(pg));
        if active {
            fill_round_rect(rt, nr, p.radius * sc, p.primary_bg);
            // Left active accent bar
            fill_round_rect(rt, FRect::new(nr.x, nr.y + 8.0 * sc, 3.0 * sc, nr.h - 16.0 * sc), 1.5, p.primary);
        } else if hov {
            fill_round_rect(rt, nr, p.radius * sc, p.bg_hover);
        }
        let col = if active { p.primary } else { p.text_secondary };
        let ir = FRect::new(nr.x + 14.0 * sc, nr.y + (nr.h - 16.0 * sc) * 0.5, 16.0 * sc, 16.0 * sc);
        let _ = draw_vec_icon(rt, ic, ir.to_d2d(), col, 1.6 * sc);
        draw_text(
            &s.d2d,
            rt,
            lbl,
            FRect::new(nr.x + 38.0 * sc, nr.y, nr.w - 46.0 * sc, nr.h),
            13.5 * sc,
            if active { FontWeight::SemiBold } else { FontWeight::Medium },
            col,
            Align::Left,
            false,
        );
        s.hits.push((HitId::Nav(pg), nr));
        ny += 44.0 * sc;
    }

    // Bottom theme quick toggle & RAM pill in sidebar
    let theme_r = FRect::new(14.0 * sc, h as f32 - 52.0 * sc, side_w - 28.0 * sc, 34.0 * sc);
    draw_button(
        &s.d2d,
        rt,
        &p,
        theme_r,
        if p.is_dark { "浅色主题" } else { "深色主题" },
        Some(if p.is_dark { VecIcon::Sun } else { VecIcon::Moon }),
        BtnKind::Default,
        s.hovered == Some(HitId::ThemeToggle),
        sc,
    );
    s.hits.push((HitId::ThemeToggle, theme_r));

    // Right page content
    let cx = side_w;
    let cw = (w as f32 - side_w).max(200.0);
    let cap_h = 34.0 * sc;

    match s.page {
        Page::Home => {
            hide_settings_edits(s);
            paint_home(s, rt, cx, cw, h as f32);
        }
        Page::Settings => {
            let clip = FRect::new(cx, cap_h, cw, (h as f32 - cap_h).max(1.0)).to_d2d();
            unsafe {
                rt.PushAxisAlignedClip(
                    &clip,
                    windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
                );
            }
            paint_settings(s, rt, cx, cw, h as f32);
            unsafe {
                rt.PopAxisAlignedClip();
            }
        }
        Page::About => {
            hide_settings_edits(s);
            paint_about(s, rt, cx, cw, h as f32);
        }
    }

    // Solid caption bar background strip keeps scrolled content out of the top window controls.
    fill_rect(rt, FRect::new(cx, 0.0, cw, cap_h), p.bg_layout);

    // Seamless top-right window controls (replaces native OS caption bar).
    let cb_w = 44.0 * sc;
    let cb_h = 32.0 * sc;
    let r_close = FRect::new(w as f32 - cb_w, 0.0, cb_w, cb_h);
    let r_max = FRect::new(w as f32 - cb_w * 2.0, 0.0, cb_w, cb_h);
    let r_min = FRect::new(w as f32 - cb_w * 3.0, 0.0, cb_w, cb_h);
    let maximized = unsafe { IsZoomed(s.hwnd).as_bool() };

    if s.hovered == Some(HitId::WinMin) {
        fill_rect(rt, r_min, p.bg_hover);
    }
    let min_col = p.text_secondary;
    draw_line(
        rt,
        r_min.x + (cb_w - 10.0 * sc) * 0.5,
        r_min.y + cb_h * 0.5,
        r_min.x + (cb_w + 10.0 * sc) * 0.5,
        r_min.y + cb_h * 0.5,
        min_col,
        1.1 * sc,
    );

    if s.hovered == Some(HitId::WinMax) {
        fill_rect(rt, r_max, p.bg_hover);
    }
    let sq = 9.0 * sc;
    let mx = r_max.x + (cb_w - sq) * 0.5;
    let my = r_max.y + (cb_h - sq) * 0.5;
    if maximized {
        crate::d2d::stroke_rect(rt, FRect::new(mx + 1.8 * sc, my - 1.5 * sc, sq - 1.0 * sc, sq - 1.0 * sc), p.text_secondary, 1.0 * sc);
        fill_rect(rt, FRect::new(mx - 0.5 * sc, my + 0.8 * sc, sq - 0.6 * sc, sq - 0.6 * sc), p.bg_layout);
        crate::d2d::stroke_rect(rt, FRect::new(mx - 0.5 * sc, my + 0.8 * sc, sq - 0.6 * sc, sq - 0.6 * sc), p.text_secondary, 1.0 * sc);
    } else {
        crate::d2d::stroke_rect(rt, FRect::new(mx, my, sq, sq), p.text_secondary, 1.1 * sc);
    }

    let close_hov = s.hovered == Some(HitId::WinClose);
    if close_hov {
        fill_rect(rt, r_close, crate::theme::Rgba::hex(0xE81123));
    }
    let x_col = if close_hov { crate::theme::Rgba::rgb(255, 255, 255) } else { p.text_secondary };
    let x_s = 4.6 * sc;
    let xcx = r_close.x + cb_w * 0.5;
    let xcy = r_close.y + cb_h * 0.5;
    draw_line(rt, xcx - x_s, xcy - x_s, xcx + x_s, xcy + x_s, x_col, 1.15 * sc);
    draw_line(rt, xcx + x_s, xcy - x_s, xcx - x_s, xcy + x_s, x_col, 1.15 * sc);

    s.hits.push((HitId::WinMin, r_min));
    s.hits.push((HitId::WinMax, r_max));
    s.hits.push((HitId::WinClose, r_close));

    // Subtle 1px outer border when unmaximized for crisp separation on matching desktop wallpapers.
    if !maximized {
        stroke_round_rect(rt, FRect::new(0.5, 0.5, w as f32 - 1.0, h as f32 - 1.0), 8.0 * sc, p.border_secondary, 1.0);
    }

    // Toast notification pill at top-right if recent (placed below caption buttons)
    if let Some((ref msg, t)) = s.toast {
        if t.elapsed().as_secs_f32() < 2.6 {
            let tw = s.d2d.measure_text_width(msg, 12.0 * sc, FontWeight::Medium) + 32.0 * sc;
            let tr = FRect::new(w as f32 - tw - 24.0 * sc, 40.0 * sc, tw, 32.0 * sc);
            fill_round_rect(rt, tr, 16.0 * sc, p.bg_elevated);
            stroke_round_rect(rt, tr, 16.0 * sc, p.primary_border, 1.0);
            fill_circle(rt, tr.x + 14.0 * sc, tr.y + tr.h * 0.5, 3.5 * sc, p.success);
            draw_text(&s.d2d, rt, msg, FRect::new(tr.x + 22.0 * sc, tr.y, tr.w - 28.0 * sc, tr.h), 12.0 * sc, FontWeight::Medium, p.text, Align::Left, false);
        }
    }

    let end_res = unsafe { rt.EndDraw(None, None) };
    s.d2d.handle_end_draw(end_res);
}

fn paint_home(
    s: &mut MainWinState,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    cx: f32,
    cw: f32,
    ch: f32,
) {
    let p = s.palette;
    let sc = s.scale;
    let pad = 28.0 * sc;
    let inner_w = cw - pad * 2.0;

    draw_text(&s.d2d, rt, "快捷操作", FRect::new(cx + pad, 38.0 * sc, inner_w - 130.0 * sc, 32.0 * sc), 20.0 * sc, FontWeight::Bold, p.text, Align::Left, false);
    let hk_link_r = FRect::new(cx + cw - pad - 108.0 * sc, 40.0 * sc, 108.0 * sc, 30.0 * sc);
    draw_button(&s.d2d, rt, &p, hk_link_r, "快捷键设置", Some(VecIcon::Settings), BtnKind::Default, s.hovered == Some(HitId::OpenHotkeySettings), sc);
    s.hits.push((HitId::OpenHotkeySettings, hk_link_r));

    let gap = 16.0 * sc;
    let card_w = (inner_w - gap) * 0.5;
    let card_h = 128.0 * sc;
    let y0 = 90.0 * sc;

    let cards = [
        (HitId::CardCapture, VecIcon::Capture, "区域截图", "框选区域或单击窗口，支持取色", s.cfg.hotkey_capture.as_str(), 0, 0),
        (HitId::CardScroll, VecIcon::Scroll, "长截图", "自动或手动滚动，实时预览拼接", s.cfg.hotkey_scroll.as_str(), 1, 0),
        (HitId::CardOcr, VecIcon::Ocr, "提取文字", "本地离线识别，长图自动分段", s.cfg.hotkey_ocr.as_str(), 0, 1),
        (HitId::CardTranslate, VecIcon::Translate, "截图翻译", "框选文字并自动对照翻译", s.cfg.hotkey_translate.as_str(), 1, 1),
    ];

    for (id, ic, title, desc, hk, col, row) in cards {
        let rx = cx + pad + col as f32 * (card_w + gap);
        let ry = y0 + row as f32 * (card_h + gap);
        let r = FRect::new(rx, ry, card_w, card_h);
        let hov = s.hovered == Some(id);
        fill_round_rect(rt, r, p.radius_lg * sc, p.bg_container);
        stroke_round_rect(rt, r, p.radius_lg * sc, if hov { p.primary } else { p.border_secondary }, if hov { 1.4 } else { 1.0 });

        // Icon badge
        let badge = FRect::new(rx + 18.0 * sc, ry + 18.0 * sc, 40.0 * sc, 40.0 * sc);
        fill_round_rect(rt, badge, p.radius * sc, p.primary_bg);
        let _ = draw_vec_icon(rt, ic, badge.inset(9.0 * sc).to_d2d(), p.primary, 1.7 * sc);

        // Hotkey pill
        let hk_disp = if hk.trim().is_empty() { "未设置" } else { hk };
        let hw = (s.d2d.measure_text_width(hk_disp, 11.0 * sc, FontWeight::Medium) + 16.0 * sc).max(58.0 * sc);
        let hr = FRect::new(rx + card_w - hw - 16.0 * sc, ry + 24.0 * sc, hw, 24.0 * sc);
        fill_round_rect(rt, hr, 5.0 * sc, p.bg_layout);
        stroke_round_rect(rt, hr, 5.0 * sc, p.border, 1.0);
        draw_text(&s.d2d, rt, hk_disp, hr, 11.0 * sc, FontWeight::Medium, p.text_secondary, Align::Center, false);

        draw_text(&s.d2d, rt, title, FRect::new(rx + 18.0 * sc, ry + 68.0 * sc, card_w - 36.0 * sc, 22.0 * sc), 15.0 * sc, FontWeight::SemiBold, p.text, Align::Left, false);
        draw_text(&s.d2d, rt, desc, FRect::new(rx + 18.0 * sc, ry + 92.0 * sc, card_w - 36.0 * sc, 30.0 * sc), 11.5 * sc, FontWeight::Normal, p.text_muted, Align::Left, true);

        s.hits.push((id, r));
    }

    // Quick standalone translate bar
    let ty = y0 + 2.0 * (card_h + gap) + 4.0 * sc;
    let bar = FRect::new(cx + pad, ty, inner_w, 64.0 * sc);
    fill_round_rect(rt, bar, p.radius_lg * sc, p.bg_container);
    stroke_round_rect(rt, bar, p.radius_lg * sc, p.border_secondary, 1.0);
    draw_text(&s.d2d, rt, "文本翻译", FRect::new(bar.x + 18.0 * sc, bar.y + 12.0 * sc, 200.0 * sc, 20.0 * sc), 13.5 * sc, FontWeight::SemiBold, p.text, Align::Left, false);
    draw_text(&s.d2d, rt, s.cfg.translate_engine.display_name(), FRect::new(bar.x + 18.0 * sc, bar.y + 34.0 * sc, 260.0 * sc, 18.0 * sc), 11.5 * sc, FontWeight::Normal, p.text_muted, Align::Left, false);
    let tr_hk = if s.cfg.hotkey_translate_window.trim().is_empty() {
        "未设置"
    } else {
        s.cfg.hotkey_translate_window.as_str()
    };
    let thw = (s.d2d.measure_text_width(tr_hk, 11.0 * sc, FontWeight::Medium) + 16.0 * sc).max(58.0 * sc);
    let thr = FRect::new(bar.x + bar.w - 116.0 * sc - thw - 12.0 * sc, bar.y + 20.0 * sc, thw, 24.0 * sc);
    fill_round_rect(rt, thr, 5.0 * sc, p.bg_layout);
    stroke_round_rect(rt, thr, 5.0 * sc, p.border, 1.0);
    draw_text(&s.d2d, rt, tr_hk, thr, 11.0 * sc, FontWeight::Medium, p.text_secondary, Align::Center, false);
    let open_r = FRect::new(bar.x + bar.w - 116.0 * sc, bar.y + 16.0 * sc, 98.0 * sc, 32.0 * sc);
    draw_button(&s.d2d, rt, &p, open_r, "打开翻译", Some(VecIcon::Translate), BtnKind::Primary, s.hovered == Some(HitId::OpenTranslateWin), sc);
    s.hits.push((HitId::OpenTranslateWin, open_r));

    // Minimal footer status line
    let ram = current_process_ram_mb();
    let status = if s.cfg.show_tray_icon {
        format!("内存 {ram:.1} MB")
    } else {
        format!("内存 {ram:.1} MB · 托盘已隐藏，重开 LiteShot 可唤出窗口")
    };
    let _ = s.ocr_lang_count;
    draw_text(&s.d2d, rt, &status, FRect::new(cx + pad, ch - 34.0 * sc, inner_w, 20.0 * sc), 11.5 * sc, FontWeight::Normal, p.text_muted, Align::Left, false);
}

fn paint_settings(
    s: &mut MainWinState,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    cx: f32,
    cw: f32,
    ch: f32,
) {
    let p = s.palette;
    let sc = s.scale;
    let pad = 28.0 * sc;
    let inner_w = cw - pad * 2.0;

    let cap_h = 34.0 * sc;
    let top_pad = 36.0 * sc;
    let title_h = 42.0 * sc;
    let c1_h = 280.0 * sc;
    let c2_h = 46.0 * sc + 5.0 * 36.0 * sc + 12.0 * sc;
    let show_custom_api = s.cfg.translate_engine == TranslateEngine::CustomOpenAi;
    let c3_h = if show_custom_api { 266.0 * sc } else { 164.0 * sc };
    let c4_h = 128.0 * sc;
    // Compute exact total height from card heights so bottom rows are always reachable.
    let total_content_h = top_pad + title_h + c1_h + 16.0 * sc + c2_h + 16.0 * sc + c3_h + 16.0 * sc + c4_h + 28.0 * sc;
    s.max_scroll = (total_content_h - ch).max(0.0);
    s.scroll_y = s.scroll_y.clamp(0.0, s.max_scroll);

    let oy = -s.scroll_y;
    let mut y = top_pad + oy;

    draw_text(&s.d2d, rt, "设置", FRect::new(cx + pad, y, inner_w, 28.0 * sc), 20.0 * sc, FontWeight::Bold, p.text, Align::Left, false);
    y += title_h;

    // 1. 外观与交互 card
    let c1 = FRect::new(cx + pad, y, inner_w, c1_h);
    fill_round_rect(rt, c1, p.radius_lg * sc, p.bg_container);
    stroke_round_rect(rt, c1, p.radius_lg * sc, p.border_secondary, 1.0);
    draw_text(&s.d2d, rt, "外观与交互", FRect::new(c1.x + 18.0 * sc, c1.y + 12.0 * sc, 200.0 * sc, 22.0 * sc), 13.5 * sc, FontWeight::SemiBold, p.text, Align::Left, false);

    let row_y = c1.y + 44.0 * sc;
    draw_text(&s.d2d, rt, "界面主题", FRect::new(c1.x + 18.0 * sc, row_y, 120.0 * sc, 28.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
    let r_light = FRect::new(c1.x + 150.0 * sc, row_y, 70.0 * sc, 28.0 * sc);
    let r_dark = FRect::new(c1.x + 228.0 * sc, row_y, 70.0 * sc, 28.0 * sc);
    draw_button(&s.d2d, rt, &p, r_light, "浅色", None, if s.cfg.theme == ThemeMode::Light { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::ToggleThemeLight), sc);
    draw_button(&s.d2d, rt, &p, r_dark, "深色", None, if s.cfg.theme == ThemeMode::Dark { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::ToggleThemeDark), sc);
    s.hits.push((HitId::ToggleThemeLight, r_light));
    s.hits.push((HitId::ToggleThemeDark, r_dark));

    let row_y = c1.y + 82.0 * sc;
    draw_text(&s.d2d, rt, "主题主色", FRect::new(c1.x + 18.0 * sc, row_y, 120.0 * sc, 28.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
    let r_pur = FRect::new(c1.x + 150.0 * sc, row_y, 82.0 * sc, 28.0 * sc);
    let r_blu = FRect::new(c1.x + 240.0 * sc, row_y, 82.0 * sc, 28.0 * sc);
    draw_button(&s.d2d, rt, &p, r_pur, "极光紫", None, if s.cfg.accent == AccentPreset::Purple { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::AccentPurple), sc);
    draw_button(&s.d2d, rt, &p, r_blu, "晴空蓝", None, if s.cfg.accent == AccentPreset::Blue { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::AccentBlue), sc);
    s.hits.push((HitId::AccentPurple, r_pur));
    s.hits.push((HitId::AccentBlue, r_blu));

    let row_y = c1.y + 120.0 * sc;
    draw_text(&s.d2d, rt, "取色放大镜", FRect::new(c1.x + 18.0 * sc, row_y, 120.0 * sc, 28.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
    let r_mshow = FRect::new(c1.x + 150.0 * sc, row_y, 70.0 * sc, 28.0 * sc);
    let r_mhide = FRect::new(c1.x + 228.0 * sc, row_y, 70.0 * sc, 28.0 * sc);
    draw_button(&s.d2d, rt, &p, r_mshow, "显示", None, if s.cfg.show_magnifier { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::ToggleMagnifierShow), sc);
    draw_button(&s.d2d, rt, &p, r_mhide, "隐藏", None, if !s.cfg.show_magnifier { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::ToggleMagnifierHide), sc);
    s.hits.push((HitId::ToggleMagnifierShow, r_mshow));
    s.hits.push((HitId::ToggleMagnifierHide, r_mhide));

    let row_y = c1.y + 158.0 * sc;
    draw_text(&s.d2d, rt, "托盘图标", FRect::new(c1.x + 18.0 * sc, row_y, 120.0 * sc, 28.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
    let r_tshow = FRect::new(c1.x + 150.0 * sc, row_y, 70.0 * sc, 28.0 * sc);
    let r_thide = FRect::new(c1.x + 228.0 * sc, row_y, 70.0 * sc, 28.0 * sc);
    draw_button(&s.d2d, rt, &p, r_tshow, "显示", None, if s.cfg.show_tray_icon { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::ToggleTrayShow), sc);
    draw_button(&s.d2d, rt, &p, r_thide, "隐藏", None, if !s.cfg.show_tray_icon { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::ToggleTrayHide), sc);
    s.hits.push((HitId::ToggleTrayShow, r_tshow));
    s.hits.push((HitId::ToggleTrayHide, r_thide));
    if !s.cfg.show_tray_icon {
        draw_text(&s.d2d, rt, "快捷键仍生效，重开 LiteShot 可唤出窗口", FRect::new(c1.x + 310.0 * sc, row_y, (c1.w - 324.0 * sc).max(80.0), 28.0 * sc), 11.5 * sc, FontWeight::Normal, p.text_muted, Align::Left, false);
    }

    let row_y = c1.y + 196.0 * sc;
    draw_text(&s.d2d, rt, "关闭窗口", FRect::new(c1.x + 18.0 * sc, row_y, 120.0 * sc, 28.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
    let r_hide = FRect::new(c1.x + 150.0 * sc, row_y, 98.0 * sc, 28.0 * sc);
    let r_quit = FRect::new(c1.x + 256.0 * sc, row_y, 88.0 * sc, 28.0 * sc);
    draw_button(&s.d2d, rt, &p, r_hide, "隐藏到后台", None, if s.cfg.close_to_tray { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::ToggleCloseToTray), sc);
    draw_button(&s.d2d, rt, &p, r_quit, "直接退出", None, if !s.cfg.close_to_tray { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::ToggleCloseQuit), sc);
    s.hits.push((HitId::ToggleCloseToTray, r_hide));
    s.hits.push((HitId::ToggleCloseQuit, r_quit));

    let row_y = c1.y + 234.0 * sc;
    draw_text(&s.d2d, rt, "开机自启", FRect::new(c1.x + 18.0 * sc, row_y, 120.0 * sc, 28.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
    let r_ason = FRect::new(c1.x + 150.0 * sc, row_y, 70.0 * sc, 28.0 * sc);
    let r_asoff = FRect::new(c1.x + 228.0 * sc, row_y, 70.0 * sc, 28.0 * sc);
    draw_button(&s.d2d, rt, &p, r_ason, "开启", None, if s.autostart_on { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::ToggleAutostartOn), sc);
    draw_button(&s.d2d, rt, &p, r_asoff, "关闭", None, if !s.autostart_on { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::ToggleAutostartOff), sc);
    s.hits.push((HitId::ToggleAutostartOn, r_ason));
    s.hits.push((HitId::ToggleAutostartOff, r_asoff));

    y += c1_h + 16.0 * sc;

    // 2. 全局快捷键 card
    let hk_rows = [
        (0u8, "区域截图", s.cfg.hotkey_capture.as_str()),
        (1, "长截图", s.cfg.hotkey_scroll.as_str()),
        (2, "提取文字", s.cfg.hotkey_ocr.as_str()),
        (3, "截图翻译", s.cfg.hotkey_translate.as_str()),
        (4, "文本翻译", s.cfg.hotkey_translate_window.as_str()),
    ];
    let c2 = FRect::new(cx + pad, y, inner_w, c2_h);
    fill_round_rect(rt, c2, p.radius_lg * sc, p.bg_container);
    stroke_round_rect(rt, c2, p.radius_lg * sc, p.border_secondary, 1.0);
    let hk_title = if s.recording_hotkey.is_some() {
        "全局快捷键（支持 PrtSc，Backspace 清空，Esc 取消）"
    } else {
        "全局快捷键"
    };
    draw_text(&s.d2d, rt, hk_title, FRect::new(c2.x + 18.0 * sc, c2.y + 12.0 * sc, inner_w - 130.0 * sc, 22.0 * sc), 13.5 * sc, FontWeight::SemiBold, p.text, Align::Left, false);
    let reset_r = FRect::new(c2.x + c2.w - 94.0 * sc, c2.y + 10.0 * sc, 76.0 * sc, 24.0 * sc);
    draw_button(&s.d2d, rt, &p, reset_r, "恢复默认", None, BtnKind::Ghost, s.hovered == Some(HitId::ResetHotkeys), sc);
    s.hits.push((HitId::ResetHotkeys, reset_r));
    for (idx, (id, label, val)) in hk_rows.iter().enumerate() {
        let ry = c2.y + 44.0 * sc + idx as f32 * 36.0 * sc;
        draw_text(&s.d2d, rt, label, FRect::new(c2.x + 18.0 * sc, ry, 180.0 * sc, 28.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
        let ok = s.hotkey_ok[idx];
        if !ok && !val.trim().is_empty() && s.recording_hotkey != Some(*id) {
            draw_text(&s.d2d, rt, "已被占用", FRect::new(c2.x + c2.w - 252.0 * sc, ry, 68.0 * sc, 28.0 * sc), 11.5 * sc, FontWeight::Medium, p.error, Align::Left, false);
        }
        let btn_lbl = if s.recording_hotkey == Some(*id) {
            "按下组合键"
        } else if val.trim().is_empty() {
            "未设置"
        } else {
            val
        };
        let br = FRect::new(c2.x + c2.w - 178.0 * sc, ry, 160.0 * sc, 28.0 * sc);
        let kind = if s.recording_hotkey == Some(*id) {
            BtnKind::ActiveSoft
        } else if !ok && !val.trim().is_empty() {
            BtnKind::Danger
        } else {
            BtnKind::Default
        };
        draw_button(&s.d2d, rt, &p, br, btn_lbl, None, kind, s.hovered == Some(HitId::RecordHotkey(*id)), sc);
        s.hits.push((HitId::RecordHotkey(*id), br));
    }

    y += c2_h + 16.0 * sc;

    // 3. 文字识别与翻译服务 card
    let c3 = FRect::new(cx + pad, y, inner_w, c3_h);
    fill_round_rect(rt, c3, p.radius_lg * sc, p.bg_container);
    stroke_round_rect(rt, c3, p.radius_lg * sc, p.border_secondary, 1.0);
    draw_text(&s.d2d, rt, "识别与翻译", FRect::new(c3.x + 18.0 * sc, c3.y + 12.0 * sc, 240.0 * sc, 22.0 * sc), 13.5 * sc, FontWeight::SemiBold, p.text, Align::Left, false);

    let ry1 = c3.y + 44.0 * sc;
    draw_text(&s.d2d, rt, "识别语言", FRect::new(c3.x + 18.0 * sc, ry1, 120.0 * sc, 28.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
    let ocr_lbl = if s.cfg.ocr_lang == "auto" { "自动（中文优先）" } else { s.cfg.ocr_lang.as_str() };
    let r_ocr = FRect::new(c3.x + 150.0 * sc, ry1, 180.0 * sc, 28.0 * sc);
    draw_button(&s.d2d, rt, &p, r_ocr, ocr_lbl, Some(VecIcon::ChevronDown), BtnKind::Default, s.hovered == Some(HitId::OcrLangSelect), sc);
    s.hits.push((HitId::OcrLangSelect, r_ocr));

    let ry2 = c3.y + 82.0 * sc;
    draw_text(&s.d2d, rt, "翻译引擎", FRect::new(c3.x + 18.0 * sc, ry2, 120.0 * sc, 28.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
    let r_eng = FRect::new(c3.x + 150.0 * sc, ry2, 224.0 * sc, 28.0 * sc);
    draw_button(&s.d2d, rt, &p, r_eng, s.cfg.translate_engine.display_name(), Some(VecIcon::ChevronDown), BtnKind::ActiveSoft, s.hovered == Some(HitId::TrEngineSelect), sc);
    s.hits.push((HitId::TrEngineSelect, r_eng));

    let ry3 = c3.y + 120.0 * sc;
    draw_text(&s.d2d, rt, "翻译语言", FRect::new(c3.x + 18.0 * sc, ry3, 120.0 * sc, 28.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
    let r_src = FRect::new(c3.x + 150.0 * sc, ry3, 108.0 * sc, 28.0 * sc);
    let r_tgt = FRect::new(c3.x + 286.0 * sc, ry3, 108.0 * sc, 28.0 * sc);
    draw_button(&s.d2d, rt, &p, r_src, lang_label(&s.cfg.translate_source), Some(VecIcon::ChevronDown), BtnKind::Default, s.hovered == Some(HitId::TrSourceSelect), sc);
    draw_text(&s.d2d, rt, "→", FRect::new(c3.x + 260.0 * sc, ry3, 24.0 * sc, 28.0 * sc), 13.0 * sc, FontWeight::Medium, p.text_muted, Align::Center, false);
    draw_button(&s.d2d, rt, &p, r_tgt, lang_label(&s.cfg.translate_target), Some(VecIcon::ChevronDown), BtnKind::Default, s.hovered == Some(HitId::TrTargetSelect), sc);
    s.hits.push((HitId::TrSourceSelect, r_src));
    s.hits.push((HitId::TrTargetSelect, r_tgt));

    // Show custom OpenAI-compatible fields only when that engine is selected.
    if show_custom_api {
        let field_x = c3.x + 150.0 * sc;
        let field_w = (c3.w - 168.0 * sc).max(160.0);
        let edit_specs = [
            (c3.y + 158.0 * sc, "API 地址", s.edit_url),
            (c3.y + 192.0 * sc, "API Key", s.edit_key),
            (c3.y + 226.0 * sc, "模型", s.edit_model),
        ];
        for (fy, flabel, eh) in edit_specs {
            draw_text(&s.d2d, rt, flabel, FRect::new(c3.x + 18.0 * sc, fy, 126.0 * sc, 26.0 * sc), 12.0 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
            let box_r = FRect::new(field_x, fy, field_w, 26.0 * sc);
            fill_round_rect(rt, box_r, p.radius_sm * sc, p.bg_container);
            stroke_round_rect(rt, box_r, p.radius_sm * sc, p.border, 1.0);
            unsafe {
                if fy >= cap_h + 2.0 * sc && fy + 26.0 * sc <= ch - 4.0 * sc {
                    let _ = SetWindowPos(eh, None, (box_r.x + 8.0 * sc) as i32, (box_r.y + 4.0 * sc) as i32, (box_r.w - 16.0 * sc).max(40.0) as i32, (box_r.h - 8.0 * sc).max(16.0) as i32, windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE);
                    let _ = ShowWindow(eh, SW_SHOW);
                } else {
                    let _ = ShowWindow(eh, SW_HIDE);
                }
            }
        }
    } else {
        hide_settings_edits(s);
    }

    y += c3_h + 16.0 * sc;

    // 4. 长截图与保存目录 card
    let c4 = FRect::new(cx + pad, y, inner_w, c4_h);
    fill_round_rect(rt, c4, p.radius_lg * sc, p.bg_container);
    stroke_round_rect(rt, c4, p.radius_lg * sc, p.border_secondary, 1.0);
    draw_text(&s.d2d, rt, "长截图与保存", FRect::new(c4.x + 18.0 * sc, c4.y + 12.0 * sc, 200.0 * sc, 22.0 * sc), 13.5 * sc, FontWeight::SemiBold, p.text, Align::Left, false);

    let ry1 = c4.y + 44.0 * sc;
    draw_text(&s.d2d, rt, "滚动模式", FRect::new(c4.x + 18.0 * sc, ry1, 120.0 * sc, 28.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
    let r_auto = FRect::new(c4.x + 150.0 * sc, ry1, 70.0 * sc, 28.0 * sc);
    let r_man = FRect::new(c4.x + 228.0 * sc, ry1, 70.0 * sc, 28.0 * sc);
    draw_button(&s.d2d, rt, &p, r_auto, "自动", None, if s.cfg.scroll_mode == ScrollMode::Auto { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::ToggleScrollAuto), sc);
    draw_button(&s.d2d, rt, &p, r_man, "手动", None, if s.cfg.scroll_mode == ScrollMode::Manual { BtnKind::ActiveSoft } else { BtnKind::Default }, s.hovered == Some(HitId::ToggleScrollManual), sc);
    s.hits.push((HitId::ToggleScrollAuto, r_auto));
    s.hits.push((HitId::ToggleScrollManual, r_man));

    let ry2 = c4.y + 84.0 * sc;
    draw_text(&s.d2d, rt, "保存目录", FRect::new(c4.x + 18.0 * sc, ry2, 120.0 * sc, 28.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Left, false);
    draw_text(&s.d2d, rt, &s.cfg.save_dir, FRect::new(c4.x + 150.0 * sc, ry2, (c4.w - 320.0 * sc).max(80.0), 28.0 * sc), 12.0 * sc, FontWeight::Normal, p.text_muted, Align::Left, false);
    let r_br = FRect::new(c4.x + c4.w - 156.0 * sc, ry2, 66.0 * sc, 28.0 * sc);
    let r_op = FRect::new(c4.x + c4.w - 82.0 * sc, ry2, 64.0 * sc, 28.0 * sc);
    draw_button(&s.d2d, rt, &p, r_br, "更改", None, BtnKind::Default, s.hovered == Some(HitId::BrowseSaveDir), sc);
    draw_button(&s.d2d, rt, &p, r_op, "打开", Some(VecIcon::Folder), BtnKind::Default, s.hovered == Some(HitId::OpenSaveDir), sc);
    s.hits.push((HitId::BrowseSaveDir, r_br));
    s.hits.push((HitId::OpenSaveDir, r_op));

    // Subtle right-edge scrollbar thumb starting cleanly below the caption bar.
    if s.max_scroll > 0.0 {
        let track_top = cap_h + 6.0 * sc;
        let track_h = (ch - track_top - 10.0 * sc).max(20.0);
        let view_h = (ch - cap_h).max(1.0);
        let ratio = (view_h / (view_h + s.max_scroll)).clamp(0.15, 0.9);
        let thumb_h = track_h * ratio;
        let thumb_y = track_top + (s.scroll_y / s.max_scroll) * (track_h - thumb_h);
        fill_round_rect(
            rt,
            FRect::new(cx + cw - 8.0 * sc, thumb_y, 4.0 * sc, thumb_h),
            2.0 * sc,
            p.border,
        );
    }
}

fn paint_about(
    s: &mut MainWinState,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    cx: f32,
    cw: f32,
    _ch: f32,
) {
    let p = s.palette;
    let sc = s.scale;
    let pad = 28.0 * sc;
    let inner_w = cw - pad * 2.0;

    let card = FRect::new(cx + pad, 44.0 * sc, inner_w, 250.0 * sc);
    fill_round_rect(rt, card, p.radius_lg * sc, p.bg_container);
    stroke_round_rect(rt, card, p.radius_lg * sc, p.border_secondary, 1.0);

    if let Some(bmp) = &s.logo_bmp {
        draw_bitmap(rt, bmp, FRect::new(card.x + (card.w - 58.0 * sc) * 0.5, card.y + 34.0 * sc, 58.0 * sc, 58.0 * sc), None, false);
    }
    draw_text(&s.d2d, rt, "LiteShot", FRect::new(card.x, card.y + 104.0 * sc, card.w, 32.0 * sc), 22.0 * sc, FontWeight::Bold, p.primary, Align::Center, false);
    let version_text = format!("版本 {}", env!("CARGO_PKG_VERSION"));
    draw_text(&s.d2d, rt, &version_text, FRect::new(card.x, card.y + 138.0 * sc, card.w, 22.0 * sc), 12.5 * sc, FontWeight::Normal, p.text_secondary, Align::Center, false);

    draw_line(rt, card.x + 60.0 * sc, card.y + 174.0 * sc, card.x + card.w - 60.0 * sc, card.y + 174.0 * sc, p.border_secondary, 1.0);

    let url = "https://github.com/onllovtxy/LiteShot";
    let uw = s.d2d.measure_text_width(url, 12.5 * sc, FontWeight::Medium) + 8.0 * sc;
    let ur = FRect::new(card.x + (card.w - uw) * 0.5, card.y + 194.0 * sc, uw, 24.0 * sc);
    let hov = s.hovered == Some(HitId::OpenRepoUrl);
    let link_col = if hov { p.primary_hover } else { p.primary };
    draw_text(&s.d2d, rt, url, ur, 12.5 * sc, FontWeight::Medium, link_col, Align::Center, false);
    if hov {
        draw_line(rt, ur.x + 4.0 * sc, ur.y + ur.h - 3.0 * sc, ur.x + ur.w - 4.0 * sc, ur.y + ur.h - 3.0 * sc, link_col, 1.0);
    }
    s.hits.push((HitId::OpenRepoUrl, ur));
}

fn popup_menu(hwnd: HWND, r: FRect, labels: &[&str]) -> Option<usize> {
    unsafe {
        let menu: HMENU = CreatePopupMenu().ok()?;
        for (i, lbl) in labels.iter().enumerate() {
            let wl = wide_null(lbl);
            let _ = AppendMenuW(menu, MF_STRING, i + 1, PCWSTR(wl.as_ptr()));
        }
        let mut pt = POINT {
            x: r.x as i32,
            y: (r.y + r.h + 4.0) as i32,
        };
        let _ = ClientToScreen(hwnd, &mut pt);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN, pt.x, pt.y, None, hwnd, None).0;
        let _ = DestroyMenu(menu);
        if cmd >= 1 {
            Some((cmd - 1) as usize)
        } else {
            None
        }
    }
}

fn apply_config_change(s: &mut MainWinState) {
    let _ = s.cfg.save();
    s.palette = Palette::from_config(s.cfg.theme, s.cfg.accent);
    s.logo_bmp = None;
    unsafe {
        let _ = DeleteObject(s.edit_brush.into());
        s.edit_brush = CreateSolidBrush(COLORREF(s.palette.bg_container.to_colorref()));
        enable_dark_titlebar(s.hwnd, s.palette.is_dark);
        if let Some(ic) = create_app_hicon(32, s.palette.primary) {
            SendMessageW(s.hwnd, windows::Win32::UI::WindowsAndMessaging::WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(ic.0 as isize)));
            SendMessageW(s.hwnd, windows::Win32::UI::WindowsAndMessaging::WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(ic.0 as isize)));
        }
        let _ = InvalidateRect(Some(s.hwnd), None, true);
    }
    post_event(AppEvent::ConfigUpdated(s.cfg.clone()));
}

fn handle_click(hit: HitId) {
    match hit {
        HitId::Nav(pg) => {
            let was_rec = MAIN_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    let prev = s.recording_hotkey.take().is_some();
                    s.page = pg;
                    s.scroll_y = 0.0;
                    unsafe {
                        let _ = InvalidateRect(Some(s.hwnd), None, false);
                    }
                    prev
                } else {
                    false
                }
            });
            if was_rec {
                post_event(AppEvent::PauseHotkeys(false));
            }
        }
        HitId::OpenHotkeySettings => {
            MAIN_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    s.page = Page::Settings;
                    // Scroll right down to bring the Global Hotkeys card into comfortable view.
                    s.scroll_y = (180.0 * s.scale).clamp(0.0, s.max_scroll);
                    unsafe {
                        let _ = InvalidateRect(Some(s.hwnd), None, false);
                    }
                }
            });
        }
        HitId::ThemeToggle => {
            MAIN_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    s.cfg.theme = if s.cfg.theme == ThemeMode::Light {
                        ThemeMode::Dark
                    } else {
                        ThemeMode::Light
                    };
                    apply_config_change(s);
                }
            });
        }
        HitId::CardCapture => post_event(AppEvent::StartCapture(CaptureMode::Normal)),
        HitId::CardScroll => post_event(AppEvent::StartCapture(CaptureMode::Scroll)),
        HitId::CardOcr => post_event(AppEvent::StartCapture(CaptureMode::Ocr)),
        HitId::CardTranslate => post_event(AppEvent::StartCapture(CaptureMode::Translate)),
        HitId::OpenTranslateWin => post_event(AppEvent::OpenStandaloneTranslate),
        HitId::ToggleThemeLight => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.cfg.theme = ThemeMode::Light;
                apply_config_change(s);
            }
        }),
        HitId::ToggleThemeDark => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.cfg.theme = ThemeMode::Dark;
                apply_config_change(s);
            }
        }),
        HitId::AccentPurple => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.cfg.accent = AccentPreset::Purple;
                apply_config_change(s);
            }
        }),
        HitId::AccentBlue => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.cfg.accent = AccentPreset::Blue;
                apply_config_change(s);
            }
        }),
        HitId::ToggleMagnifierShow => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.cfg.show_magnifier = true;
                apply_config_change(s);
            }
        }),
        HitId::ToggleMagnifierHide => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.cfg.show_magnifier = false;
                apply_config_change(s);
            }
        }),
        HitId::ToggleTrayShow => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.cfg.show_tray_icon = true;
                apply_config_change(s);
            }
        }),
        HitId::ToggleTrayHide => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.cfg.show_tray_icon = false;
                apply_config_change(s);
            }
        }),
        HitId::ToggleCloseToTray => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.cfg.close_to_tray = true;
                apply_config_change(s);
            }
        }),
        HitId::ToggleCloseQuit => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.cfg.close_to_tray = false;
                apply_config_change(s);
            }
        }),
        HitId::ToggleAutostartOn => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                match set_autostart_enabled(true) {
                    Ok(_) => s.autostart_on = true,
                    Err(e) => s.toast = Some((e, std::time::Instant::now())),
                }
                unsafe {
                    let _ = InvalidateRect(Some(s.hwnd), None, false);
                }
            }
        }),
        HitId::ToggleAutostartOff => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                match set_autostart_enabled(false) {
                    Ok(_) => s.autostart_on = false,
                    Err(e) => s.toast = Some((e, std::time::Instant::now())),
                }
                unsafe {
                    let _ = InvalidateRect(Some(s.hwnd), None, false);
                }
            }
        }),
        HitId::WinMin => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow().as_ref() {
                unsafe {
                    let _ = ShowWindow(s.hwnd, SW_MINIMIZE);
                }
            }
        }),
        HitId::WinMax => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow().as_ref() {
                unsafe {
                    let cmd = if IsZoomed(s.hwnd).as_bool() {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    };
                    let _ = ShowWindow(s.hwnd, cmd);
                }
            }
        }),
        HitId::WinClose => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow().as_ref() {
                unsafe {
                    let _ = PostMessageW(Some(s.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }),
        HitId::ToggleScrollAuto => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.cfg.scroll_mode = ScrollMode::Auto;
                apply_config_change(s);
            }
        }),
        HitId::ToggleScrollManual => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.cfg.scroll_mode = ScrollMode::Manual;
                apply_config_change(s);
            }
        }),
        HitId::RecordHotkey(id) => {
            MAIN_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    s.recording_hotkey = Some(id);
                    unsafe {
                        let _ = InvalidateRect(Some(s.hwnd), None, false);
                    }
                }
            });
            // Temporarily pause global hotkeys so reassigning an existing shortcut captures cleanly.
            post_event(AppEvent::PauseHotkeys(true));
        }
        HitId::ResetHotkeys => MAIN_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                let def = AppConfig::default();
                s.cfg.hotkey_capture = def.hotkey_capture;
                s.cfg.hotkey_scroll = def.hotkey_scroll;
                s.cfg.hotkey_ocr = def.hotkey_ocr;
                s.cfg.hotkey_translate = def.hotkey_translate;
                s.cfg.hotkey_translate_window = def.hotkey_translate_window;
                s.recording_hotkey = None;
                apply_config_change(s);
            }
        }),
        HitId::OcrLangSelect => {
            let info = MAIN_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                let r = s.hits.iter().find(|(id, _)| *id == HitId::OcrLangSelect)?.1;
                Some((s.hwnd, r))
            });
            if let Some((hwnd, r)) = info {
                let langs = available_languages();
                let mut labels = vec!["自动（中文优先）".to_string()];
                for l in &langs {
                    labels.push(format!("{} ({})", l.display_name, l.tag));
                }
                let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
                if let Some(idx) = popup_menu(hwnd, r, &refs) {
                    MAIN_WIN.with(|slot| {
                        if let Some(s) = slot.borrow_mut().as_mut() {
                            s.cfg.ocr_lang = if idx == 0 {
                                "auto".to_string()
                            } else {
                                langs[idx - 1].tag.clone()
                            };
                            apply_config_change(s);
                        }
                    });
                }
            }
        }
        HitId::TrEngineSelect => {
            let info = MAIN_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                let r = s.hits.iter().find(|(id, _)| *id == HitId::TrEngineSelect)?.1;
                Some((s.hwnd, r))
            });
            if let Some((hwnd, r)) = info {
                let refs: Vec<&str> = TranslateEngine::all().iter().map(|e| e.display_name()).collect();
                if let Some(idx) = popup_menu(hwnd, r, &refs) {
                    MAIN_WIN.with(|slot| {
                        if let Some(s) = slot.borrow_mut().as_mut() {
                            s.cfg.translate_engine = TranslateEngine::all()[idx];
                            apply_config_change(s);
                        }
                    });
                }
            }
        }
        HitId::TrSourceSelect => {
            let info = MAIN_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                let r = s.hits.iter().find(|(id, _)| *id == HitId::TrSourceSelect)?.1;
                Some((s.hwnd, r))
            });
            if let Some((hwnd, r)) = info {
                let refs: Vec<&str> = SOURCE_LANGS.iter().map(|l| l.label).collect();
                if let Some(idx) = popup_menu(hwnd, r, &refs) {
                    MAIN_WIN.with(|slot| {
                        if let Some(s) = slot.borrow_mut().as_mut() {
                            s.cfg.translate_source = SOURCE_LANGS[idx].code.to_string();
                            apply_config_change(s);
                        }
                    });
                }
            }
        }
        HitId::TrTargetSelect => {
            let info = MAIN_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                let r = s.hits.iter().find(|(id, _)| *id == HitId::TrTargetSelect)?.1;
                Some((s.hwnd, r))
            });
            if let Some((hwnd, r)) = info {
                let refs: Vec<&str> = TARGET_LANGS.iter().map(|l| l.label).collect();
                if let Some(idx) = popup_menu(hwnd, r, &refs) {
                    MAIN_WIN.with(|slot| {
                        if let Some(s) = slot.borrow_mut().as_mut() {
                            s.cfg.translate_target = TARGET_LANGS[idx].code.to_string();
                            apply_config_change(s);
                        }
                    });
                }
            }
        }
        HitId::BrowseSaveDir => {
            if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                MAIN_WIN.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        s.cfg.save_dir = folder.to_string_lossy().to_string();
                        apply_config_change(s);
                    }
                });
            }
        }
        HitId::OpenSaveDir => {
            let dir = MAIN_WIN.with(|slot| {
                slot.borrow().as_ref().map(|s| s.cfg.ensure_save_dir().to_string_lossy().to_string())
            });
            if let Some(d) = dir {
                open_folder(&d);
            }
        }
        HitId::OpenRepoUrl => {
            open_folder("https://github.com/onllovtxy/LiteShot");
        }
    }
}

extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                unsafe {
                    if IsZoomed(hwnd).as_bool() {
                        let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                        let mut mi = MONITORINFO {
                            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                            ..Default::default()
                        };
                        if GetMonitorInfoW(mon, &mut mi).as_bool() {
                            params.rgrc[0] = mi.rcWork;
                        } else {
                            let fx = GetSystemMetrics(SM_CXFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER);
                            let fy = GetSystemMetrics(SM_CYFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER);
                            params.rgrc[0].left += fx;
                            params.rgrc[0].top += fy;
                            params.rgrc[0].right -= fx;
                            params.rgrc[0].bottom -= fy;
                        }
                    }
                }
                LRESULT(0)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            }
            let (w, h, sc, on_hit) = MAIN_WIN.with(|slot| {
                let g = slot.borrow();
                if let Some(s) = g.as_ref() {
                    let over_btn = s.hits.iter().rev().any(|(id, r)| {
                        let is_cap_btn = matches!(id, HitId::WinMin | HitId::WinMax | HitId::WinClose);
                        if !is_cap_btn && s.page == Page::Settings && pt.y < (34.0 * s.scale) as i32 {
                            return false;
                        }
                        r.contains(pt.x as f32, pt.y as f32)
                    });
                    (s.size.0 as i32, s.size.1 as i32, s.scale, over_btn)
                } else {
                    (0, 0, 1.0, false)
                }
            });
            let zoomed = unsafe { IsZoomed(hwnd).as_bool() };
            let edge = (6.0 * sc) as i32;
            if !zoomed && w > 0 && h > 0 {
                let l = pt.x < edge;
                let r = pt.x >= w - edge;
                let t = pt.y < edge;
                let b = pt.y >= h - edge;
                if t && l { return LRESULT(13); } // HTTOPLEFT
                if t && r { return LRESULT(14); } // HTTOPRIGHT
                if b && l { return LRESULT(16); } // HTBOTTOMLEFT
                if b && r { return LRESULT(17); } // HTBOTTOMRIGHT
                if l { return LRESULT(10); }      // HTLEFT
                if r { return LRESULT(11); }      // HTRIGHT
                if t { return LRESULT(12); }      // HTTOP
                if b { return LRESULT(15); }      // HTBOTTOM
            }
            if pt.y >= 0 && pt.y <= (36.0 * sc) as i32 && !on_hit {
                return LRESULT(2); // HTCAPTION
            }
            LRESULT(1) // HTCLIENT
        }
        WM_GETMINMAXINFO => {
            let sc = dpi_scale_for_window(hwnd);
            let mmi = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            mmi.ptMinTrackSize.x = (780.0 * sc) as i32;
            mmi.ptMinTrackSize.y = (520.0 * sc) as i32;
            LRESULT(0)
        }
        WM_SIZE => {
            let nw = (lparam.0 & 0xFFFF) as u32;
            let nh = ((lparam.0 >> 16) & 0xFFFF) as u32;
            MAIN_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    s.size = (nw.max(1), nh.max(1));
                }
            });
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
                let _ = UpdateWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if code == EN_CHANGE && matches!(id, ID_EDIT_URL | ID_EDIT_KEY | ID_EDIT_MODEL) {
                MAIN_WIN.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        if s.suppress_edit {
                            return;
                        }
                        s.cfg.custom_api_url = read_window_text(s.edit_url);
                        s.cfg.custom_api_key = read_window_text(s.edit_key);
                        s.cfg.custom_api_model = read_window_text(s.edit_model);
                        let _ = s.cfg.save();
                        post_event(AppEvent::ConfigApiUpdated(s.cfg.clone()));
                    }
                });
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            let res = MAIN_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                unsafe {
                    SetTextColor(hdc, COLORREF(s.palette.text.to_colorref()));
                    SetBkColor(hdc, COLORREF(s.palette.bg_container.to_colorref()));
                }
                Some(s.edit_brush.0 as isize)
            });
            if let Some(b) = res {
                LRESULT(b)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            MAIN_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    let cap_h = 34.0 * s.scale;
                    let mut hit = None;
                    // Reverse order so top-right caption buttons always take priority over scrolled content.
                    for (id, r) in s.hits.iter().rev() {
                        let is_cap_btn = matches!(id, HitId::WinMin | HitId::WinMax | HitId::WinClose);
                        if !is_cap_btn && s.page == Page::Settings && y < cap_h {
                            continue;
                        }
                        if r.contains(x, y) {
                            hit = Some(*id);
                            break;
                        }
                    }
                    if hit != s.hovered {
                        s.hovered = hit;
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
            let hit = MAIN_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                let cap_h = 34.0 * s.scale;
                for (id, r) in s.hits.iter().rev() {
                    let is_cap_btn = matches!(id, HitId::WinMin | HitId::WinMax | HitId::WinClose);
                    if !is_cap_btn && s.page == Page::Settings && y < cap_h {
                        continue;
                    }
                    if r.contains(x, y) {
                        return Some(*id);
                    }
                }
                None
            });
            if let Some(h) = hit {
                handle_click(h);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
            MAIN_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    if s.page == Page::Settings {
                        s.scroll_y = (s.scroll_y - delta * 0.45).clamp(0.0, s.max_scroll);
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let vk = wparam.0 as u32;
            let is_keyup = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            // Windows suppresses WM_KEYDOWN for Print Screen (VK_SNAPSHOT) and only delivers WM_KEYUP/WM_SYSKEYUP.
            if is_keyup && vk != VK_SNAPSHOT.0 as u32 {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            let mut handled = false;
            let mut resume_only = false;
            MAIN_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    if let Some(rec_id) = s.recording_hotkey {
                        handled = true;
                        if vk == VK_ESCAPE.0 as u32 {
                            s.recording_hotkey = None;
                            resume_only = true;
                            unsafe {
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            return;
                        }
                        if vk == VK_BACK.0 as u32 || vk == VK_DELETE.0 as u32 {
                            match rec_id {
                                0 => s.cfg.hotkey_capture.clear(),
                                1 => s.cfg.hotkey_scroll.clear(),
                                2 => s.cfg.hotkey_ocr.clear(),
                                3 => s.cfg.hotkey_translate.clear(),
                                4 => s.cfg.hotkey_translate_window.clear(),
                                _ => {}
                            }
                            s.recording_hotkey = None;
                            apply_config_change(s);
                            return;
                        }
                        let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
                        let alt = unsafe { (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 };
                        let shift = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
                        let win = unsafe {
                            ((GetKeyState(VK_LWIN.0 as i32) as u16 & 0x8000) != 0)
                                || ((GetKeyState(VK_RWIN.0 as i32) as u16 & 0x8000) != 0)
                        };
                        if let Some(spec) = format_vk_hotkey(ctrl, alt, shift, win, vk) {
                            match rec_id {
                                0 => s.cfg.hotkey_capture = spec,
                                1 => s.cfg.hotkey_scroll = spec,
                                2 => s.cfg.hotkey_ocr = spec,
                                3 => s.cfg.hotkey_translate = spec,
                                4 => s.cfg.hotkey_translate_window = spec,
                                _ => {}
                            }
                            s.recording_hotkey = None;
                            apply_config_change(s);
                        }
                    }
                }
            });
            if resume_only {
                post_event(AppEvent::PauseHotkeys(false));
            }
            if handled {
                LRESULT(0)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                MAIN_WIN.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        paint_main(s);
                    }
                });
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let to_tray = MAIN_WIN.with(|slot| {
                slot.borrow().as_ref().map(|s| s.cfg.close_to_tray).unwrap_or(false)
            });
            if to_tray {
                hide_main_window();
            } else {
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            MAIN_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    unsafe {
                        let _ = DeleteObject(s.edit_brush.into());
                        let _ = DeleteObject(s._edit_font.into());
                    }
                }
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
