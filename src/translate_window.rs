use crate::config::{AppConfig, TranslateEngine};
use crate::cursor::{set_system_cursor, track_mouse_leave, CursorKind, WM_MOUSELEAVE_MSG};
use crate::d2d::{
    draw_button, draw_line, draw_text, fill_circle, fill_rect, fill_round_rect, stroke_round_rect,
    Align, BtnKind, D2dCtx, FRect, FontWeight,
};
use crate::events::{TranslateDoneMsg, WM_APP_TRANSLATE_DONE};
use crate::icon::{create_app_hicon, VecIcon};
use crate::image_buf::copy_text_to_clipboard;
use crate::theme::Palette;
use crate::translate::{lang_label, translate_text, SOURCE_LANGS, TARGET_LANGS};
use crate::win_util::{
    cursor_screen_pos, dpi_scale_for_window, enable_dark_titlebar, enable_rounded_corners,
    read_window_text, register_window_class_default, set_window_text, wide_null,
};
use crate::{log_info, log_warn};
use std::cell::RefCell;
use std::thread;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint,
    InvalidateRect, ScreenToClient, SetBkColor, SetTextColor, HBRUSH, HDC, HFONT, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetClientRect, KillTimer, PostMessageW, SendMessageW, SetForegroundWindow, SetTimer,
    SetWindowPos, ShowWindow, TrackPopupMenu, CW_USEDEFAULT, EN_CHANGE, ES_AUTOVSCROLL,
    ES_MULTILINE, ES_WANTRETURN, HMENU, HTCLIENT, ICON_BIG, ICON_SMALL, MF_STRING, MINMAXINFO,
    SWP_NOZORDER, SW_SHOW, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_MOUSEMOVE,
    WM_PAINT, WM_SETCURSOR, WM_SETFONT, WM_SIZE, WM_TIMER, WS_CHILD, WS_EX_WINDOWEDGE,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE, WS_VSCROLL,
};

const ID_SRC_EDIT: usize = 301;
const ID_DST_EDIT: usize = 302;
const TIMER_DEBOUNCE: usize = 77;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrBtn {
    SourceLang,
    Swap,
    TargetLang,
    Engine,
    Retry,
    Clear,
    Close,
    CopyResult,
    CopyAndClose,
}

struct TranslateState {
    hwnd: HWND,
    src_edit: HWND,
    dst_edit: HWND,
    bg_brush: HBRUSH,
    font: HFONT,
    cfg: AppConfig,
    palette: Palette,
    scale: f32,
    size: (u32, u32),
    d2d: D2dCtx,
    source_lang: String,
    target_lang: String,
    loading: bool,
    error_text: Option<String>,
    status_text: String,
    seq: u64,
    suppress_change: bool,
    hovered_btn: Option<TrBtn>,
    btn_rects: Vec<(TrBtn, FRect)>,
    copied_tip: Option<(String, std::time::Instant)>,
}

thread_local! {
    static TR_WIN: RefCell<Option<TranslateState>> = const { RefCell::new(None) };
    static TR_CLASS_INIT: RefCell<bool> = const { RefCell::new(false) };
}

pub fn open_translate_window(cfg: AppConfig, initial_text: Option<String>) -> Result<(), String> {
    let existing = TR_WIN.with(|slot| slot.borrow().as_ref().map(|s| (s.hwnd, s.src_edit)));
    if let Some((hwnd, src_edit)) = existing {
        update_translate_theme(&cfg);
        if let Some(ref txt) = initial_text {
            TR_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    s.suppress_change = true;
                }
            });
            set_window_text(src_edit, &txt.replace('\n', "\r\n"));
            TR_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    s.suppress_change = false;
                }
            });
        }
        log_info!(
            "translate window show existing initial_text={}",
            initial_text.is_some()
        );
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        if initial_text
            .as_deref()
            .map(|t| !t.trim().is_empty())
            .unwrap_or(false)
        {
            trigger_translate();
        }
        return Ok(());
    }

    TR_CLASS_INIT.with(|init| {
        if !*init.borrow() {
            register_window_class_default(w!("LiteShotTranslateWin"), Some(tr_wnd_proc));
            *init.borrow_mut() = true;
        }
    });

    let palette = Palette::from_config(cfg.theme, cfg.accent);
    let d2d = D2dCtx::new().map_err(|e| format!("初始化 Direct2D 失败: {e}"))?;
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let init_scale = dpi_scale_for_window(HWND::default());
    let win_w = (760.0 * init_scale) as i32;
    let win_h = (520.0 * init_scale) as i32;
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_WINDOWEDGE,
            w!("LiteShotTranslateWin"),
            w!("LiteShot - 翻译"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            win_w,
            win_h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("创建翻译窗口失败: {e}"))?
    };

    let scale = dpi_scale_for_window(hwnd);
    enable_dark_titlebar(hwnd, palette.is_dark);
    enable_rounded_corners(hwnd);
    crate::win_util::set_caption_color(hwnd, palette.bg_container.to_colorref());
    if let Some(ic) = create_app_hicon(32) {
        unsafe {
            SendMessageW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(ic.0 as isize)),
            );
            SendMessageW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(ic.0 as isize)),
            );
        }
    }

    let make_edit = |id: usize| -> Result<HWND, String> {
        unsafe {
            CreateWindowExW(
                windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD
                    | WS_VISIBLE
                    | WS_VSCROLL
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                        (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
                    ),
                0,
                0,
                100,
                100,
                Some(hwnd),
                Some(windows::Win32::UI::WindowsAndMessaging::HMENU(id as *mut _)),
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("创建输入框失败: {e}"))
        }
    };
    let src_edit = make_edit(ID_SRC_EDIT)?;
    let dst_edit = make_edit(ID_DST_EDIT)?;

    let font = unsafe {
        CreateFontW(
            -(14.5 * scale) as i32,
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
        SendMessageW(
            src_edit,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        SendMessageW(
            dst_edit,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    let bg_brush = unsafe { CreateSolidBrush(COLORREF(palette.bg_container.to_colorref())) };

    let mut cr = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut cr);
    }

    let source_lang = cfg.translate_source.clone();
    let target_lang = cfg.translate_target.clone();
    let has_init = initial_text
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);

    TR_WIN.with(|slot| {
        *slot.borrow_mut() = Some(TranslateState {
            hwnd,
            src_edit,
            dst_edit,
            bg_brush,
            font,
            cfg,
            palette,
            scale,
            size: (cr.right.max(1) as u32, cr.bottom.max(1) as u32),
            d2d,
            source_lang,
            target_lang,
            loading: false,
            error_text: None,
            status_text: String::new(),
            seq: 0,
            suppress_change: true,
            hovered_btn: None,
            btn_rects: Vec::new(),
            copied_tip: None,
        });
    });

    if let Some(txt) = initial_text {
        set_window_text(src_edit, &txt.replace('\n', "\r\n"));
    }
    TR_WIN.with(|slot| {
        if let Some(s) = slot.borrow_mut().as_mut() {
            s.suppress_change = false;
        }
    });

    log_info!("translate window created has_initial_text={has_init}");
    layout_tr_children();
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    if has_init {
        trigger_translate();
    }
    Ok(())
}

pub fn close_translate_window() {
    let st = TR_WIN.with(|slot| slot.borrow_mut().take());
    if let Some(s) = st {
        log_info!("translate window close");
        unsafe {
            let _ = DestroyWindow(s.hwnd);
            let _ = DeleteObject(s.bg_brush.into());
            let _ = DeleteObject(s.font.into());
        }
    }
}

pub fn update_translate_theme(cfg: &AppConfig) {
    let info = TR_WIN.with(|slot| {
        let mut guard = slot.borrow_mut();
        let s = guard.as_mut()?;
        s.cfg = cfg.clone();
        s.palette = Palette::from_config(cfg.theme, cfg.accent);
        Some((
            s.hwnd,
            s.src_edit,
            s.dst_edit,
            s.bg_brush,
            s.palette.is_dark,
            s.palette.bg_container.to_colorref(),
        ))
    });
    if let Some((hwnd, src_edit, dst_edit, old_brush, is_dark, bg_color)) = info {
        let new_brush = unsafe { CreateSolidBrush(COLORREF(bg_color)) };
        TR_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.bg_brush = new_brush;
            }
        });
        unsafe {
            let _ = DeleteObject(old_brush.into());
            enable_dark_titlebar(hwnd, is_dark);
            crate::win_util::set_caption_color(hwnd, bg_color);
            let _ = InvalidateRect(Some(hwnd), None, true);
            let _ = InvalidateRect(Some(src_edit), None, true);
            let _ = InvalidateRect(Some(dst_edit), None, true);
        }
    }
}

fn trigger_translate() {
    let handles = TR_WIN.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|s| (s.hwnd, s.src_edit, s.dst_edit))
    });
    let Some((hwnd, src_edit, dst_edit)) = handles else {
        return;
    };

    let text = read_window_text(src_edit);
    if text.trim().is_empty() {
        TR_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.loading = false;
                s.error_text = None;
                s.status_text.clear();
            }
        });
        set_window_text(dst_edit, "");
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        return;
    }

    let job = TR_WIN.with(|slot| {
        let mut guard = slot.borrow_mut();
        let s = guard.as_mut()?;
        s.seq += 1;
        s.loading = true;
        s.error_text = None;
        s.status_text = "翻译中".to_string();
        Some((
            s.hwnd.0 as isize,
            s.seq,
            text,
            s.source_lang.clone(),
            s.target_lang.clone(),
            s.cfg.clone(),
            s.hwnd,
        ))
    });

    if let Some((hwnd_raw, seq, text, src, dst, cfg, win_hwnd)) = job {
        log_info!(
            "translate job start seq={} src={} dst={} engine={:?} chars={}",
            seq,
            src,
            dst,
            cfg.translate_engine,
            text.chars().count()
        );
        unsafe {
            let _ = InvalidateRect(Some(win_hwnd), None, false);
        }
        thread::spawn(move || {
            let res = translate_text(&text, &src, &dst, &cfg);
            match &res {
                Ok((_, target)) => {
                    log_info!(
                        "translate job ok seq={} chars={}",
                        seq,
                        target.chars().count()
                    )
                }
                Err(err) => log_warn!("translate job failed seq={} err={}", seq, err),
            }
            let boxed = Box::new(TranslateDoneMsg { seq, result: res });
            let ptr = Box::into_raw(boxed);
            unsafe {
                if PostMessageW(
                    Some(HWND(hwnd_raw as *mut _)),
                    WM_APP_TRANSLATE_DONE,
                    WPARAM(0),
                    LPARAM(ptr as isize),
                )
                .is_err()
                {
                    drop(Box::from_raw(ptr));
                }
            }
        });
    }
}

fn layout_tr_children() {
    let layout = TR_WIN.with(|slot| {
        let guard = slot.borrow();
        let s = guard.as_ref()?;
        let w = s.size.0 as f32;
        let h = s.size.1 as f32;
        let sc = s.scale;
        let top_h = 56.0 * sc;
        let err_h = if s.error_text.is_some() {
            40.0 * sc
        } else {
            0.0
        };
        let bot_h = 56.0 * sc;
        let pad = 16.0 * sc;
        let gap = 14.0 * sc;
        let card_hdr = 32.0 * sc;
        let body_y = top_h + pad + err_h;
        let body_h = (h - body_y - bot_h - pad).max(80.0);
        let col_w = ((w - pad * 2.0 - gap) * 0.5).max(120.0);

        let ex1 = (pad + 12.0 * sc) as i32;
        let ey = (body_y + card_hdr + 6.0 * sc) as i32;
        let ew = (col_w - 24.0 * sc).max(60.0) as i32;
        let eh = (body_h - card_hdr - 16.0 * sc).max(40.0) as i32;
        let ex2 = (pad + col_w + gap + 12.0 * sc) as i32;
        Some((s.src_edit, s.dst_edit, ex1, ey, ew, eh, ex2))
    });
    if let Some((src_edit, dst_edit, ex1, ey, ew, eh, ex2)) = layout {
        unsafe {
            let _ = SetWindowPos(src_edit, None, ex1, ey, ew, eh, SWP_NOZORDER);
            let _ = SetWindowPos(dst_edit, None, ex2, ey, ew, eh, SWP_NOZORDER);
        }
    }
}

fn paint_translate(s: &mut TranslateState) {
    let (w, h) = s.size;
    if s.d2d.ensure_rt(s.hwnd, w, h).is_err() {
        return;
    }
    let Some(rt_hwnd) = s.d2d.rt.as_ref() else {
        return;
    };
    let rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget = rt_hwnd;
    let p = s.palette;
    let sc = s.scale;
    let top_h = 56.0 * sc;
    let bot_h = 56.0 * sc;
    let pad = 16.0 * sc;
    let gap = 14.0 * sc;
    let err_h = if s.error_text.is_some() {
        40.0 * sc
    } else {
        0.0
    };

    unsafe { rt.BeginDraw() };
    fill_rect(rt, FRect::new(0.0, 0.0, w as f32, h as f32), p.bg_layout);

    // Top control bar
    fill_rect(rt, FRect::new(0.0, 0.0, w as f32, top_h), p.bg_container);
    draw_line(rt, 0.0, top_h, w as f32, top_h, p.border_secondary, 1.0);

    s.btn_rects.clear();
    let bh = 32.0 * sc;
    let by = (top_h - bh) * 0.5;
    let mut cx = pad;

    let src_r = FRect::new(cx, by, 108.0 * sc, bh);
    draw_button(
        &s.d2d,
        rt,
        &p,
        src_r,
        lang_label(&s.source_lang),
        Some(VecIcon::ChevronDown),
        BtnKind::Default,
        s.hovered_btn == Some(TrBtn::SourceLang),
        sc,
    );
    s.btn_rects.push((TrBtn::SourceLang, src_r));
    cx += src_r.w + 6.0 * sc;

    let swap_r = FRect::new(cx, by, 32.0 * sc, bh);
    draw_button(
        &s.d2d,
        rt,
        &p,
        swap_r,
        "",
        Some(VecIcon::Swap),
        BtnKind::Ghost,
        s.hovered_btn == Some(TrBtn::Swap),
        sc,
    );
    s.btn_rects.push((TrBtn::Swap, swap_r));
    cx += swap_r.w + 6.0 * sc;

    let tgt_r = FRect::new(cx, by, 108.0 * sc, bh);
    draw_button(
        &s.d2d,
        rt,
        &p,
        tgt_r,
        lang_label(&s.target_lang),
        Some(VecIcon::ChevronDown),
        BtnKind::Default,
        s.hovered_btn == Some(TrBtn::TargetLang),
        sc,
    );
    s.btn_rects.push((TrBtn::TargetLang, tgt_r));

    let eng_label = s.cfg.translate_engine.display_name();
    let eng_w = (s
        .d2d
        .measure_text_width(eng_label, 12.0 * sc, FontWeight::Medium)
        + 34.0 * sc)
        .max(146.0 * sc);
    let eng_r = FRect::new(w as f32 - pad - eng_w, by, eng_w, bh);
    draw_button(
        &s.d2d,
        rt,
        &p,
        eng_r,
        eng_label,
        Some(VecIcon::ChevronDown),
        BtnKind::ActiveSoft,
        s.hovered_btn == Some(TrBtn::Engine),
        sc,
    );
    s.btn_rects.push((TrBtn::Engine, eng_r));

    // Error alert banner (Ant Design Alert style)
    if let Some(ref err) = s.error_text {
        let er = FRect::new(pad, top_h + 8.0 * sc, w as f32 - pad * 2.0, 32.0 * sc);
        fill_round_rect(rt, er, p.radius_sm * sc, p.error_bg);
        stroke_round_rect(rt, er, p.radius_sm * sc, p.error_border, 1.0);
        draw_text(
            &s.d2d,
            rt,
            err,
            FRect::new(er.x + 12.0 * sc, er.y, er.w - 86.0 * sc, er.h),
            12.0 * sc,
            FontWeight::Normal,
            p.error,
            Align::Left,
            false,
        );
        let retry_r = FRect::new(
            er.x + er.w - 66.0 * sc,
            er.y + 3.0 * sc,
            58.0 * sc,
            er.h - 6.0 * sc,
        );
        draw_button(
            &s.d2d,
            rt,
            &p,
            retry_r,
            "重试",
            None,
            BtnKind::Ghost,
            s.hovered_btn == Some(TrBtn::Retry),
            sc,
        );
        s.btn_rects.push((TrBtn::Retry, retry_r));
    }

    // Two side-by-side Ant Design text cards
    let body_y = top_h + pad + err_h;
    let body_h = (h as f32 - body_y - bot_h - pad).max(80.0);
    let col_w = ((w as f32 - pad * 2.0 - gap) * 0.5).max(120.0);

    let c1 = FRect::new(pad, body_y, col_w, body_h);
    fill_round_rect(rt, c1, p.radius_lg * sc, p.bg_container);
    stroke_round_rect(rt, c1, p.radius_lg * sc, p.border_secondary, 1.0);
    draw_text(
        &s.d2d,
        rt,
        "原文",
        FRect::new(c1.x + 14.0 * sc, c1.y + 2.0 * sc, 100.0 * sc, 30.0 * sc),
        12.0 * sc,
        FontWeight::SemiBold,
        p.text_secondary,
        Align::Left,
        false,
    );
    draw_line(
        rt,
        c1.x,
        c1.y + 32.0 * sc,
        c1.x + c1.w,
        c1.y + 32.0 * sc,
        p.border_secondary,
        1.0,
    );

    let c2 = FRect::new(pad + col_w + gap, body_y, col_w, body_h);
    fill_round_rect(rt, c2, p.radius_lg * sc, p.bg_container);
    stroke_round_rect(rt, c2, p.radius_lg * sc, p.border_secondary, 1.0);
    draw_text(
        &s.d2d,
        rt,
        "译文",
        FRect::new(c2.x + 14.0 * sc, c2.y + 2.0 * sc, 100.0 * sc, 30.0 * sc),
        12.0 * sc,
        FontWeight::SemiBold,
        p.primary,
        Align::Left,
        false,
    );
    draw_line(
        rt,
        c2.x,
        c2.y + 32.0 * sc,
        c2.x + c2.w,
        c2.y + 32.0 * sc,
        p.border_secondary,
        1.0,
    );

    // Bottom footer action bar.
    let foot_y = h as f32 - bot_h;
    fill_rect(rt, FRect::new(0.0, foot_y, w as f32, bot_h), p.bg_container);
    draw_line(rt, 0.0, foot_y, w as f32, foot_y, p.border_secondary, 1.0);

    let shown = if let Some((ref tip, t)) = s.copied_tip {
        if t.elapsed().as_secs_f32() < 1.8 {
            tip.as_str()
        } else {
            s.status_text.as_str()
        }
    } else {
        s.status_text.as_str()
    };
    if !shown.is_empty() || s.loading || s.error_text.is_some() {
        let dot_col = if s.loading {
            p.warning
        } else if s.error_text.is_some() {
            p.error
        } else {
            p.success
        };
        fill_circle(rt, pad + 6.0 * sc, foot_y + bot_h * 0.5, 4.0 * sc, dot_col);
        draw_text(
            &s.d2d,
            rt,
            shown,
            FRect::new(pad + 18.0 * sc, foot_y, 260.0 * sc, bot_h),
            12.0 * sc,
            FontWeight::Normal,
            p.text_secondary,
            Align::Left,
            false,
        );
    }

    let fby = foot_y + (bot_h - bh) * 0.5;
    let mut rx = w as f32 - pad;

    let cc_r = FRect::new(rx - 98.0 * sc, fby, 98.0 * sc, bh);
    draw_button(
        &s.d2d,
        rt,
        &p,
        cc_r,
        "复制并关闭",
        None,
        BtnKind::Primary,
        s.hovered_btn == Some(TrBtn::CopyAndClose),
        sc,
    );
    s.btn_rects.push((TrBtn::CopyAndClose, cc_r));
    rx = cc_r.x - 8.0 * sc;

    let cp_r = FRect::new(rx - 86.0 * sc, fby, 86.0 * sc, bh);
    draw_button(
        &s.d2d,
        rt,
        &p,
        cp_r,
        "复制译文",
        Some(VecIcon::Copy),
        BtnKind::Default,
        s.hovered_btn == Some(TrBtn::CopyResult),
        sc,
    );
    s.btn_rects.push((TrBtn::CopyResult, cp_r));
    rx = cp_r.x - 8.0 * sc;

    let cl_r = FRect::new(rx - 62.0 * sc, fby, 62.0 * sc, bh);
    draw_button(
        &s.d2d,
        rt,
        &p,
        cl_r,
        "关闭",
        None,
        BtnKind::Default,
        s.hovered_btn == Some(TrBtn::Close),
        sc,
    );
    s.btn_rects.push((TrBtn::Close, cl_r));
    rx = cl_r.x - 8.0 * sc;

    let clr_r = FRect::new(rx - 64.0 * sc, fby, 64.0 * sc, bh);
    draw_button(
        &s.d2d,
        rt,
        &p,
        clr_r,
        "清空",
        Some(VecIcon::Trash),
        BtnKind::Ghost,
        s.hovered_btn == Some(TrBtn::Clear),
        sc,
    );
    s.btn_rects.push((TrBtn::Clear, clr_r));

    let _ = unsafe { rt.EndDraw(None, None) };
}

fn popup_select(hwnd: HWND, r: FRect, items: &[&str]) -> Option<usize> {
    unsafe {
        let menu: HMENU = CreatePopupMenu().ok()?;
        for (i, label) in items.iter().enumerate() {
            let wlabel = wide_null(label);
            let _ = AppendMenuW(menu, MF_STRING, i + 1, PCWSTR(wlabel.as_ptr()));
        }
        let mut pt = POINT {
            x: r.x as i32,
            y: (r.y + r.h + 4.0) as i32,
        };
        let _ = ClientToScreen(hwnd, &mut pt);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        )
        .0;
        let _ = DestroyMenu(menu);
        if cmd >= 1 {
            Some((cmd - 1) as usize)
        } else {
            None
        }
    }
}

fn handle_tr_btn(btn: TrBtn) {
    match btn {
        TrBtn::Close => close_translate_window(),
        TrBtn::Clear => {
            let handles = TR_WIN.with(|slot| {
                let mut guard = slot.borrow_mut();
                let s = guard.as_mut()?;
                s.suppress_change = true;
                s.error_text = None;
                s.status_text.clear();
                Some((s.hwnd, s.src_edit, s.dst_edit))
            });
            if let Some((hwnd, src_edit, dst_edit)) = handles {
                set_window_text(src_edit, "");
                set_window_text(dst_edit, "");
                TR_WIN.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        s.suppress_change = false;
                    }
                });
                layout_tr_children();
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
        }
        TrBtn::CopyResult => {
            let info = TR_WIN.with(|slot| slot.borrow().as_ref().map(|s| (s.hwnd, s.dst_edit)));
            if let Some((hwnd, dst_edit)) = info {
                let txt = read_window_text(dst_edit);
                let _ = copy_text_to_clipboard(&txt);
                TR_WIN.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        s.copied_tip = Some(("已复制译文".to_string(), std::time::Instant::now()));
                    }
                });
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
        }
        TrBtn::CopyAndClose => {
            let dst_edit = TR_WIN.with(|slot| slot.borrow().as_ref().map(|s| s.dst_edit));
            if let Some(dst_edit) = dst_edit {
                let txt = read_window_text(dst_edit);
                let _ = copy_text_to_clipboard(&txt);
            }
            close_translate_window();
        }
        TrBtn::Retry => trigger_translate(),
        TrBtn::Swap => {
            let handles = TR_WIN.with(|slot| {
                let mut guard = slot.borrow_mut();
                let s = guard.as_mut()?;
                let old_src = if s.source_lang == "auto" {
                    "zh-CN".to_string()
                } else {
                    s.source_lang.clone()
                };
                s.source_lang = s.target_lang.clone();
                s.target_lang = old_src;
                s.suppress_change = true;
                Some((s.src_edit, s.dst_edit))
            });
            if let Some((src_edit, dst_edit)) = handles {
                let dst_txt = read_window_text(dst_edit);
                if !dst_txt.trim().is_empty() {
                    set_window_text(src_edit, &dst_txt);
                }
                TR_WIN.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        s.suppress_change = false;
                    }
                });
            }
            trigger_translate();
        }
        TrBtn::SourceLang => {
            let info = TR_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                let r = s.btn_rects.iter().find(|(b, _)| *b == TrBtn::SourceLang)?.1;
                Some((s.hwnd, r))
            });
            if let Some((hwnd, r)) = info {
                let labels: Vec<&str> = SOURCE_LANGS.iter().map(|l| l.label).collect();
                if let Some(idx) = popup_select(hwnd, r, &labels) {
                    if let Some(lang) = SOURCE_LANGS.get(idx) {
                        TR_WIN.with(|slot| {
                            if let Some(s) = slot.borrow_mut().as_mut() {
                                s.source_lang = lang.code.to_string();
                            }
                        });
                        trigger_translate();
                    }
                }
            }
        }
        TrBtn::TargetLang => {
            let info = TR_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                let r = s.btn_rects.iter().find(|(b, _)| *b == TrBtn::TargetLang)?.1;
                Some((s.hwnd, r))
            });
            if let Some((hwnd, r)) = info {
                let labels: Vec<&str> = TARGET_LANGS.iter().map(|l| l.label).collect();
                if let Some(idx) = popup_select(hwnd, r, &labels) {
                    if let Some(lang) = TARGET_LANGS.get(idx) {
                        TR_WIN.with(|slot| {
                            if let Some(s) = slot.borrow_mut().as_mut() {
                                s.target_lang = lang.code.to_string();
                            }
                        });
                        trigger_translate();
                    }
                }
            }
        }
        TrBtn::Engine => {
            let info = TR_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                let r = s.btn_rects.iter().find(|(b, _)| *b == TrBtn::Engine)?.1;
                Some((s.hwnd, r))
            });
            if let Some((hwnd, r)) = info {
                let labels: Vec<&str> = TranslateEngine::all()
                    .iter()
                    .map(|e| e.display_name())
                    .collect();
                if let Some(idx) = popup_select(hwnd, r, &labels) {
                    if let Some(engine) = TranslateEngine::all().get(idx).copied() {
                        TR_WIN.with(|slot| {
                            if let Some(s) = slot.borrow_mut().as_mut() {
                                s.cfg.translate_engine = engine;
                                let _ = s.cfg.save();
                            }
                        });
                        trigger_translate();
                    }
                }
            }
        }
    }
}

extern "system" fn tr_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_GETMINMAXINFO => {
            let sc = dpi_scale_for_window(hwnd);
            let mmi = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            mmi.ptMinTrackSize.x = (620.0 * sc) as i32;
            mmi.ptMinTrackSize.y = (380.0 * sc) as i32;
            LRESULT(0)
        }
        WM_SIZE => {
            let nw = (lparam.0 & 0xFFFF) as u32;
            let nh = ((lparam.0 >> 16) & 0xFFFF) as u32;
            TR_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    s.size = (nw.max(1), nh.max(1));
                }
            });
            layout_tr_children();
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if id == ID_SRC_EDIT && code == EN_CHANGE {
                let should = TR_WIN.with(|slot| {
                    slot.borrow()
                        .as_ref()
                        .map(|s| !s.suppress_change)
                        .unwrap_or(false)
                });
                if should {
                    unsafe {
                        let _ = SetTimer(Some(hwnd), TIMER_DEBOUNCE, 480, None);
                    }
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_DEBOUNCE {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_DEBOUNCE);
                }
                trigger_translate();
            }
            LRESULT(0)
        }
        WM_APP_TRANSLATE_DONE => {
            let msg_box = unsafe { Box::from_raw(lparam.0 as *mut TranslateDoneMsg) };
            let TranslateDoneMsg {
                seq: msg_seq,
                result: msg_result,
            } = *msg_box;
            let apply = TR_WIN.with(|slot| {
                let mut guard = slot.borrow_mut();
                let s = guard.as_mut()?;
                if msg_seq != s.seq {
                    return None;
                }
                s.loading = false;
                match msg_result {
                    Ok((translated, eff_target)) => {
                        s.error_text = None;
                        s.status_text = format!("已译为{}", lang_label(&eff_target));
                        Some((s.dst_edit, Some(translated.replace('\n', "\r\n"))))
                    }
                    Err(err) => {
                        s.error_text = Some(err);
                        s.status_text.clear();
                        Some((s.dst_edit, None))
                    }
                }
            });
            if let Some((dst_edit, text_opt)) = apply {
                if let Some(translated) = text_opt {
                    set_window_text(dst_edit, &translated);
                }
                layout_tr_children();
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            let res = TR_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                unsafe {
                    SetTextColor(hdc, COLORREF(s.palette.text.to_colorref()));
                    SetBkColor(hdc, COLORREF(s.palette.bg_container.to_colorref()));
                }
                Some(s.bg_brush.0 as isize)
            });
            if let Some(b) = res {
                LRESULT(b)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_SETCURSOR => {
            if wparam.0 != hwnd.0 as usize || (lparam.0 & 0xFFFF) as u32 != HTCLIENT {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            let (sx, sy) = cursor_screen_pos();
            let mut pt = POINT { x: sx, y: sy };
            unsafe {
                let _ = ScreenToClient(hwnd, &mut pt);
            }
            let on_btn = TR_WIN.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|s| {
                        s.btn_rects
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
        }
        WM_MOUSEMOVE => {
            track_mouse_leave(hwnd);
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let on_btn = TR_WIN.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(s) = guard.as_mut() else {
                    return false;
                };
                let mut hit = None;
                for (b, r) in &s.btn_rects {
                    if r.contains(x, y) {
                        hit = Some(*b);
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
            TR_WIN.with(|slot| {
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
            let hit = TR_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                for (b, r) in &s.btn_rects {
                    if r.contains(x, y) {
                        return Some(*b);
                    }
                }
                None
            });
            if let Some(b) = hit {
                handle_tr_btn(b);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                TR_WIN.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        paint_translate(s);
                    }
                });
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close_translate_window();
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
