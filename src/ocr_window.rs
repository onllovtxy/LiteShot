use crate::config::AppConfig;
use crate::cursor::{set_system_cursor, track_mouse_leave, CursorKind, WM_MOUSELEAVE_MSG};
use crate::d2d::{
    draw_bitmap, draw_button, draw_line, draw_text, fill_circle, fill_rect, fill_round_rect,
    stroke_rect, stroke_round_rect, Align, BtnKind, D2dCtx, FRect, FontWeight,
};
use crate::events::{post_event, AppEvent, OcrDoneMsg, WM_APP_OCR_DONE};
use crate::icon::{create_app_hicon, VecIcon};
use crate::image_buf::{copy_text_to_clipboard, ImageBuf};
use crate::ocr::{available_languages, recognize_image, OcrLangInfo, OcrLineItem};
use crate::theme::Palette;
use crate::win_util::{
    cursor_screen_pos, dpi_scale_for_window, enable_dark_titlebar, enable_rounded_corners,
    register_window_class_default, set_window_text,
};
use crate::{log_info, log_warn};
use std::cell::RefCell;
use std::thread;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, InvalidateRect,
    ScreenToClient, SetBkColor, SetTextColor, HBRUSH, HDC, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetClientRect, PostMessageW, SendMessageW, SetForegroundWindow, SetWindowPos, ShowWindow,
    TrackPopupMenu, CW_USEDEFAULT, ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN, HTCLIENT, ICON_BIG,
    ICON_SMALL, MF_STRING, MINMAXINFO, SW_SHOW, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN,
    WM_CLOSE, WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_LBUTTONDOWN,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SETCURSOR, WM_SETFONT, WM_SIZE, WS_CHILD,
    WS_EX_WINDOWEDGE, WS_OVERLAPPEDWINDOW, WS_VISIBLE, WS_VSCROLL,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OcrBtn {
    LangSelect,
    Retry,
    Translate,
    CopyAll,
}

struct OcrState {
    hwnd: HWND,
    edit_hwnd: HWND,
    edit_bg_brush: HBRUSH,
    edit_font: windows::Win32::Graphics::Gdi::HFONT,
    cfg: AppConfig,
    palette: Palette,
    scale: f32,
    size: (u32, u32),
    d2d: D2dCtx,
    image: ImageBuf,
    image_bmp: Option<ID2D1Bitmap>,
    langs: Vec<OcrLangInfo>,
    selected_lang: String,
    lines: Vec<OcrLineItem>,
    loading: bool,
    status_text: String,
    seq: u64,
    hovered_btn: Option<OcrBtn>,
    btn_rects: Vec<(OcrBtn, FRect)>,
    img_panel_rect: FRect,
    img_draw_rect: FRect,
    img_scroll_y: f32,
    img_scale: f32,
    hovered_line: Option<usize>,
    copied_tip: Option<(String, std::time::Instant)>,
}

thread_local! {
    static OCR_WIN: RefCell<Option<OcrState>> = const { RefCell::new(None) };
    static OCR_CLASS_INIT: RefCell<bool> = const { RefCell::new(false) };
}

pub fn open_ocr_window(cfg: AppConfig, image: ImageBuf) -> Result<(), String> {
    close_ocr_window();

    OCR_CLASS_INIT.with(|init| {
        if !*init.borrow() {
            register_window_class_default(w!("LiteShotOcrWin"), Some(ocr_wnd_proc));
            *init.borrow_mut() = true;
        }
    });

    let palette = Palette::from_config(cfg.theme, cfg.accent);
    let d2d = D2dCtx::new().map_err(|e| format!("初始化 Direct2D 失败: {e}"))?;
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let init_scale = dpi_scale_for_window(HWND::default());
    let win_w = (960.0 * init_scale) as i32;
    let win_h = (640.0 * init_scale) as i32;
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_WINDOWEDGE,
            w!("LiteShotOcrWin"),
            w!("LiteShot - 提取文字"),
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
        .map_err(|e| format!("创建 OCR 窗口失败: {e}"))?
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

    let edit_hwnd = unsafe {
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
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("创建文本编辑框失败: {e}"))?
    };

    let font_h = -(14.0 * scale) as i32;
    let edit_font = unsafe {
        CreateFontW(
            font_h,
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
            edit_hwnd,
            WM_SETFONT,
            Some(WPARAM(edit_font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    let edit_bg_brush = unsafe { CreateSolidBrush(COLORREF(palette.bg_container.to_colorref())) };

    let mut cr = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut cr);
    }
    let langs = available_languages();
    let selected_lang = cfg.ocr_lang.clone();

    OCR_WIN.with(|slot| {
        *slot.borrow_mut() = Some(OcrState {
            hwnd,
            edit_hwnd,
            edit_bg_brush,
            edit_font,
            cfg,
            palette,
            scale,
            size: (cr.right.max(1) as u32, cr.bottom.max(1) as u32),
            d2d,
            image,
            image_bmp: None,
            langs,
            selected_lang,
            lines: Vec::new(),
            loading: true,
            status_text: "识别中".to_string(),
            seq: 0,
            hovered_btn: None,
            btn_rects: Vec::new(),
            img_panel_rect: FRect::new(0.0, 0.0, 0.0, 0.0),
            img_draw_rect: FRect::new(0.0, 0.0, 0.0, 0.0),
            img_scroll_y: 0.0,
            img_scale: 1.0,
            hovered_line: None,
            copied_tip: None,
        });
    });

    log_info!("ocr window created");
    layout_children();
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    trigger_ocr();
    Ok(())
}

pub fn close_ocr_window() {
    let st = OCR_WIN.with(|slot| slot.borrow_mut().take());
    if let Some(s) = st {
        log_info!("ocr window close");
        unsafe {
            let _ = DestroyWindow(s.hwnd);
            let _ = DeleteObject(s.edit_bg_brush.into());
            let _ = DeleteObject(s.edit_font.into());
        }
    }
}

pub fn update_ocr_theme(cfg: &AppConfig) {
    let info = OCR_WIN.with(|slot| {
        let mut guard = slot.borrow_mut();
        let s = guard.as_mut()?;
        s.cfg = cfg.clone();
        s.palette = Palette::from_config(cfg.theme, cfg.accent);
        Some((
            s.hwnd,
            s.edit_hwnd,
            s.edit_bg_brush,
            s.palette.is_dark,
            s.palette.bg_container.to_colorref(),
        ))
    });
    if let Some((hwnd, edit_hwnd, old_brush, is_dark, bg_color)) = info {
        let new_brush = unsafe { CreateSolidBrush(COLORREF(bg_color)) };
        OCR_WIN.with(|slot| {
            if let Some(s) = slot.borrow_mut().as_mut() {
                s.edit_bg_brush = new_brush;
            }
        });
        unsafe {
            let _ = DeleteObject(old_brush.into());
            enable_dark_titlebar(hwnd, is_dark);
            crate::win_util::set_caption_color(hwnd, bg_color);
            let _ = InvalidateRect(Some(hwnd), None, true);
            let _ = InvalidateRect(Some(edit_hwnd), None, true);
        }
    }
}

fn trigger_ocr() {
    let job = OCR_WIN.with(|slot| {
        let mut guard = slot.borrow_mut();
        let s = guard.as_mut()?;
        s.seq += 1;
        s.loading = true;
        s.status_text = "识别中".to_string();
        Some((
            s.hwnd.0 as isize,
            s.seq,
            s.image.clone(),
            s.selected_lang.clone(),
            s.hwnd,
            s.edit_hwnd,
        ))
    });

    if let Some((hwnd_raw, seq, img, lang, win_hwnd, edit_hwnd)) = job {
        set_window_text(edit_hwnd, "");
        log_info!(
            "ocr job start seq={} lang={} image={}x{}",
            seq,
            lang,
            img.width,
            img.height
        );
        unsafe {
            let _ = InvalidateRect(Some(win_hwnd), None, false);
        }
        thread::spawn(move || {
            let res = recognize_image(&img, &lang);
            match &res {
                Ok(out) => log_info!(
                    "ocr job ok seq={} lang={} lines={} chars={}",
                    seq,
                    out.language,
                    out.lines.len(),
                    out.text.chars().count()
                ),
                Err(err) => log_warn!("ocr job failed seq={} err={}", seq, err),
            }
            let boxed = Box::new(OcrDoneMsg { seq, result: res });
            let ptr = Box::into_raw(boxed);
            unsafe {
                if PostMessageW(
                    Some(HWND(hwnd_raw as *mut _)),
                    WM_APP_OCR_DONE,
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

fn layout_children() {
    let layout = OCR_WIN.with(|slot| {
        let mut guard = slot.borrow_mut();
        let s = guard.as_mut()?;
        let w = s.size.0 as f32;
        let h = s.size.1 as f32;
        let sc = s.scale;
        let top_h = 56.0 * sc;
        let pad = 16.0 * sc;
        let gap = 14.0 * sc;
        let inner_h = (h - top_h - pad * 2.0).max(80.0);
        let left_w = ((w - pad * 2.0 - gap) * 0.52).max(160.0);
        let right_x = pad + left_w + gap;
        let right_w = (w - right_x - pad).max(160.0);

        // Keep the painted preview card geometry in sync with the native text
        // editor. Without this, the right card starts at x=gap/y=0 while the
        // editor is positioned in the right half, producing the broken layout.
        s.img_panel_rect = FRect::new(pad, top_h + pad, left_w, inner_h);

        let edit_hdr = 34.0 * sc;
        let ex = (right_x + 12.0 * sc) as i32;
        let ey = (top_h + pad + edit_hdr + 6.0 * sc) as i32;
        let ew = (right_w - 24.0 * sc).max(60.0) as i32;
        let eh = (inner_h - edit_hdr - 18.0 * sc).max(60.0) as i32;
        Some((s.edit_hwnd, ex, ey, ew, eh))
    });
    if let Some((edit_hwnd, ex, ey, ew, eh)) = layout {
        unsafe {
            let _ = SetWindowPos(
                edit_hwnd,
                None,
                ex,
                ey,
                ew,
                eh,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
            );
        }
    }
}

fn paint_ocr(s: &mut OcrState) {
    let (w, h) = s.size;
    if s.d2d.ensure_rt(s.hwnd, w, h).is_err() {
        return;
    }
    if s.image_bmp.is_none() {
        s.image_bmp = s.d2d.create_bitmap(&s.image).ok();
    }
    let Some(rt_hwnd) = s.d2d.rt.as_ref() else {
        return;
    };
    let rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget = rt_hwnd;
    let p = s.palette;
    let sc = s.scale;
    let top_h = 56.0 * sc;
    let pad = 16.0 * sc;
    let gap = 14.0 * sc;

    unsafe { rt.BeginDraw() };
    fill_rect(rt, FRect::new(0.0, 0.0, w as f32, h as f32), p.bg_layout);

    // Top bar surface
    fill_rect(rt, FRect::new(0.0, 0.0, w as f32, top_h), p.bg_container);
    draw_line(rt, 0.0, top_h, w as f32, top_h, p.border_secondary, 1.0);

    // Status pill left side
    let dot_col = if s.loading { p.warning } else { p.success };
    fill_circle(rt, pad + 6.0 * sc, top_h * 0.5, 4.5 * sc, dot_col);
    let shown_status = if let Some((ref msg, t)) = s.copied_tip {
        if t.elapsed().as_secs_f32() < 1.8 {
            msg.as_str()
        } else {
            s.status_text.as_str()
        }
    } else {
        s.status_text.as_str()
    };
    draw_text(
        &s.d2d,
        rt,
        shown_status,
        FRect::new(pad + 18.0 * sc, 0.0, 280.0 * sc, top_h),
        12.5 * sc,
        FontWeight::Medium,
        p.text_secondary,
        Align::Left,
        false,
    );

    // Right toolbar buttons
    s.btn_rects.clear();
    let bh = 32.0 * sc;
    let by = (top_h - bh) * 0.5;
    let mut rx = w as f32 - pad;

    let copy_r = FRect::new(rx - 94.0 * sc, by, 94.0 * sc, bh);
    draw_button(
        &s.d2d,
        rt,
        &p,
        copy_r,
        "复制全部",
        Some(VecIcon::Copy),
        BtnKind::Primary,
        s.hovered_btn == Some(OcrBtn::CopyAll),
        sc,
    );
    s.btn_rects.push((OcrBtn::CopyAll, copy_r));
    rx = copy_r.x - 8.0 * sc;

    let tr_r = FRect::new(rx - 76.0 * sc, by, 76.0 * sc, bh);
    draw_button(
        &s.d2d,
        rt,
        &p,
        tr_r,
        "翻译",
        Some(VecIcon::Translate),
        BtnKind::Default,
        s.hovered_btn == Some(OcrBtn::Translate),
        sc,
    );
    s.btn_rects.push((OcrBtn::Translate, tr_r));
    rx = tr_r.x - 8.0 * sc;

    let re_r = FRect::new(rx - 90.0 * sc, by, 90.0 * sc, bh);
    draw_button(
        &s.d2d,
        rt,
        &p,
        re_r,
        "重新识别",
        Some(VecIcon::Refresh),
        BtnKind::Default,
        s.hovered_btn == Some(OcrBtn::Retry),
        sc,
    );
    s.btn_rects.push((OcrBtn::Retry, re_r));
    rx = re_r.x - 8.0 * sc;

    let lang_label = if s.selected_lang == "auto" {
        "自动"
    } else if s.selected_lang.to_ascii_lowercase().starts_with("zh") {
        "简体中文"
    } else if s.selected_lang.to_ascii_lowercase().starts_with("en") {
        "English"
    } else {
        s.selected_lang.as_str()
    };
    let lang_w = (s
        .d2d
        .measure_text_width(lang_label, 12.5 * sc, FontWeight::Medium)
        + 34.0 * sc)
        .max(106.0 * sc);
    let lang_r = FRect::new(rx - lang_w, by, lang_w, bh);
    draw_button(
        &s.d2d,
        rt,
        &p,
        lang_r,
        lang_label,
        Some(VecIcon::ChevronDown),
        BtnKind::Default,
        s.hovered_btn == Some(OcrBtn::LangSelect),
        sc,
    );
    s.btn_rects.push((OcrBtn::LangSelect, lang_r));

    // Left image preview card with interactive OCR line bounding boxes
    let left_card = s.img_panel_rect;
    fill_round_rect(rt, left_card, p.radius_lg * sc, p.bg_container);
    stroke_round_rect(rt, left_card, p.radius_lg * sc, p.border_secondary, 1.0);
    let inner = left_card.inset(10.0 * sc);
    if let Some(bmp) = &s.image_bmp {
        let iw = s.image.width as f32;
        let ih = s.image.height as f32;
        let fit_w = inner.w / iw.max(1.0);
        let fit_h = inner.h / ih.max(1.0);
        // For tall long screenshots, fit to width and let user scroll vertically.
        let use_scroll = ih > iw * 1.9 && fit_w > fit_h;
        let scale_img = if use_scroll { fit_w } else { fit_w.min(fit_h) };
        s.img_scale = scale_img;
        let dw = iw * scale_img;
        let dh = ih * scale_img;
        if use_scroll {
            let max_scroll = (dh - inner.h).max(0.0);
            s.img_scroll_y = s.img_scroll_y.clamp(0.0, max_scroll);
            let src_h = (inner.h / scale_img).min(ih);
            let src_y = s.img_scroll_y / scale_img;
            let dst = FRect::new(inner.x, inner.y, dw, inner.h);
            draw_bitmap(rt, bmp, dst, Some(FRect::new(0.0, src_y, iw, src_h)), false);
            s.img_draw_rect = FRect::new(inner.x, inner.y - s.img_scroll_y, dw, dh);
            for (idx, line) in s.lines.iter().enumerate() {
                let lx = s.img_draw_rect.x + line.rect.x * scale_img;
                let ly = s.img_draw_rect.y + line.rect.y * scale_img;
                let lw = line.rect.w * scale_img;
                let lh = line.rect.h * scale_img;
                if ly + lh < inner.y || ly > inner.y + inner.h {
                    continue;
                }
                let lr = FRect::new(
                    lx,
                    ly.max(inner.y),
                    lw,
                    lh.min(inner.y + inner.h - ly.max(inner.y)),
                );
                let hov = s.hovered_line == Some(idx);
                fill_rect(rt, lr, p.primary.with_alpha(if hov { 72 } else { 22 }));
                stroke_rect(
                    rt,
                    lr,
                    p.primary.with_alpha(if hov { 230 } else { 110 }),
                    if hov { 1.5 } else { 1.0 },
                );
            }
        } else {
            s.img_scroll_y = 0.0;
            let dx = inner.x + (inner.w - dw) * 0.5;
            let dy = inner.y + (inner.h - dh) * 0.5;
            let dst = FRect::new(dx, dy, dw, dh);
            draw_bitmap(rt, bmp, dst, None, false);
            s.img_draw_rect = dst;
            for (idx, line) in s.lines.iter().enumerate() {
                let lr = FRect::new(
                    dx + line.rect.x * scale_img,
                    dy + line.rect.y * scale_img,
                    line.rect.w * scale_img,
                    line.rect.h * scale_img,
                );
                let hov = s.hovered_line == Some(idx);
                fill_rect(rt, lr, p.primary.with_alpha(if hov { 72 } else { 24 }));
                stroke_rect(
                    rt,
                    lr,
                    p.primary.with_alpha(if hov { 230 } else { 115 }),
                    if hov { 1.5 } else { 1.0 },
                );
            }
        }
    }

    // Right text card container around native EDIT control
    let right_x = left_card.x + left_card.w + gap;
    let right_w = (w as f32 - right_x - pad).max(160.0);
    let right_card = FRect::new(right_x, left_card.y, right_w, left_card.h);
    fill_round_rect(rt, right_card, p.radius_lg * sc, p.bg_container);
    stroke_round_rect(rt, right_card, p.radius_lg * sc, p.border_secondary, 1.0);
    draw_text(
        &s.d2d,
        rt,
        "识别结果",
        FRect::new(
            right_x + 14.0 * sc,
            right_card.y + 4.0 * sc,
            right_w - 28.0 * sc,
            28.0 * sc,
        ),
        11.5 * sc,
        FontWeight::Medium,
        p.text_muted,
        Align::Left,
        false,
    );
    draw_line(
        rt,
        right_x,
        right_card.y + 34.0 * sc,
        right_x + right_w,
        right_card.y + 34.0 * sc,
        p.border_secondary,
        1.0,
    );

    let _ = unsafe { rt.EndDraw(None, None) };
}

fn handle_btn(btn: OcrBtn) {
    match btn {
        OcrBtn::CopyAll => {
            let info = OCR_WIN.with(|slot| slot.borrow().as_ref().map(|s| (s.hwnd, s.edit_hwnd)));
            if let Some((hwnd, edit_hwnd)) = info {
                let txt = crate::win_util::read_window_text(edit_hwnd);
                let _ = copy_text_to_clipboard(&txt);
                OCR_WIN.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        s.copied_tip =
                            Some(("已复制全部文本".to_string(), std::time::Instant::now()));
                    }
                });
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
        }
        OcrBtn::Translate => {
            let edit_hwnd = OCR_WIN.with(|slot| slot.borrow().as_ref().map(|s| s.edit_hwnd));
            if let Some(edit_hwnd) = edit_hwnd {
                let txt = crate::win_util::read_window_text(edit_hwnd);
                post_event(AppEvent::OpenTranslateText(txt));
            }
        }
        OcrBtn::Retry => trigger_ocr(),
        OcrBtn::LangSelect => {
            let menu_info = OCR_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                let r = s
                    .btn_rects
                    .iter()
                    .find(|(b, _)| *b == OcrBtn::LangSelect)?
                    .1;
                Some((s.hwnd, s.langs.clone(), r))
            });
            if let Some((hwnd, langs, r)) = menu_info {
                unsafe {
                    if let Ok(menu) = CreatePopupMenu() {
                        let _ = AppendMenuW(menu, MF_STRING, 1, w!("自动（中文优先）"));
                        for (i, l) in langs.iter().enumerate() {
                            let label = format!("{} ({})", l.display_name, l.tag);
                            let wlabel = crate::win_util::wide_null(&label);
                            let _ = AppendMenuW(
                                menu,
                                MF_STRING,
                                i + 2,
                                windows::core::PCWSTR(wlabel.as_ptr()),
                            );
                        }
                        let mut pt = windows::Win32::Foundation::POINT {
                            x: r.x as i32,
                            y: (r.y + r.h + 4.0) as i32,
                        };
                        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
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
                        if cmd == 1 {
                            OCR_WIN.with(|slot| {
                                if let Some(s) = slot.borrow_mut().as_mut() {
                                    s.selected_lang = "auto".to_string();
                                }
                            });
                            trigger_ocr();
                        } else if cmd >= 2 {
                            let idx = (cmd - 2) as usize;
                            if let Some(l) = langs.get(idx) {
                                OCR_WIN.with(|slot| {
                                    if let Some(s) = slot.borrow_mut().as_mut() {
                                        s.selected_lang = l.tag.clone();
                                    }
                                });
                                trigger_ocr();
                            }
                        }
                    }
                }
            }
        }
    }
}

extern "system" fn ocr_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_GETMINMAXINFO => {
            let sc = dpi_scale_for_window(hwnd);
            let mmi = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            mmi.ptMinTrackSize.x = (700.0 * sc) as i32;
            mmi.ptMinTrackSize.y = (460.0 * sc) as i32;
            LRESULT(0)
        }
        WM_SIZE => {
            let nw = (lparam.0 & 0xFFFF) as u32;
            let nh = ((lparam.0 >> 16) & 0xFFFF) as u32;
            OCR_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    s.size = (nw.max(1), nh.max(1));
                }
            });
            layout_children();
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            let res = OCR_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                unsafe {
                    SetTextColor(hdc, COLORREF(s.palette.text.to_colorref()));
                    SetBkColor(hdc, COLORREF(s.palette.bg_container.to_colorref()));
                }
                Some(s.edit_bg_brush.0 as isize)
            });
            if let Some(b) = res {
                LRESULT(b)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_APP_OCR_DONE => {
            let msg_box = unsafe { Box::from_raw(lparam.0 as *mut OcrDoneMsg) };
            let OcrDoneMsg {
                seq: msg_seq,
                result: msg_result,
            } = *msg_box;
            let applied = OCR_WIN.with(|slot| {
                let mut guard = slot.borrow_mut();
                let s = guard.as_mut()?;
                if msg_seq != s.seq {
                    return None;
                }
                s.loading = false;
                match msg_result {
                    Ok(out) => {
                        let chars = out.text.chars().count();
                        let lines_cnt = out.lines.len();
                        s.status_text = if lines_cnt == 0 {
                            "未检测到文字".to_string()
                        } else {
                            format!("{lines_cnt} 行，{chars} 字（{}）", out.language)
                        };
                        s.lines = out.lines;
                        Some((s.edit_hwnd, Some(out.text.replace('\n', "\r\n"))))
                    }
                    Err(err) => {
                        s.status_text = err;
                        Some((s.edit_hwnd, None))
                    }
                }
            });
            if let Some((edit_hwnd, text_opt)) = applied {
                if let Some(text) = text_opt {
                    set_window_text(edit_hwnd, &text);
                }
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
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
            let on_hit = OCR_WIN.with(|slot| {
                let g = slot.borrow();
                let Some(s) = g.as_ref() else {
                    return false;
                };
                let fx = pt.x as f32;
                let fy = pt.y as f32;
                let on_btn = s.btn_rects.iter().any(|(_, r)| r.contains(fx, fy));
                let on_line = s.img_panel_rect.contains(fx, fy)
                    && s.img_scale > 0.0
                    && s.lines.iter().any(|line| {
                        FRect::new(
                            s.img_draw_rect.x + line.rect.x * s.img_scale,
                            s.img_draw_rect.y + line.rect.y * s.img_scale,
                            line.rect.w * s.img_scale,
                            line.rect.h * s.img_scale,
                        )
                        .contains(fx, fy)
                    });
                on_btn || on_line
            });
            set_system_cursor(if on_hit {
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
            let on_hit = OCR_WIN.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(s) = guard.as_mut() else {
                    return false;
                };
                let mut hbtn = None;
                for (b, r) in &s.btn_rects {
                    if r.contains(x, y) {
                        hbtn = Some(*b);
                        break;
                    }
                }
                let mut hline = None;
                if s.img_panel_rect.contains(x, y) && s.img_scale > 0.0 {
                    for (idx, line) in s.lines.iter().enumerate() {
                        let lr = FRect::new(
                            s.img_draw_rect.x + line.rect.x * s.img_scale,
                            s.img_draw_rect.y + line.rect.y * s.img_scale,
                            line.rect.w * s.img_scale,
                            line.rect.h * s.img_scale,
                        );
                        if lr.contains(x, y) {
                            hline = Some(idx);
                            break;
                        }
                    }
                }
                if hbtn != s.hovered_btn || hline != s.hovered_line {
                    s.hovered_btn = hbtn;
                    s.hovered_line = hline;
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                hbtn.is_some() || hline.is_some()
            });
            set_system_cursor(if on_hit {
                CursorKind::Hand
            } else {
                CursorKind::Arrow
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            OCR_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    if s.hovered_btn.is_some() || s.hovered_line.is_some() {
                        s.hovered_btn = None;
                        s.hovered_line = None;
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
            let btn_hit = OCR_WIN.with(|slot| {
                let g = slot.borrow();
                let s = g.as_ref()?;
                for (b, r) in &s.btn_rects {
                    if r.contains(x, y) {
                        return Some(*b);
                    }
                }
                None
            });
            if let Some(b) = btn_hit {
                handle_btn(b);
            } else {
                let copied = OCR_WIN.with(|slot| {
                    let guard = slot.borrow();
                    let s = guard.as_ref()?;
                    let idx = s.hovered_line?;
                    let line = s.lines.get(idx)?;
                    Some((s.hwnd, line.text.clone()))
                });
                if let Some((win_hwnd, text)) = copied {
                    let _ = copy_text_to_clipboard(&text);
                    OCR_WIN.with(|slot| {
                        if let Some(s) = slot.borrow_mut().as_mut() {
                            s.copied_tip = Some((
                                format!("已复制：{}", truncate_chars(&text, 16)),
                                std::time::Instant::now(),
                            ));
                        }
                    });
                    unsafe {
                        let _ = InvalidateRect(Some(win_hwnd), None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
            OCR_WIN.with(|slot| {
                if let Some(s) = slot.borrow_mut().as_mut() {
                    s.img_scroll_y = (s.img_scroll_y - delta * 0.65).max(0.0);
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            });
            LRESULT(0)
        }
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                OCR_WIN.with(|slot| {
                    if let Some(s) = slot.borrow_mut().as_mut() {
                        paint_ocr(s);
                    }
                });
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close_ocr_window();
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i >= max {
            out.push('…');
            break;
        }
        out.push(c);
    }
    out
}
