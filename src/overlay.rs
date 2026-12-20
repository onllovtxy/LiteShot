use crate::config::AppConfig;
use crate::d2d::{
    draw_bitmap, draw_button, draw_line, draw_shadow_card, draw_text, fill_circle, fill_rect,
    fill_round_rect, stroke_ellipse, stroke_rect, stroke_round_rect, Align, BtnKind, D2dCtx, FRect,
    FontWeight,
};
use crate::events::{post_event, AppEvent, CaptureMode};
use crate::icon::VecIcon;
use crate::image_buf::{capture_virtual_screen, copy_text_to_clipboard, ImageBuf, ScreenRect};
use crate::theme::{Palette, Rgba};
use crate::win_util::{
    collect_window_rects, cursor_screen_pos, dpi_scale_for_window, external_foreground_window,
    register_window_class,
};
use std::cell::RefCell;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_ESCAPE, VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, LoadCursorW, SetCursor, SetForegroundWindow,
    SetWindowPos, ShowWindow, HTCLIENT, HWND_TOPMOST, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_SIZENESW,
    IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, SWP_SHOWWINDOW, SW_SHOW, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    WM_RBUTTONUP, WM_SETCURSOR, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarAction {
    DrawRect,
    DrawEllipse,
    Undo,
    Scroll,
    Ocr,
    Translate,
    Save,
    Cancel,
    Copy,
    PickColor(usize),
    PickWidth(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawTool {
    None,
    Rect,
    Ellipse,
}

#[derive(Debug, Clone, Copy)]
struct Annotation {
    kind: DrawTool,
    rect: ScreenRect, // overlay-local coords
    color: Rgba,
    width: f32,
}

const ANNOT_COLORS: [Rgba; 5] = [
    Rgba::hex(0xFF4D4F), // Red (default)
    Rgba::hex(0x1677FF), // Blue
    Rgba::hex(0x52C41A), // Green
    Rgba::hex(0xFAAD14), // Amber
    Rgba::hex(0x9254DE), // Purple
];

const ANNOT_WIDTHS: [f32; 3] = [2.5, 4.0, 6.0];

fn translate_annotations(annotations: &mut [Annotation], dx: i32, dy: i32) {
    if dx == 0 && dy == 0 {
        return;
    }
    for ann in annotations {
        ann.rect.x += dx;
        ann.rect.y += dy;
    }
}

fn reset_annotation_state(draw_tool: &mut DrawTool, annotations: &mut Vec<Annotation>) {
    *draw_tool = DrawTool::None;
    annotations.clear();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragKind {
    None,
    Creating {
        start_x: i32,
        start_y: i32,
    },
    Moving {
        start_x: i32,
        start_y: i32,
        orig: ScreenRect,
    },
    Resizing {
        handle: usize,
        start_x: i32,
        start_y: i32,
        orig: ScreenRect,
    },
    Annotating {
        kind: DrawTool,
        start_x: i32,
        start_y: i32,
        cur_x: i32,
        cur_y: i32,
    },
}

struct OverlayState {
    hwnd: HWND,
    previous_foreground: Option<HWND>,
    mode: CaptureMode,
    cfg: AppConfig,
    palette: Palette,
    scale: f32,
    vrect: ScreenRect,
    screen_img: ImageBuf,
    screen_bmp: Option<ID2D1Bitmap>,
    d2d: D2dCtx,
    window_rects: Vec<ScreenRect>,
    hover_win: Option<ScreenRect>,
    selection: Option<ScreenRect>, // local coords relative to vrect (0..w, 0..h)
    drag: DragKind,
    draw_tool: DrawTool,
    color_idx: usize,
    width_idx: usize,
    annotations: Vec<Annotation>,
    cursor_x: i32,
    cursor_y: i32,
    hovered_btn: Option<ToolbarAction>,
    toolbar_rect: FRect,
    btn_rects: Vec<(ToolbarAction, FRect)>,
    copied_hex_tip: Option<(String, std::time::Instant)>,
}

thread_local! {
    static OVERLAY: RefCell<Option<OverlayState>> = const { RefCell::new(None) };
    static OVERLAY_CLASS_INIT: RefCell<bool> = const { RefCell::new(false) };
}

pub fn start_overlay(cfg: AppConfig, mode: CaptureMode) -> Result<(), String> {
    // Remember which app the user came from so closing the overlay hands input focus back.
    let previous_foreground = external_foreground_window();
    // Capture desktop before creating overlay window so overlay never appears in shot.
    let (screen_img, vrect) = capture_virtual_screen()?;
    let window_rects = collect_window_rects(vrect);
    let palette = Palette::from_config(cfg.theme, cfg.accent);

    OVERLAY_CLASS_INIT.with(|init| {
        if !*init.borrow() {
            register_window_class(w!("LiteShotOverlay"), Some(overlay_wnd_proc), IDC_CROSS);
            *init.borrow_mut() = true;
        }
    });

    // Close existing overlay if still open.
    close_overlay();

    let (cx, cy) = cursor_screen_pos();
    let lx = (cx - vrect.x).clamp(0, vrect.w - 1);
    let ly = (cy - vrect.y).clamp(0, vrect.h - 1);

    let d2d = D2dCtx::new().map_err(|e| format!("初始化 Direct2D 失败: {e}"))?;
    let hwnd = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("LiteShotOverlay"),
            w!("LiteShot Overlay"),
            WS_POPUP,
            vrect.x,
            vrect.y,
            vrect.w,
            vrect.h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("创建截图遮罩窗口失败: {e}"))?
    };

    let scale = dpi_scale_for_window(hwnd);
    let hover_win = find_window_at(&window_rects, vrect, lx, ly);

    OVERLAY.with(|slot| {
        *slot.borrow_mut() = Some(OverlayState {
            hwnd,
            previous_foreground,
            mode,
            cfg,
            palette,
            scale,
            vrect,
            screen_img,
            screen_bmp: None,
            d2d,
            window_rects,
            hover_win,
            selection: None,
            drag: DragKind::None,
            draw_tool: DrawTool::None,
            color_idx: 0,
            width_idx: 0,
            annotations: Vec::new(),
            cursor_x: lx,
            cursor_y: ly,
            hovered_btn: None,
            toolbar_rect: FRect::new(0.0, 0.0, 0.0, 0.0),
            btn_rects: Vec::new(),
            copied_hex_tip: None,
        });
    });

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            vrect.x,
            vrect.y,
            vrect.w,
            vrect.h,
            SWP_SHOWWINDOW,
        );
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    Ok(())
}

pub fn close_overlay() {
    let state = OVERLAY.with(|slot| slot.borrow_mut().take());
    if let Some(st) = state {
        unsafe {
            // The overlay class cursor is a crosshair. Restore the default arrow explicitly so
            // it does not linger after the overlay window is destroyed.
            set_cursor_resource(IDC_ARROW);
            // Our overlay is still foreground here, so Windows permits handing activation back
            // to the app the user was using before the capture started.
            if let Some(prev) = st.previous_foreground {
                let _ = SetForegroundWindow(prev);
            }
            let _ = DestroyWindow(st.hwnd);
            set_cursor_resource(IDC_ARROW);
        }
    }
}

fn find_window_at(rects: &[ScreenRect], vrect: ScreenRect, lx: i32, ly: i32) -> Option<ScreenRect> {
    let sx = lx + vrect.x;
    let sy = ly + vrect.y;
    for r in rects {
        if sx >= r.x && sx < r.right() && sy >= r.y && sy < r.bottom() {
            return Some(ScreenRect {
                x: r.x - vrect.x,
                y: r.y - vrect.y,
                w: r.w,
                h: r.h,
            });
        }
    }
    None
}

fn handle_points(r: ScreenRect) -> [(i32, i32); 8] {
    let mx = r.x + r.w / 2;
    let my = r.y + r.h / 2;
    [
        (r.x, r.y),
        (mx, r.y),
        (r.right(), r.y),
        (r.right(), my),
        (r.right(), r.bottom()),
        (mx, r.bottom()),
        (r.x, r.bottom()),
        (r.x, my),
    ]
}

fn hit_test_handle(r: ScreenRect, x: i32, y: i32) -> Option<usize> {
    let pts = handle_points(r);
    for (i, (hx, hy)) in pts.iter().enumerate() {
        if (x - hx).abs() <= 7 && (y - hy).abs() <= 7 {
            return Some(i);
        }
    }
    None
}

fn resize_cursor(handle: usize) -> PCWSTR {
    match handle {
        0 | 4 => IDC_SIZENWSE,
        2 | 6 => IDC_SIZENESW,
        1 | 5 => IDC_SIZENS,
        3 | 7 => IDC_SIZEWE,
        _ => IDC_ARROW,
    }
}

fn overlay_cursor_resource(st: &OverlayState, x: i32, y: i32) -> PCWSTR {
    match st.drag {
        DragKind::Creating { .. } | DragKind::Annotating { .. } => return IDC_CROSS,
        DragKind::Moving { .. } => return IDC_ARROW,
        DragKind::Resizing { handle, .. } => return resize_cursor(handle),
        DragKind::None => {}
    }
    if st
        .btn_rects
        .iter()
        .any(|(_, r)| r.contains(x as f32, y as f32))
    {
        return IDC_HAND;
    }
    if let Some(sel) = st.selection {
        if let Some(handle) = hit_test_handle(sel, x, y) {
            return resize_cursor(handle);
        }
        if x >= sel.x && x < sel.right() && y >= sel.y && y < sel.bottom() {
            return if st.draw_tool == DrawTool::None {
                IDC_ARROW
            } else {
                IDC_CROSS
            };
        }
    }
    IDC_CROSS
}

fn set_cursor_resource(resource: PCWSTR) {
    unsafe {
        if let Ok(handle) = LoadCursorW(None, resource) {
            let _ = SetCursor(Some(handle));
        }
    }
}

fn apply_resize(
    orig: ScreenRect,
    handle: usize,
    dx: i32,
    dy: i32,
    bounds: ScreenRect,
) -> ScreenRect {
    let mut l = orig.x;
    let mut t = orig.y;
    let mut r = orig.right();
    let mut b = orig.bottom();
    match handle {
        0 => {
            l += dx;
            t += dy;
        }
        1 => {
            t += dy;
        }
        2 => {
            r += dx;
            t += dy;
        }
        3 => {
            r += dx;
        }
        4 => {
            r += dx;
            b += dy;
        }
        5 => {
            b += dy;
        }
        6 => {
            l += dx;
            b += dy;
        }
        7 => {
            l += dx;
        }
        _ => {}
    }
    ScreenRect::from_points(l, t, r, b).clamp_to(bounds)
}

fn compute_toolbar_layout(
    sel: ScreenRect,
    vrect: ScreenRect,
    scale: f32,
    has_undo: bool,
) -> (FRect, Vec<(ToolbarAction, FRect)>) {
    let btn_h = 30.0 * scale;
    let pad_x = 8.0 * scale;
    let pad_y = 6.0 * scale;
    let gap = 4.0 * scale;
    let div_w = 10.0 * scale;

    let mut draw_items: Vec<(ToolbarAction, f32)> = vec![
        (ToolbarAction::DrawRect, 32.0 * scale),
        (ToolbarAction::DrawEllipse, 32.0 * scale),
    ];
    if has_undo {
        draw_items.push((ToolbarAction::Undo, 32.0 * scale));
    }
    let items: &[(ToolbarAction, f32)] = &[
        (ToolbarAction::Scroll, 72.0 * scale),
        (ToolbarAction::Ocr, 78.0 * scale),
        (ToolbarAction::Translate, 62.0 * scale),
    ];
    let actions: &[(ToolbarAction, f32)] = &[
        (ToolbarAction::Save, 32.0 * scale),
        (ToolbarAction::Cancel, 32.0 * scale),
        (ToolbarAction::Copy, 66.0 * scale),
    ];

    let total_w = pad_x * 2.0
        + draw_items.iter().map(|i| i.1).sum::<f32>()
        + gap * (draw_items.len() as f32 - 1.0)
        + div_w
        + items.iter().map(|i| i.1).sum::<f32>()
        + gap * (items.len() as f32 - 1.0)
        + div_w
        + actions.iter().map(|i| i.1).sum::<f32>()
        + gap * (actions.len() as f32 - 1.0);
    let total_h = btn_h + pad_y * 2.0;

    let margin = 8.0 * scale;
    let mut x = (sel.right() as f32 - total_w).max(margin);
    if x + total_w > vrect.w as f32 - margin {
        x = (vrect.w as f32 - total_w - margin).max(margin);
    }
    let mut y = sel.bottom() as f32 + 10.0 * scale;
    if y + total_h > vrect.h as f32 - margin {
        let above = sel.y as f32 - total_h - 10.0 * scale;
        y = if above >= margin {
            above
        } else {
            (sel.bottom() as f32 - total_h - 10.0 * scale).max(margin)
        };
    }

    let bar = FRect::new(x, y, total_w, total_h);
    let mut btns = Vec::with_capacity(draw_items.len() + items.len() + actions.len());
    let mut cx = x + pad_x;
    let cy = y + pad_y;
    for (act, w) in &draw_items {
        btns.push((*act, FRect::new(cx, cy, *w, btn_h)));
        cx += *w + gap;
    }
    cx += div_w - gap;
    for (act, w) in items {
        btns.push((*act, FRect::new(cx, cy, *w, btn_h)));
        cx += *w + gap;
    }
    cx += div_w - gap;
    for (act, w) in actions {
        btns.push((*act, FRect::new(cx, cy, *w, btn_h)));
        cx += *w + gap;
    }
    (bar, btns)
}

fn dispatch_action(action: ToolbarAction) {
    // Handle annotation tool / style toggles without closing the overlay.
    match action {
        ToolbarAction::DrawRect => {
            OVERLAY.with(|slot| {
                if let Some(st) = slot.borrow_mut().as_mut() {
                    st.draw_tool = if st.draw_tool == DrawTool::Rect {
                        DrawTool::None
                    } else {
                        DrawTool::Rect
                    };
                    unsafe {
                        let _ = InvalidateRect(Some(st.hwnd), None, false);
                    }
                }
            });
            return;
        }
        ToolbarAction::DrawEllipse => {
            OVERLAY.with(|slot| {
                if let Some(st) = slot.borrow_mut().as_mut() {
                    st.draw_tool = if st.draw_tool == DrawTool::Ellipse {
                        DrawTool::None
                    } else {
                        DrawTool::Ellipse
                    };
                    unsafe {
                        let _ = InvalidateRect(Some(st.hwnd), None, false);
                    }
                }
            });
            return;
        }
        ToolbarAction::Undo => {
            OVERLAY.with(|slot| {
                if let Some(st) = slot.borrow_mut().as_mut() {
                    st.annotations.pop();
                    unsafe {
                        let _ = InvalidateRect(Some(st.hwnd), None, false);
                    }
                }
            });
            return;
        }
        ToolbarAction::PickColor(idx) => {
            OVERLAY.with(|slot| {
                if let Some(st) = slot.borrow_mut().as_mut() {
                    st.color_idx = idx.min(ANNOT_COLORS.len() - 1);
                    unsafe {
                        let _ = InvalidateRect(Some(st.hwnd), None, false);
                    }
                }
            });
            return;
        }
        ToolbarAction::PickWidth(idx) => {
            OVERLAY.with(|slot| {
                if let Some(st) = slot.borrow_mut().as_mut() {
                    st.width_idx = idx.min(ANNOT_WIDTHS.len() - 1);
                    unsafe {
                        let _ = InvalidateRect(Some(st.hwnd), None, false);
                    }
                }
            });
            return;
        }
        _ => {}
    }

    let payload = OVERLAY.with(|slot| {
        let guard = slot.borrow();
        let st = guard.as_ref()?;
        if action == ToolbarAction::Cancel {
            return Some((
                ToolbarAction::Cancel,
                None,
                ScreenRect {
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                },
                st.mode,
            ));
        }
        let sel = st.selection?;
        if sel.w < 4 || sel.h < 4 {
            return None;
        }
        let mut cropped =
            st.screen_img
                .crop(sel.x as u32, sel.y as u32, sel.w as u32, sel.h as u32);
        // Bake annotations onto Copy/Save only; OCR, Translate, and scrolling capture use clean source pixels.
        if matches!(action, ToolbarAction::Copy | ToolbarAction::Save) && !st.annotations.is_empty()
        {
            bake_annotations(&mut cropped, sel, &st.annotations);
        }
        let global_rect = ScreenRect {
            x: st.vrect.x + sel.x,
            y: st.vrect.y + sel.y,
            w: sel.w,
            h: sel.h,
        };
        Some((action, Some(cropped), global_rect, st.mode))
    });

    let Some((act, img_opt, rect, _mode)) = payload else {
        return;
    };
    close_overlay();
    post_event(AppEvent::OverlayClosed);

    match (act, img_opt) {
        (ToolbarAction::Cancel, _) => {}
        (ToolbarAction::Copy, Some(img)) => post_event(AppEvent::CopyImage(img)),
        (ToolbarAction::Save, Some(img)) => post_event(AppEvent::SaveImage(img)),
        (ToolbarAction::Ocr, Some(img)) => post_event(AppEvent::OpenOcr(img)),
        (ToolbarAction::Translate, Some(img)) => post_event(AppEvent::OpenTranslateFromImage(img)),
        (ToolbarAction::Scroll, Some(img)) => post_event(AppEvent::RegionCaptured {
            mode: CaptureMode::Scroll,
            image: img,
            rect,
        }),
        _ => {}
    }
}

fn dispatch_record_selection() {
    let rect = OVERLAY.with(|slot| {
        let guard = slot.borrow();
        let st = guard.as_ref()?;
        let sel = st.selection?;
        Some(ScreenRect {
            x: st.vrect.x + sel.x,
            y: st.vrect.y + sel.y,
            w: sel.w,
            h: sel.h,
        })
    });
    let Some(rect) = rect else {
        return;
    };
    close_overlay();
    post_event(AppEvent::OverlayClosed);
    post_event(AppEvent::StartRecording(rect));
}

fn maybe_auto_dispatch_direct_mode() -> bool {
    let mode_and_sel = OVERLAY.with(|slot| {
        let guard = slot.borrow();
        let st = guard.as_ref()?;
        let sel = st.selection?;
        if sel.w >= 12 && sel.h >= 12 && st.mode != CaptureMode::Normal {
            Some(st.mode)
        } else {
            None
        }
    });
    if let Some(mode) = mode_and_sel {
        match mode {
            CaptureMode::Scroll => dispatch_action(ToolbarAction::Scroll),
            CaptureMode::Ocr => dispatch_action(ToolbarAction::Ocr),
            CaptureMode::Translate => dispatch_action(ToolbarAction::Translate),
            CaptureMode::Record => dispatch_record_selection(),
            CaptureMode::Normal => return false,
        }
        return true;
    }
    false
}

fn draw_annotation(
    rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    kind: DrawTool,
    rect: ScreenRect,
    color: Rgba,
    width: f32,
) {
    let ar = FRect::new(rect.x as f32, rect.y as f32, rect.w as f32, rect.h as f32);
    match kind {
        DrawTool::Rect => stroke_rect(rt, ar, color, width),
        DrawTool::Ellipse => stroke_ellipse(
            rt,
            ar.x + ar.w * 0.5,
            ar.y + ar.h * 0.5,
            ar.w * 0.5,
            ar.h * 0.5,
            color,
            width,
        ),
        DrawTool::None => {}
    }
}

fn paint_overlay(st: &mut OverlayState) {
    let w = st.vrect.w.max(1) as u32;
    let h = st.vrect.h.max(1) as u32;
    if st.d2d.ensure_rt(st.hwnd, w, h).is_err() {
        return;
    }
    if st.screen_bmp.is_none() {
        st.screen_bmp = st.d2d.create_bitmap(&st.screen_img).ok();
    }
    let Some(rt_hwnd) = st.d2d.rt.as_ref() else {
        return;
    };
    let rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget = rt_hwnd;
    let p = st.palette;
    let s = st.scale;

    unsafe { rt.BeginDraw() };

    if let Some(bmp) = &st.screen_bmp {
        draw_bitmap(
            rt,
            bmp,
            FRect::new(0.0, 0.0, w as f32, h as f32),
            None,
            true,
        );
    }

    let active_rect = st.selection.or(st.hover_win);

    // Draw dimmed mask outside active selection (4 crisp rectangles, zero clipping cost).
    if let Some(sel) = active_rect {
        let l = sel.x as f32;
        let t = sel.y as f32;
        let r = sel.right() as f32;
        let b = sel.bottom() as f32;
        fill_rect(rt, FRect::new(0.0, 0.0, w as f32, t), p.overlay_mask);
        fill_rect(
            rt,
            FRect::new(0.0, b, w as f32, h as f32 - b),
            p.overlay_mask,
        );
        fill_rect(rt, FRect::new(0.0, t, l, b - t), p.overlay_mask);
        fill_rect(rt, FRect::new(r, t, w as f32 - r, b - t), p.overlay_mask);

        // Draw committed and in-progress annotations clipped to the committed selection.
        if st.selection.is_some() {
            let clip = FRect::new(l, t, sel.w as f32, sel.h as f32).to_d2d();
            unsafe {
                rt.PushAxisAlignedClip(
                    &clip,
                    windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );
            }
            for ann in &st.annotations {
                draw_annotation(rt, ann.kind, ann.rect, ann.color, ann.width);
            }
            if let DragKind::Annotating {
                kind,
                start_x,
                start_y,
                cur_x,
                cur_y,
            } = st.drag
            {
                let pr = ScreenRect::from_points(start_x, start_y, cur_x, cur_y).clamp_to(sel);
                if pr.w >= 2 && pr.h >= 2 {
                    draw_annotation(
                        rt,
                        kind,
                        pr,
                        ANNOT_COLORS[st.color_idx],
                        ANNOT_WIDTHS[st.width_idx],
                    );
                }
            }
            unsafe {
                rt.PopAxisAlignedClip();
            }
        }

        // Selection border
        let border_w = if st.selection.is_some() { 2.0 } else { 1.8 };
        stroke_rect(
            rt,
            FRect::new(l, t, sel.w as f32, sel.h as f32),
            p.primary,
            border_w,
        );

        // 8 crisp white/accent resize handles when selection is committed.
        if st.selection.is_some() && sel.w >= 12 && sel.h >= 12 {
            for (hx, hy) in handle_points(sel) {
                let hs = 4.0;
                let hr = FRect::new(hx as f32 - hs, hy as f32 - hs, hs * 2.0, hs * 2.0);
                fill_rect(rt, hr, Rgba::rgb(255, 255, 255));
                stroke_rect(rt, hr, p.primary, 1.5);
            }
        }

        // Dimensions badge pill above selection.
        let badge_txt = format!("{} × {} px", sel.w, sel.h);
        let bw = (st
            .d2d
            .measure_text_width(&badge_txt, 11.5 * s, FontWeight::SemiBold)
            + 16.0 * s)
            .max(68.0 * s);
        let bh = 22.0 * s;
        let bx = l.clamp(6.0, (w as f32 - bw - 6.0).max(6.0));
        let by = if t >= bh + 8.0 { t - bh - 6.0 } else { t + 6.0 };
        let badge = FRect::new(bx, by, bw, bh);
        fill_round_rect(rt, badge, 5.0 * s, p.primary.with_alpha(235));
        draw_text(
            &st.d2d,
            rt,
            &badge_txt,
            badge,
            11.5 * s,
            FontWeight::SemiBold,
            Rgba::rgb(255, 255, 255),
            Align::Center,
            false,
        );
    } else {
        fill_rect(rt, FRect::new(0.0, 0.0, w as f32, h as f32), p.overlay_mask);
    }

    // Floating hint pill at top when no selection exists yet.
    if st.selection.is_none() {
        let mode_hint = match st.mode {
            CaptureMode::Normal => "拖选区域或单击窗口，Enter 复制，Esc 取消，C 复制色值",
            CaptureMode::Scroll => "拖选要滚动截取的区域，Esc 取消",
            CaptureMode::Ocr => "拖选要识别的文字区域，Esc 取消",
            CaptureMode::Translate => "拖选要翻译的区域，Esc 取消",
            CaptureMode::Record => "拖选要录制的区域或单击窗口，松开后开始录制，Esc 取消",
        };
        let hw = st
            .d2d
            .measure_text_width(mode_hint, 12.5 * s, FontWeight::Medium)
            + 28.0 * s;
        let hh = 32.0 * s;
        let hx = (w as f32 - hw) * 0.5;
        let hy = 18.0 * s;
        let pill = FRect::new(hx, hy, hw, hh);
        draw_shadow_card(
            rt,
            pill,
            16.0 * s,
            p.bg_elevated.with_alpha(242),
            p.border,
            p.shadow,
        );
        draw_text(
            &st.d2d,
            rt,
            mode_hint,
            pill,
            12.5 * s,
            FontWeight::Medium,
            p.text,
            Align::Center,
            false,
        );
    }

    // Magnifier loupe while hovering or creating selection.
    let show_loupe = st.cfg.show_magnifier
        && (st.selection.is_none() || matches!(st.drag, DragKind::Creating { .. }));
    if show_loupe {
        draw_magnifier(st, rt);
    }

    // Floating Ant Design toolbar when selection exists and not actively dragging creation.
    if let Some(sel) = st.selection {
        if !matches!(st.drag, DragKind::Creating { .. }) && sel.w >= 10 && sel.h >= 10 {
            let has_undo = !st.annotations.is_empty();
            let (bar, btns) = compute_toolbar_layout(sel, st.vrect, s, has_undo);
            st.toolbar_rect = bar;
            st.btn_rects = btns;

            draw_shadow_card(rt, bar, 10.0 * s, p.bg_elevated, p.border, p.shadow);

            // Dividers after annotation tools and after feature tools.
            let div_after = [ToolbarAction::Scroll, ToolbarAction::Save];
            for next_act in div_after {
                if let Some(pos) = st.btn_rects.iter().position(|(a, _)| *a == next_act) {
                    if pos > 0 {
                        let left_end = st.btn_rects[pos - 1].1.x + st.btn_rects[pos - 1].1.w;
                        let right_start = st.btn_rects[pos].1.x;
                        let div_x = (left_end + right_start) * 0.5;
                        draw_line(
                            rt,
                            div_x,
                            bar.y + 10.0 * s,
                            div_x,
                            bar.y + bar.h - 10.0 * s,
                            p.border,
                            1.0,
                        );
                    }
                }
            }

            for (act, r) in &st.btn_rects {
                let hovered = st.hovered_btn == Some(*act);
                let (label, icon, kind) = match act {
                    ToolbarAction::DrawRect => (
                        "",
                        Some(VecIcon::Rect),
                        if st.draw_tool == DrawTool::Rect {
                            BtnKind::ActiveSoft
                        } else {
                            BtnKind::Ghost
                        },
                    ),
                    ToolbarAction::DrawEllipse => (
                        "",
                        Some(VecIcon::Circle),
                        if st.draw_tool == DrawTool::Ellipse {
                            BtnKind::ActiveSoft
                        } else {
                            BtnKind::Ghost
                        },
                    ),
                    ToolbarAction::Undo => ("", Some(VecIcon::Undo), BtnKind::Ghost),
                    ToolbarAction::Scroll => ("长截图", Some(VecIcon::Scroll), BtnKind::Ghost),
                    ToolbarAction::Ocr => ("提取文字", Some(VecIcon::Ocr), BtnKind::Ghost),
                    ToolbarAction::Translate => ("翻译", Some(VecIcon::Translate), BtnKind::Ghost),
                    ToolbarAction::Save => ("", Some(VecIcon::Save), BtnKind::Ghost),
                    ToolbarAction::Cancel => ("", Some(VecIcon::Close), BtnKind::Danger),
                    ToolbarAction::Copy => ("复制", Some(VecIcon::Check), BtnKind::Primary),
                    ToolbarAction::PickColor(_) | ToolbarAction::PickWidth(_) => continue,
                };
                draw_button(&st.d2d, rt, &p, *r, label, icon, kind, hovered, s);
            }

            // Compact style popover bar (color dots + stroke width) shown only when Rect or Circle tool is active.
            if st.draw_tool != DrawTool::None {
                let sub_h = 34.0 * s;
                let sub_w = 216.0 * s;
                let sub_x = bar
                    .x
                    .clamp(8.0 * s, (st.vrect.w as f32 - sub_w - 8.0 * s).max(8.0 * s));
                let below = bar.y + bar.h + 6.0 * s;
                let sub_y = if below + sub_h <= st.vrect.h as f32 - 8.0 * s {
                    below
                } else {
                    (bar.y - sub_h - 6.0 * s).max(8.0 * s)
                };
                let sub = FRect::new(sub_x, sub_y, sub_w, sub_h);
                draw_shadow_card(rt, sub, 8.0 * s, p.bg_elevated, p.border, p.shadow);

                let mut sx = sub.x + 12.0 * s;
                let cy = sub.y + sub.h * 0.5;
                for (i, col) in ANNOT_COLORS.iter().enumerate() {
                    let hr = FRect::new(sx - 10.0 * s, cy - 10.0 * s, 20.0 * s, 20.0 * s);
                    if st.color_idx == i {
                        stroke_ellipse(rt, sx, cy, 8.5 * s, 8.5 * s, p.text, 1.5);
                    }
                    fill_circle(rt, sx, cy, 6.0 * s, *col);
                    st.btn_rects.push((ToolbarAction::PickColor(i), hr));
                    sx += 22.0 * s;
                }
                draw_line(
                    rt,
                    sx - 6.0 * s,
                    sub.y + 8.0 * s,
                    sx - 6.0 * s,
                    sub.y + sub.h - 8.0 * s,
                    p.border,
                    1.0,
                );
                sx += 12.0 * s;
                let dot_radii = [2.4 * s, 4.0 * s, 5.6 * s];
                for (i, rad) in dot_radii.iter().enumerate() {
                    let hr = FRect::new(sx - 11.0 * s, cy - 11.0 * s, 22.0 * s, 22.0 * s);
                    if st.width_idx == i {
                        fill_circle(rt, sx, cy, 9.5 * s, p.primary_bg);
                    }
                    fill_circle(
                        rt,
                        sx,
                        cy,
                        *rad,
                        if st.width_idx == i {
                            p.primary
                        } else {
                            p.text_secondary
                        },
                    );
                    st.btn_rects.push((ToolbarAction::PickWidth(i), hr));
                    sx += 24.0 * s;
                }
            }
        } else {
            st.btn_rects.clear();
        }
    } else {
        st.btn_rects.clear();
    }

    let _ = unsafe { rt.EndDraw(None, None) };
}

fn draw_magnifier(st: &OverlayState, rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget) {
    let Some(bmp) = &st.screen_bmp else { return };
    let s = st.scale;
    let p = st.palette;
    let lw = 128.0 * s;
    let lh = 96.0 * s;
    let info_h = 44.0 * s;
    let total_h = lh + info_h;

    let mut lx = st.cursor_x as f32 + 18.0 * s;
    let mut ly = st.cursor_y as f32 + 18.0 * s;
    if lx + lw > st.vrect.w as f32 - 8.0 {
        lx = st.cursor_x as f32 - lw - 18.0 * s;
    }
    if ly + total_h > st.vrect.h as f32 - 8.0 {
        ly = st.cursor_y as f32 - total_h - 18.0 * s;
    }

    let card = FRect::new(lx, ly, lw, total_h);
    draw_shadow_card(rt, card, 8.0 * s, p.bg_elevated, p.border, p.shadow);

    let sample_half_w = 8.0;
    let sample_half_h = 6.0;
    let sx = (st.cursor_x as f32 - sample_half_w).clamp(
        0.0,
        (st.screen_img.width as f32 - sample_half_w * 2.0).max(0.0),
    );
    let sy = (st.cursor_y as f32 - sample_half_h).clamp(
        0.0,
        (st.screen_img.height as f32 - sample_half_h * 2.0).max(0.0),
    );
    let dst = FRect::new(lx + 1.0, ly + 1.0, lw - 2.0, lh - 1.0);
    let src = FRect::new(sx, sy, sample_half_w * 2.0, sample_half_h * 2.0);
    draw_bitmap(rt, bmp, dst, Some(src), true);

    // Center crosshair
    let cx = dst.x + dst.w * 0.5;
    let cy = dst.y + dst.h * 0.5;
    draw_line(
        rt,
        dst.x,
        cy,
        dst.x + dst.w,
        cy,
        p.primary.with_alpha(180),
        1.5,
    );
    draw_line(
        rt,
        cx,
        dst.y,
        cx,
        dst.y + dst.h,
        p.primary.with_alpha(180),
        1.5,
    );
    stroke_rect(rt, dst, p.border_secondary, 1.0);

    let (r, g, b) = st.screen_img.pixel_rgb(st.cursor_x, st.cursor_y);
    let hex = format!("#{r:02X}{g:02X}{b:02X}");
    let coord = format!("({}, {})", st.cursor_x, st.cursor_y);

    let swatch = FRect::new(lx + 8.0 * s, ly + lh + 7.0 * s, 12.0 * s, 12.0 * s);
    fill_round_rect(rt, swatch, 3.0, Rgba::rgb(r, g, b));
    stroke_round_rect(rt, swatch, 3.0, p.border, 1.0);

    let status_hex = if let Some((ref msg, t)) = st.copied_hex_tip {
        if t.elapsed().as_secs_f32() < 1.2 {
            msg.as_str()
        } else {
            hex.as_str()
        }
    } else {
        hex.as_str()
    };

    draw_text(
        &st.d2d,
        rt,
        status_hex,
        FRect::new(lx + 26.0 * s, ly + lh + 4.0 * s, lw - 32.0 * s, 18.0 * s),
        11.0 * s,
        FontWeight::SemiBold,
        p.text,
        Align::Left,
        false,
    );
    draw_text(
        &st.d2d,
        rt,
        &coord,
        FRect::new(lx + 8.0 * s, ly + lh + 23.0 * s, lw - 16.0 * s, 17.0 * s),
        10.5 * s,
        FontWeight::Normal,
        p.text_secondary,
        Align::Left,
        false,
    );
}

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    let x = (lp.0 & 0xFFFF) as i16 as i32;
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

extern "system" fn overlay_wnd_proc(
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
                OVERLAY.with(|slot| {
                    if let Some(st) = slot.borrow_mut().as_mut() {
                        paint_overlay(st);
                    }
                });
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            OVERLAY.with(|slot| {
                if let Some(st) = slot.borrow_mut().as_mut() {
                    st.cursor_x = x.clamp(0, st.vrect.w - 1);
                    st.cursor_y = y.clamp(0, st.vrect.h - 1);
                    let bounds = ScreenRect {
                        x: 0,
                        y: 0,
                        w: st.vrect.w,
                        h: st.vrect.h,
                    };
                    match st.drag {
                        DragKind::None => {
                            if st.selection.is_none() {
                                st.hover_win = find_window_at(&st.window_rects, st.vrect, x, y);
                            }
                            let mut hbtn = None;
                            for (act, r) in &st.btn_rects {
                                if r.contains(x as f32, y as f32) {
                                    hbtn = Some(*act);
                                    break;
                                }
                            }
                            st.hovered_btn = hbtn;
                        }
                        DragKind::Creating { start_x, start_y } => {
                            st.selection = Some(
                                ScreenRect::from_points(start_x, start_y, x, y).clamp_to(bounds),
                            );
                        }
                        DragKind::Moving {
                            start_x,
                            start_y,
                            orig,
                        } => {
                            let dx = x - start_x;
                            let dy = y - start_y;
                            let nx = (orig.x + dx).clamp(0, bounds.w - orig.w);
                            let ny = (orig.y + dy).clamp(0, bounds.h - orig.h);
                            let next = ScreenRect {
                                x: nx,
                                y: ny,
                                w: orig.w,
                                h: orig.h,
                            };
                            if let Some(prev) = st.selection {
                                translate_annotations(
                                    &mut st.annotations,
                                    next.x - prev.x,
                                    next.y - prev.y,
                                );
                            }
                            st.selection = Some(next);
                        }
                        DragKind::Resizing {
                            handle,
                            start_x,
                            start_y,
                            orig,
                        } => {
                            st.selection =
                                Some(apply_resize(orig, handle, x - start_x, y - start_y, bounds));
                        }
                        DragKind::Annotating {
                            kind,
                            start_x,
                            start_y,
                            ..
                        } => {
                            st.drag = DragKind::Annotating {
                                kind,
                                start_x,
                                start_y,
                                cur_x: x,
                                cur_y: y,
                            };
                        }
                    }
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            });
            let cursor = OVERLAY.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|st| overlay_cursor_resource(st, x, y))
                    .unwrap_or(IDC_CROSS)
            });
            set_cursor_resource(cursor);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let (sx, sy) = cursor_screen_pos();
                let cursor = OVERLAY.with(|slot| {
                    slot.borrow()
                        .as_ref()
                        .map(|st| overlay_cursor_resource(st, sx - st.vrect.x, sy - st.vrect.y))
                        .unwrap_or(IDC_ARROW)
                });
                set_cursor_resource(cursor);
                LRESULT(1)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            let (clicked_btn, needs_capture) = OVERLAY.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(st) = guard.as_mut() else {
                    return (None, false);
                };
                for (act, r) in &st.btn_rects {
                    if r.contains(x as f32, y as f32) {
                        return (Some(*act), false);
                    }
                }
                if let Some(sel) = st.selection {
                    if st.draw_tool != DrawTool::None
                        && x >= sel.x
                        && x < sel.right()
                        && y >= sel.y
                        && y < sel.bottom()
                    {
                        st.drag = DragKind::Annotating {
                            kind: st.draw_tool,
                            start_x: x,
                            start_y: y,
                            cur_x: x,
                            cur_y: y,
                        };
                        return (None, true);
                    }
                    if let Some(h) = hit_test_handle(sel, x, y) {
                        st.drag = DragKind::Resizing {
                            handle: h,
                            start_x: x,
                            start_y: y,
                            orig: sel,
                        };
                        return (None, true);
                    }
                    if x >= sel.x && x < sel.right() && y >= sel.y && y < sel.bottom() {
                        st.drag = DragKind::Moving {
                            start_x: x,
                            start_y: y,
                            orig: sel,
                        };
                        return (None, true);
                    }
                }
                reset_annotation_state(&mut st.draw_tool, &mut st.annotations);
                st.drag = DragKind::Creating {
                    start_x: x,
                    start_y: y,
                };
                st.selection = None;
                st.hovered_btn = None;
                st.btn_rects.clear();
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                (None, true)
            });
            if needs_capture {
                unsafe {
                    let _ = SetCapture(hwnd);
                }
            }
            if let Some(act) = clicked_btn {
                dispatch_action(act);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            unsafe {
                let _ = ReleaseCapture();
            }
            let was_creating = OVERLAY.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(st) = guard.as_mut() else {
                    return false;
                };
                let drag = st.drag;
                st.drag = DragKind::None;
                match drag {
                    DragKind::Creating { start_x, start_y } => {
                        let dist = (x - start_x).abs() + (y - start_y).abs();
                        if dist < 6 {
                            // Single click snaps to hovered window.
                            if let Some(hw) = st.hover_win {
                                st.selection = Some(hw);
                            }
                        } else {
                            let bounds = ScreenRect {
                                x: 0,
                                y: 0,
                                w: st.vrect.w,
                                h: st.vrect.h,
                            };
                            let sel =
                                ScreenRect::from_points(start_x, start_y, x, y).clamp_to(bounds);
                            if sel.w >= 6 && sel.h >= 6 {
                                st.selection = Some(sel);
                            }
                        }
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        true
                    }
                    DragKind::Moving { .. } | DragKind::Resizing { .. } => {
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        false
                    }
                    DragKind::Annotating {
                        kind,
                        start_x,
                        start_y,
                        ..
                    } => {
                        if let Some(sel) = st.selection {
                            let rect =
                                ScreenRect::from_points(start_x, start_y, x, y).clamp_to(sel);
                            if rect.w >= 4 && rect.h >= 4 {
                                st.annotations.push(Annotation {
                                    kind,
                                    rect,
                                    color: ANNOT_COLORS[st.color_idx],
                                    width: ANNOT_WIDTHS[st.width_idx],
                                });
                            }
                        }
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        false
                    }
                    DragKind::None => false,
                }
            });
            if was_creating {
                maybe_auto_dispatch_direct_mode();
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let can_copy = OVERLAY.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|s| {
                        s.draw_tool == DrawTool::None
                            && s.selection.map(|r| r.w >= 10 && r.h >= 10).unwrap_or(false)
                    })
                    .unwrap_or(false)
            });
            if can_copy {
                dispatch_action(ToolbarAction::Copy);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let reset = OVERLAY.with(|slot| {
                let mut guard = slot.borrow_mut();
                if let Some(st) = guard.as_mut() {
                    if st.selection.is_some() {
                        reset_annotation_state(&mut st.draw_tool, &mut st.annotations);
                        st.drag = DragKind::None;
                        st.selection = None;
                        st.hovered_btn = None;
                        st.btn_rects.clear();
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        return true;
                    }
                }
                false
            });
            if !reset {
                dispatch_action(ToolbarAction::Cancel);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
            let shift = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
            if vk == VK_ESCAPE.0 {
                dispatch_action(ToolbarAction::Cancel);
            } else if vk == VK_RETURN.0 {
                crate::log_info!("overlay enter copy");
                dispatch_action(ToolbarAction::Copy);
            } else if ctrl && vk == b'Z' as u16 {
                dispatch_action(ToolbarAction::Undo);
            } else if ctrl && vk == b'S' as u16 {
                dispatch_action(ToolbarAction::Save);
            } else if ctrl && vk == b'O' as u16 {
                dispatch_action(ToolbarAction::Ocr);
            } else if ctrl && vk == b'T' as u16 {
                dispatch_action(ToolbarAction::Translate);
            } else if ctrl && vk == b'L' as u16 {
                dispatch_action(ToolbarAction::Scroll);
            } else if vk == b'C' as u16 && !ctrl {
                let hex = OVERLAY.with(|slot| {
                    let guard = slot.borrow();
                    let st = guard.as_ref()?;
                    let (r, g, b) = st.screen_img.pixel_rgb(st.cursor_x, st.cursor_y);
                    Some(format!("#{r:02X}{g:02X}{b:02X}"))
                });
                if let Some(hex) = hex {
                    let _ = copy_text_to_clipboard(&hex);
                    let tip_hwnd = OVERLAY.with(|slot| {
                        let mut guard = slot.borrow_mut();
                        let st = guard.as_mut()?;
                        st.copied_hex_tip =
                            Some((format!("已复制 {hex}"), std::time::Instant::now()));
                        Some(st.hwnd)
                    });
                    if let Some(tip_hwnd) = tip_hwnd {
                        unsafe {
                            let _ = InvalidateRect(Some(tip_hwnd), None, false);
                        }
                    }
                }
            } else if matches!(vk, 0x25..=0x28) {
                let step = if shift { 10 } else { 1 };
                let (dx, dy) = match vk {
                    0x25 => (-step, 0),
                    0x26 => (0, -step),
                    0x27 => (step, 0),
                    _ => (0, step),
                };
                OVERLAY.with(|slot| {
                    if let Some(st) = slot.borrow_mut().as_mut() {
                        if let Some(mut sel) = st.selection {
                            sel.x = (sel.x + dx).clamp(0, st.vrect.w - sel.w);
                            sel.y = (sel.y + dy).clamp(0, st.vrect.h - sel.h);
                            st.selection = Some(sel);
                            unsafe {
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => unsafe {
            windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam)
        },
    }
}

/// Anti-aliased SDF stroke rasterizer that bakes rectangle/ellipse annotations into BGRA8 pixels.
fn bake_annotations(img: &mut ImageBuf, sel: ScreenRect, anns: &[Annotation]) {
    let w = img.width as i32;
    let h = img.height as i32;
    for ann in anns {
        let lx = (ann.rect.x - sel.x) as f32;
        let ly = (ann.rect.y - sel.y) as f32;
        let rw = ann.rect.w as f32;
        let rh = ann.rect.h as f32;
        if rw < 1.0 || rh < 1.0 {
            continue;
        }
        let half_sw = ann.width * 0.5;
        let pad = (half_sw + 2.0).ceil() as i32;
        let x0 = (lx as i32 - pad).max(0);
        let y0 = (ly as i32 - pad).max(0);
        let x1 = ((lx + rw).ceil() as i32 + pad).min(w - 1);
        let y1 = ((ly + rh).ceil() as i32 + pad).min(h - 1);

        let cx = lx + rw * 0.5;
        let cy = ly + rh * 0.5;
        let rx = (rw * 0.5).max(0.5);
        let ry = (rh * 0.5).max(0.5);

        for py in y0..=y1 {
            for px in x0..=x1 {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                let dist = match ann.kind {
                    DrawTool::Rect => {
                        let qx = (fx - cx).abs() - rx;
                        let qy = (fy - cy).abs() - ry;
                        let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
                        let inside = qx.max(qy).min(0.0);
                        (outside + inside).abs()
                    }
                    DrawTool::Ellipse => {
                        // Approximate Euclidean distance to ellipse perimeter using gradient normalization.
                        let dx = fx - cx;
                        let dy = fy - cy;
                        let nx = dx / rx;
                        let ny = dy / ry;
                        let f = nx * nx + ny * ny - 1.0;
                        let gx = 2.0 * dx / (rx * rx);
                        let gy = 2.0 * dy / (ry * ry);
                        let gmag = (gx * gx + gy * gy).sqrt().max(1e-4);
                        (f / gmag).abs()
                    }
                    DrawTool::None => continue,
                };
                let cov = (half_sw + 0.75 - dist).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let idx = ((py * w + px) * 4) as usize;
                let inv = 1.0 - cov;
                img.bgra[idx] = (img.bgra[idx] as f32 * inv + ann.color.b as f32 * cov)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                img.bgra[idx + 1] = (img.bgra[idx + 1] as f32 * inv + ann.color.g as f32 * cov)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                img.bgra[idx + 2] = (img.bgra[idx + 2] as f32 * inv + ann.color.r as f32 * cov)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                img.bgra[idx + 3] = 255;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bakes_rect_and_ellipse_annotations_into_pixels() {
        let mut img = ImageBuf::new_solid(120, 100, 255, 255, 255, 255);
        let sel = ScreenRect {
            x: 10,
            y: 10,
            w: 120,
            h: 100,
        };
        let anns = vec![
            Annotation {
                kind: DrawTool::Rect,
                rect: ScreenRect {
                    x: 20,
                    y: 20,
                    w: 40,
                    h: 30,
                },
                color: Rgba::hex(0xFF4D4F),
                width: 3.0,
            },
            Annotation {
                kind: DrawTool::Ellipse,
                rect: ScreenRect {
                    x: 70,
                    y: 30,
                    w: 40,
                    h: 40,
                },
                color: Rgba::hex(0x1677FF),
                width: 3.0,
            },
        ];
        bake_annotations(&mut img, sel, &anns);

        // Top border of red rectangle at local (30, 10) must be reddish.
        let (r, g, b) = img.pixel_rgb(30, 10);
        assert!(
            r > 230 && g < 110 && b < 110,
            "expected red rect pixel, got ({r},{g},{b})"
        );
        // Center of rectangle stays white.
        assert_eq!(img.pixel_rgb(30, 25), (255, 255, 255));
        // Top of blue ellipse at local (80, 20) must be bluish.
        let (r2, g2, b2) = img.pixel_rgb(80, 20);
        assert!(
            b2 > 220 && r2 < 70,
            "expected blue ellipse pixel, got ({r2},{g2},{b2})"
        );
        assert_eq!(img.pixel_rgb(80, 40), (255, 255, 255));
    }

    #[test]
    fn moving_selection_translates_annotations_with_it() {
        let mut anns = vec![Annotation {
            kind: DrawTool::Rect,
            rect: ScreenRect {
                x: 120,
                y: 80,
                w: 50,
                h: 30,
            },
            color: ANNOT_COLORS[0],
            width: ANNOT_WIDTHS[0],
        }];
        let before = ScreenRect {
            x: 100,
            y: 60,
            w: 200,
            h: 150,
        };
        let after = ScreenRect {
            x: 145,
            y: 45,
            w: 200,
            h: 150,
        };

        translate_annotations(&mut anns, after.x - before.x, after.y - before.y);

        assert_eq!(
            anns[0].rect,
            ScreenRect {
                x: 165,
                y: 65,
                w: 50,
                h: 30
            }
        );
    }

    #[test]
    fn resetting_annotation_state_clears_tool_and_history() {
        let mut tool = DrawTool::Ellipse;
        let mut anns = vec![Annotation {
            kind: DrawTool::Ellipse,
            rect: ScreenRect {
                x: 20,
                y: 20,
                w: 30,
                h: 30,
            },
            color: ANNOT_COLORS[1],
            width: ANNOT_WIDTHS[1],
        }];

        reset_annotation_state(&mut tool, &mut anns);

        assert_eq!(tool, DrawTool::None);
        assert!(anns.is_empty());
    }

    #[test]
    fn bake_annotations_clips_partially_outside_selection() {
        let mut img = ImageBuf::new_solid(30, 30, 255, 255, 255, 255);
        let sel = ScreenRect {
            x: 100,
            y: 100,
            w: 30,
            h: 30,
        };
        let anns = vec![Annotation {
            kind: DrawTool::Rect,
            rect: ScreenRect {
                x: 80,
                y: 80,
                w: 40,
                h: 40,
            },
            color: Rgba::hex(0xFF4D4F),
            width: 4.0,
        }];

        bake_annotations(&mut img, sel, &anns);

        let (r, g, b) = img.pixel_rgb(20, 10);
        assert!(
            r > 230 && g < 110 && b < 110,
            "expected clipped right edge, got ({r},{g},{b})"
        );
        let (r2, g2, b2) = img.pixel_rgb(10, 20);
        assert!(
            r2 > 230 && g2 < 110 && b2 < 110,
            "expected clipped bottom edge, got ({r2},{g2},{b2})"
        );
        assert_eq!(img.pixel_rgb(10, 10), (255, 255, 255));
    }
}
