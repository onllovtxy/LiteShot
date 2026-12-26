use crate::config::AppConfig;
use crate::cursor::{set_system_cursor, CursorKind};
use crate::d2d::{
    draw_bitmap, draw_button_with_radius, draw_line, draw_mono_text, draw_shadow_card, draw_text,
    fill_circle, fill_rect, fill_round_rect, stroke_ellipse, stroke_rect, stroke_round_rect, Align,
    BtnKind, D2dCtx, FRect, FontWeight,
};
use crate::events::{post_event, AppEvent, CaptureMode};
use crate::icon::VecIcon;
use crate::image_buf::{capture_virtual_screen, copy_text_to_clipboard, ImageBuf, ScreenRect};
use crate::theme::{Palette, Rgba};
use crate::win_util::{
    collect_window_rects, cursor_screen_pos, dpi_scale_for_window, external_foreground_window,
    focus_window_at, register_window_class,
};
use std::cell::RefCell;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_CONTROL, VK_DELETE, VK_ESCAPE,
    VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, SetForegroundWindow, SetWindowPos, ShowWindow,
    HTCLIENT, HWND_TOPMOST, IDC_CROSS, SWP_SHOWWINDOW, SW_SHOW, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    WM_RBUTTONUP, WM_SETCURSOR, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarAction {
    DrawRect,
    DrawEllipse,
    DrawMosaic,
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
    Mosaic,
}

#[derive(Debug, Clone, Copy)]
struct Annotation {
    kind: DrawTool,
    rect: ScreenRect, // overlay-local coords
    color: Rgba,
    width: f32, // stroke width for Rect/Ellipse, tile block size in px for Mosaic
}

const ANNOT_COLORS: [Rgba; 5] = [
    Rgba::hex(0xFF4D4F), // Red (default)
    Rgba::hex(0x1677FF), // Blue
    Rgba::hex(0x52C41A), // Green
    Rgba::hex(0xFAAD14), // Amber
    Rgba::hex(0x9254DE), // Purple
];

const ANNOT_WIDTHS: [f32; 3] = [2.5, 4.0, 6.0];
const MOSAIC_BLOCKS: [f32; 3] = [10.0, 16.0, 24.0];

fn active_annot_width(tool: DrawTool, width_idx: usize) -> f32 {
    let idx = width_idx.min(2);
    if tool == DrawTool::Mosaic {
        MOSAIC_BLOCKS[idx]
    } else {
        ANNOT_WIDTHS[idx]
    }
}

fn translate_annotations(annotations: &mut [Annotation], dx: i32, dy: i32) {
    if dx == 0 && dy == 0 {
        return;
    }
    for ann in annotations {
        ann.rect.x += dx;
        ann.rect.y += dy;
    }
}

fn reset_annotation_state(
    draw_tool: &mut DrawTool,
    annotations: &mut Vec<Annotation>,
    selected_annot: &mut Option<usize>,
) {
    *draw_tool = DrawTool::None;
    annotations.clear();
    *selected_annot = None;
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
    MovingAnnotation {
        idx: usize,
        start_x: i32,
        start_y: i32,
        orig: ScreenRect,
    },
    ResizingAnnotation {
        idx: usize,
        corner: usize,
        start_x: i32,
        start_y: i32,
        orig: ScreenRect,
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
    selected_annot: Option<usize>,
    cursor_x: i32,
    cursor_y: i32,
    hovered_btn: Option<ToolbarAction>,
    toolbar_rect: FRect,
    sub_bar_rect: Option<FRect>,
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
            selected_annot: None,
            cursor_x: lx,
            cursor_y: ly,
            hovered_btn: None,
            toolbar_rect: FRect::new(0.0, 0.0, 0.0, 0.0),
            sub_bar_rect: None,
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
        set_system_cursor(CursorKind::Crosshair);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    Ok(())
}

pub fn close_overlay() {
    close_overlay_focusing(None);
}

fn close_overlay_focusing(target_point: Option<(i32, i32)>) {
    let state = OVERLAY.with(|slot| slot.borrow_mut().take());
    if let Some(st) = state {
        unsafe {
            // Restore the OS default arrow explicitly before and after destroying the overlay
            // so the crosshair cursor never lingers over other applications.
            set_system_cursor(CursorKind::Arrow);
            // Our overlay is still foreground here, so Windows permits handing activation back
            // directly to the target window under the scroll region (or the previous app).
            let focused_target = target_point
                .map(|(x, y)| focus_window_at(x, y))
                .unwrap_or(false);
            if !focused_target {
                if let Some(prev) = st.previous_foreground {
                    let _ = SetForegroundWindow(prev);
                }
            }
            let _ = DestroyWindow(st.hwnd);
            set_system_cursor(CursorKind::Arrow);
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

/// Hit-tests the 8 resize handles (corners first, then midpoints) plus all 4 full selection
/// borders so resizing triggers smoothly anywhere along the outline.
fn hit_test_resize(r: ScreenRect, x: i32, y: i32, scale: f32) -> Option<usize> {
    let pts = handle_points(r);
    let handle_tol = (7.0 * scale).round().max(7.0) as i32;
    // Prioritize corner handles over edge midpoints on compact selections.
    for i in [0, 2, 4, 6, 1, 3, 5, 7] {
        let (hx, hy) = pts[i];
        if (x - hx).abs() <= handle_tol && (y - hy).abs() <= handle_tol {
            return Some(i);
        }
    }

    let edge_tol = (5.0 * scale).round().max(5.0) as i32;
    if x >= r.x - edge_tol && x <= r.right() + edge_tol {
        if (y - r.y).abs() <= edge_tol {
            return Some(1);
        }
        if (y - r.bottom()).abs() <= edge_tol {
            return Some(5);
        }
    }
    if y >= r.y - edge_tol && y <= r.bottom() + edge_tol {
        if (x - r.right()).abs() <= edge_tol {
            return Some(3);
        }
        if (x - r.x).abs() <= edge_tol {
            return Some(7);
        }
    }
    None
}

fn resize_cursor_kind(handle: usize) -> CursorKind {
    match handle {
        0 | 4 => CursorKind::ResizeNWSE,
        2 | 6 => CursorKind::ResizeNESW,
        1 | 5 => CursorKind::ResizeNS,
        3 | 7 => CursorKind::ResizeEW,
        _ => CursorKind::Arrow,
    }
}

fn is_over_toolbar_chrome(toolbar_rect: FRect, sub_bar_rect: Option<FRect>, x: f32, y: f32) -> bool {
    if toolbar_rect.w > 0.0 && toolbar_rect.h > 0.0 && toolbar_rect.contains(x, y) {
        return true;
    }
    if let Some(sub) = sub_bar_rect {
        if sub.w > 0.0 && sub.h > 0.0 && sub.contains(x, y) {
            return true;
        }
    }
    false
}

fn annot_corner_points(r: ScreenRect) -> [(i32, i32); 4] {
    [
        (r.x, r.y),
        (r.right(), r.y),
        (r.right(), r.bottom()),
        (r.x, r.bottom()),
    ]
}

fn hit_test_annot_corner(r: ScreenRect, x: i32, y: i32, scale: f32) -> Option<usize> {
    let tol = (7.0 * scale).round().max(7.0) as i32;
    for (i, (hx, hy)) in annot_corner_points(r).iter().enumerate() {
        if (x - hx).abs() <= tol && (y - hy).abs() <= tol {
            return Some(i);
        }
    }
    None
}

fn annot_corner_cursor(corner: usize) -> CursorKind {
    match corner {
        0 | 2 => CursorKind::ResizeNWSE,
        1 | 3 => CursorKind::ResizeNESW,
        _ => CursorKind::Arrow,
    }
}

fn apply_annot_corner_resize(
    orig: ScreenRect,
    corner: usize,
    dx: i32,
    dy: i32,
    bounds: ScreenRect,
) -> ScreenRect {
    let mut l = orig.x;
    let mut t = orig.y;
    let mut r = orig.right();
    let mut b = orig.bottom();
    match corner {
        0 => {
            l += dx;
            t += dy;
        }
        1 => {
            r += dx;
            t += dy;
        }
        2 => {
            r += dx;
            b += dy;
        }
        3 => {
            l += dx;
            b += dy;
        }
        _ => {}
    }
    let next = ScreenRect::from_points(l, t, r, b).clamp_to(bounds);
    if next.w >= 6 && next.h >= 6 {
        next
    } else {
        orig
    }
}

fn dist_to_rect_border(r: ScreenRect, x: i32, y: i32) -> f32 {
    let cx = r.x as f32 + r.w as f32 * 0.5;
    let cy = r.y as f32 + r.h as f32 * 0.5;
    let rx = (r.w as f32 * 0.5).max(0.5);
    let ry = (r.h as f32 * 0.5).max(0.5);
    let qx = (x as f32 - cx).abs() - rx;
    let qy = (y as f32 - cy).abs() - ry;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    (outside + inside).abs()
}

fn dist_to_ellipse_border(r: ScreenRect, x: i32, y: i32) -> f32 {
    let cx = r.x as f32 + r.w as f32 * 0.5;
    let cy = r.y as f32 + r.h as f32 * 0.5;
    let rx = (r.w as f32 * 0.5).max(0.5);
    let ry = (r.h as f32 * 0.5).max(0.5);
    let dx = x as f32 - cx;
    let dy = y as f32 - cy;
    let nx = dx / rx;
    let ny = dy / ry;
    let f = nx * nx + ny * ny - 1.0;
    let gx = 2.0 * dx / (rx * rx);
    let gy = 2.0 * dy / (ry * ry);
    let gmag = (gx * gx + gy * gy).sqrt().max(1e-4);
    (f / gmag).abs()
}

fn point_in_rect_padded(r: ScreenRect, x: i32, y: i32, pad: i32) -> bool {
    x >= r.x - pad && x <= r.right() + pad && y >= r.y - pad && y <= r.bottom() + pad
}

/// Hit-tests drawn annotations (selected annotation first with full interior hit for effortless
/// dragging, then remaining annotations topmost-first by stroke/interior).
fn hit_test_annotation(
    anns: &[Annotation],
    selected: Option<usize>,
    draw_tool: DrawTool,
    x: i32,
    y: i32,
    scale: f32,
) -> Option<usize> {
    let hit_one = |ann: &Annotation, allow_interior: bool| -> bool {
        let stroke_tol = (ann.width * 0.5 + 9.0 * scale).max(10.0);
        match ann.kind {
            DrawTool::Mosaic => point_in_rect_padded(ann.rect, x, y, (3.0 * scale).round() as i32),
            DrawTool::Rect => {
                if dist_to_rect_border(ann.rect, x, y) <= stroke_tol {
                    return true;
                }
                if allow_interior || ann.rect.w <= 28 || ann.rect.h <= 28 {
                    point_in_rect_padded(ann.rect, x, y, 0)
                } else {
                    false
                }
            }
            DrawTool::Ellipse => {
                if dist_to_ellipse_border(ann.rect, x, y) <= stroke_tol {
                    return true;
                }
                if allow_interior || ann.rect.w <= 28 || ann.rect.h <= 28 {
                    let cx = ann.rect.x as f32 + ann.rect.w as f32 * 0.5;
                    let cy = ann.rect.y as f32 + ann.rect.h as f32 * 0.5;
                    let rx = (ann.rect.w as f32 * 0.5).max(1.0);
                    let ry = (ann.rect.h as f32 * 0.5).max(1.0);
                    let nx = (x as f32 - cx) / rx;
                    let ny = (y as f32 - cy) / ry;
                    nx * nx + ny * ny <= 1.0
                } else {
                    false
                }
            }
            DrawTool::None => false,
        }
    };

    if let Some(idx) = selected {
        if let Some(ann) = anns.get(idx) {
            if hit_one(ann, true) {
                return Some(idx);
            }
        }
    }
    let interior_for_others = draw_tool == DrawTool::None;
    for idx in (0..anns.len()).rev() {
        if Some(idx) == selected {
            continue;
        }
        if hit_one(&anns[idx], interior_for_others) {
            return Some(idx);
        }
    }
    None
}

fn overlay_cursor_kind(st: &OverlayState, x: i32, y: i32) -> CursorKind {
    match st.drag {
        DragKind::Creating { .. } | DragKind::Annotating { .. } => return CursorKind::Crosshair,
        DragKind::Moving { .. } | DragKind::MovingAnnotation { .. } => return CursorKind::Move,
        DragKind::Resizing { handle, .. } => return resize_cursor_kind(handle),
        DragKind::ResizingAnnotation { corner, .. } => return annot_corner_cursor(corner),
        DragKind::None => {}
    }
    let fx = x as f32;
    let fy = y as f32;
    if st.btn_rects.iter().any(|(_, r)| r.contains(fx, fy)) {
        return CursorKind::Hand;
    }
    if is_over_toolbar_chrome(st.toolbar_rect, st.sub_bar_rect, fx, fy) {
        return CursorKind::Arrow;
    }
    if let Some(sel) = st.selection {
        if let Some(handle) = hit_test_resize(sel, x, y, st.scale) {
            return resize_cursor_kind(handle);
        }
        if let Some(idx) = st.selected_annot {
            if let Some(ann) = st.annotations.get(idx) {
                if let Some(corner) = hit_test_annot_corner(ann.rect, x, y, st.scale) {
                    return annot_corner_cursor(corner);
                }
            }
        }
        if x >= sel.x && x < sel.right() && y >= sel.y && y < sel.bottom() {
            if hit_test_annotation(
                &st.annotations,
                st.selected_annot,
                st.draw_tool,
                x,
                y,
                st.scale,
            )
            .is_some()
            {
                return CursorKind::Move;
            }
            return if st.draw_tool == DrawTool::None {
                CursorKind::Move
            } else {
                CursorKind::Crosshair
            };
        }
    }
    CursorKind::Crosshair
}

fn apply_overlay_cursor(x: i32, y: i32) {
    let kind = OVERLAY.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|st| overlay_cursor_kind(st, x, y))
    });
    if let Some(kind) = kind {
        set_system_cursor(kind);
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

fn toolbar_tooltip(action: ToolbarAction) -> Option<&'static str> {
    match action {
        ToolbarAction::DrawRect => Some("矩形标注"),
        ToolbarAction::DrawEllipse => Some("椭圆标注"),
        ToolbarAction::DrawMosaic => Some("马赛克"),
        ToolbarAction::Undo => Some("撤销  Ctrl+Z"),
        ToolbarAction::Scroll => Some("滚动长截图  Ctrl+L"),
        ToolbarAction::Ocr => Some("提取文字  Ctrl+O"),
        ToolbarAction::Translate => Some("截图翻译  Ctrl+T"),
        ToolbarAction::Save => Some("保存图片  Ctrl+S"),
        ToolbarAction::Cancel => Some("取消  Esc"),
        ToolbarAction::Copy => Some("复制  Enter"),
        ToolbarAction::PickColor(_) | ToolbarAction::PickWidth(_) => None,
    }
}

/// Style C (Snipaste / Snow Shot Precision Minimalist): ultra-compact icon-only tool strip
/// with crisp 1px dividers and icon-only action buttons.
fn compute_toolbar_layout(
    sel: ScreenRect,
    vrect: ScreenRect,
    scale: f32,
    has_undo: bool,
) -> (FRect, Vec<(ToolbarAction, FRect)>) {
    let btn_h = 28.0 * scale;
    let icon_w = 28.0 * scale;
    let pad_x = 6.0 * scale;
    let pad_y = 4.0 * scale;
    let gap = 2.0 * scale;
    let div_w = 10.0 * scale;

    let mut draw_items: Vec<(ToolbarAction, f32)> = vec![
        (ToolbarAction::DrawRect, icon_w),
        (ToolbarAction::DrawEllipse, icon_w),
        (ToolbarAction::DrawMosaic, icon_w),
    ];
    if has_undo {
        draw_items.push((ToolbarAction::Undo, icon_w));
    }
    let items: &[(ToolbarAction, f32)] = &[
        (ToolbarAction::Scroll, icon_w),
        (ToolbarAction::Ocr, icon_w),
        (ToolbarAction::Translate, icon_w),
    ];
    let actions: &[(ToolbarAction, f32)] = &[
        (ToolbarAction::Save, icon_w),
        (ToolbarAction::Cancel, icon_w),
        (ToolbarAction::Copy, icon_w),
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
    let mut y = sel.bottom() as f32 + 8.0 * scale;
    if y + total_h > vrect.h as f32 - margin {
        let above = sel.y as f32 - total_h - 8.0 * scale;
        y = if above >= margin {
            above
        } else {
            (sel.bottom() as f32 - total_h - 8.0 * scale).max(margin)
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
                    st.selected_annot = None;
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
                    st.selected_annot = None;
                    unsafe {
                        let _ = InvalidateRect(Some(st.hwnd), None, false);
                    }
                }
            });
            return;
        }
        ToolbarAction::DrawMosaic => {
            OVERLAY.with(|slot| {
                if let Some(st) = slot.borrow_mut().as_mut() {
                    st.draw_tool = if st.draw_tool == DrawTool::Mosaic {
                        DrawTool::None
                    } else {
                        DrawTool::Mosaic
                    };
                    st.selected_annot = None;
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
                    if let Some(sel_idx) = st.selected_annot {
                        if sel_idx >= st.annotations.len() {
                            st.selected_annot = None;
                        }
                    }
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
                    if let Some(sel_idx) = st.selected_annot {
                        if let Some(ann) = st.annotations.get_mut(sel_idx) {
                            if ann.kind != DrawTool::Mosaic {
                                ann.color = ANNOT_COLORS[st.color_idx];
                            }
                        }
                    }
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
                    if let Some(sel_idx) = st.selected_annot {
                        if let Some(ann) = st.annotations.get_mut(sel_idx) {
                            ann.width = active_annot_width(ann.kind, st.width_idx);
                        }
                    }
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
    let focus_pt = (act == ToolbarAction::Scroll).then_some((rect.x + rect.w / 2, rect.y + rect.h / 2));
    close_overlay_focusing(focus_pt);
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

/// Builds a compact downsampled tile grid where each pixel equals the exact average BGRA color
/// of its `block_size × block_size` block inside `rect`.
fn build_mosaic_tiles(
    src: &ImageBuf,
    rect: ScreenRect,
    block_size: u32,
) -> Option<(ImageBuf, u32, u32)> {
    let img_w = src.width as i32;
    let img_h = src.height as i32;
    let rx0 = rect.x.clamp(0, img_w);
    let ry0 = rect.y.clamp(0, img_h);
    let rx1 = rect.right().clamp(0, img_w);
    let ry1 = rect.bottom().clamp(0, img_h);
    if rx1 <= rx0 || ry1 <= ry0 {
        return None;
    }

    let bs = block_size.clamp(4, 64) as i32;
    let tiles_w = ((rx1 - rx0 + bs - 1) / bs).max(1) as u32;
    let tiles_h = ((ry1 - ry0 + bs - 1) / bs).max(1) as u32;
    let mut bgra = vec![0u8; (tiles_w * tiles_h * 4) as usize];

    for ty in 0..tiles_h as i32 {
        let y0 = ry0 + ty * bs;
        let y1 = (y0 + bs).min(ry1);
        for tx in 0..tiles_w as i32 {
            let x0 = rx0 + tx * bs;
            let x1 = (x0 + bs).min(rx1);
            let mut sum_b: u64 = 0;
            let mut sum_g: u64 = 0;
            let mut sum_r: u64 = 0;
            let mut cnt: u64 = 0;
            for py in y0..y1 {
                let row = (py * img_w) as usize;
                for px in x0..x1 {
                    let i = (row + px as usize) * 4;
                    sum_b += src.bgra[i] as u64;
                    sum_g += src.bgra[i + 1] as u64;
                    sum_r += src.bgra[i + 2] as u64;
                    cnt += 1;
                }
            }
            let out_i = ((ty as u32 * tiles_w + tx as u32) * 4) as usize;
            if cnt > 0 {
                bgra[out_i] = (sum_b / cnt) as u8;
                bgra[out_i + 1] = (sum_g / cnt) as u8;
                bgra[out_i + 2] = (sum_r / cnt) as u8;
                bgra[out_i + 3] = 255;
            }
        }
    }

    Some((
        ImageBuf {
            width: tiles_w,
            height: tiles_h,
            bgra,
        },
        bs as u32,
        rx0 as u32,
    ))
}

fn draw_annotation(
    d2d: &D2dCtx,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    screen_img: &ImageBuf,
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
        DrawTool::Mosaic => {
            let bs = width.round().clamp(4.0, 64.0) as u32;
            if let Some((tiles_img, eff_bs, rx0)) = build_mosaic_tiles(screen_img, rect, bs) {
                if let Ok(bmp) = d2d.create_bitmap(&tiles_img) {
                    let clip = ar.to_d2d();
                    let ry0 = rect.y.clamp(0, screen_img.height as i32) as f32;
                    let dst = FRect::new(
                        rx0 as f32,
                        ry0,
                        (tiles_img.width * eff_bs) as f32,
                        (tiles_img.height * eff_bs) as f32,
                    );
                    unsafe {
                        rt.PushAxisAlignedClip(
                            &clip,
                            windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
                        );
                    }
                    draw_bitmap(rt, &bmp, dst, None, true);
                    unsafe {
                        rt.PopAxisAlignedClip();
                    }
                }
            }
        }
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
                draw_annotation(
                    &st.d2d,
                    rt,
                    &st.screen_img,
                    ann.kind,
                    ann.rect,
                    ann.color,
                    ann.width,
                );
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
                        &st.d2d,
                        rt,
                        &st.screen_img,
                        kind,
                        pr,
                        ANNOT_COLORS[st.color_idx],
                        active_annot_width(kind, st.width_idx),
                    );
                    if kind == DrawTool::Mosaic {
                        stroke_rect(
                            rt,
                            FRect::new(pr.x as f32, pr.y as f32, pr.w as f32, pr.h as f32),
                            p.primary.with_alpha(190),
                            1.0,
                        );
                    }
                }
            }
            // Show subtle corner handles on the currently selected annotation so users can
            // drag or resize it immediately.
            if let Some(sel_idx) = st.selected_annot {
                if let Some(ann) = st.annotations.get(sel_idx) {
                    if ann.kind != DrawTool::Rect {
                        stroke_rect(
                            rt,
                            FRect::new(
                                ann.rect.x as f32,
                                ann.rect.y as f32,
                                ann.rect.w as f32,
                                ann.rect.h as f32,
                            ),
                            p.primary.with_alpha(175),
                            1.0,
                        );
                    }
                    for (hx, hy) in annot_corner_points(ann.rect) {
                        let rad = 3.5;
                        fill_circle(rt, hx as f32, hy as f32, rad, Rgba::rgb(255, 255, 255));
                        stroke_ellipse(rt, hx as f32, hy as f32, rad, rad, p.primary, 1.5);
                    }
                }
            }
            unsafe {
                rt.PopAxisAlignedClip();
            }
        }

        // Style C crisp 1.5px selection border
        let border_w = 1.5;
        stroke_rect(
            rt,
            FRect::new(l, t, sel.w as f32, sel.h as f32),
            p.primary,
            border_w,
        );

        // 8 sleek circular precision handles when selection is committed.
        if st.selection.is_some() && sel.w >= 12 && sel.h >= 12 {
            for (hx, hy) in handle_points(sel) {
                let rad = 3.5;
                fill_circle(rt, hx as f32, hy as f32, rad, Rgba::rgb(255, 255, 255));
                stroke_ellipse(rt, hx as f32, hy as f32, rad, rad, p.primary, 1.5);
            }
        }

        // Style C dark monospace coordinate + live color hex badge above selection.
        let (cr, cg, cb) = st.screen_img.pixel_rgb(st.cursor_x, st.cursor_y);
        let badge_txt = if let Some((ref tip, ts)) = st.copied_hex_tip {
            if ts.elapsed().as_secs_f32() < 1.2 {
                format!("{} × {} · {tip}", sel.w, sel.h)
            } else {
                format!("{} × {} · #{cr:02X}{cg:02X}{cb:02X}", sel.w, sel.h)
            }
        } else {
            format!("{} × {} · #{cr:02X}{cg:02X}{cb:02X}", sel.w, sel.h)
        };
        let bw = (st
            .d2d
            .measure_mono_text_width(&badge_txt, 10.5 * s, FontWeight::Medium)
            + 16.0 * s)
            .max(72.0 * s);
        let bh = 21.0 * s;
        let bx = l.clamp(6.0, (w as f32 - bw - 6.0).max(6.0));
        let by = if t >= bh + 6.0 { t - bh - 5.0 } else { t + 6.0 };
        let badge = FRect::new(bx, by, bw, bh);
        fill_round_rect(rt, badge, 4.0 * s, p.hud_dark_bg);
        stroke_round_rect(rt, badge, 4.0 * s, p.hud_dark_border, 1.0);
        draw_mono_text(
            &st.d2d,
            rt,
            &badge_txt,
            badge,
            10.5 * s,
            FontWeight::Medium,
            Rgba::rgb(245, 247, 250),
            Align::Center,
        );
    } else {
        fill_rect(rt, FRect::new(0.0, 0.0, w as f32, h as f32), p.overlay_mask);
    }

    // Floating hint pill at top when no selection exists yet.
    if st.selection.is_none() {
        let mode_hint = match st.mode {
            CaptureMode::Normal => "拖选区域或单击窗口 · Enter 复制 · Esc 取消 · C 取色",
            CaptureMode::Scroll => "拖选要滚动截取的区域 · Esc 取消",
            CaptureMode::Ocr => "拖选要识别的文字区域 · Esc 取消",
            CaptureMode::Translate => "拖选要翻译的区域 · Esc 取消",
            CaptureMode::Record => "拖选要录制的区域或单击窗口 · 松开即录制 · Esc 取消",
        };
        let hw = st
            .d2d
            .measure_text_width(mode_hint, 12.0 * s, FontWeight::Medium)
            + 26.0 * s;
        let hh = 30.0 * s;
        let hx = (w as f32 - hw) * 0.5;
        let hy = 18.0 * s;
        let pill = FRect::new(hx, hy, hw, hh);
        fill_round_rect(rt, pill, 15.0 * s, p.hud_dark_bg);
        stroke_round_rect(rt, pill, 15.0 * s, p.hud_dark_border, 1.0);
        draw_text(
            &st.d2d,
            rt,
            mode_hint,
            pill,
            12.0 * s,
            FontWeight::Medium,
            Rgba::rgb(243, 244, 246),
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

    // Style C Precision Minimalist floating toolbar when selection is ready.
    if let Some(sel) = st.selection {
        if !matches!(st.drag, DragKind::Creating { .. }) && sel.w >= 10 && sel.h >= 10 {
            let has_undo = !st.annotations.is_empty();
            let (bar, btns) = compute_toolbar_layout(sel, st.vrect, s, has_undo);
            st.toolbar_rect = bar;
            st.btn_rects = btns;

            let bar_bg = if p.is_dark {
                Rgba::hex(0x1B1C20)
            } else {
                Rgba::hex(0xFFFFFF)
            };
            draw_shadow_card(rt, bar, 8.0 * s, bar_bg, p.border, p.shadow);

            // Hairline dividers between annotate / feature / action groups.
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
                            bar.y + 8.0 * s,
                            div_x,
                            bar.y + bar.h - 8.0 * s,
                            p.border,
                            1.0,
                        );
                    }
                }
            }

            let mut hovered_tip: Option<(&'static str, FRect)> = None;
            let btn_rad = 5.0 * s;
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
                    ToolbarAction::DrawMosaic => (
                        "",
                        Some(VecIcon::Mosaic),
                        if st.draw_tool == DrawTool::Mosaic {
                            BtnKind::ActiveSoft
                        } else {
                            BtnKind::Ghost
                        },
                    ),
                    ToolbarAction::Undo => ("", Some(VecIcon::Undo), BtnKind::Ghost),
                    ToolbarAction::Scroll => ("", Some(VecIcon::Scroll), BtnKind::Ghost),
                    ToolbarAction::Ocr => ("", Some(VecIcon::Ocr), BtnKind::Ghost),
                    ToolbarAction::Translate => ("", Some(VecIcon::Translate), BtnKind::Ghost),
                    ToolbarAction::Save => ("", Some(VecIcon::Save), BtnKind::Ghost),
                    ToolbarAction::Cancel => ("", Some(VecIcon::Close), BtnKind::Danger),
                    ToolbarAction::Copy => ("", Some(VecIcon::Check), BtnKind::Success),
                    ToolbarAction::PickColor(_) | ToolbarAction::PickWidth(_) => continue,
                };
                draw_button_with_radius(
                    &st.d2d, rt, &p, *r, label, icon, kind, hovered, s, btn_rad,
                );
                if hovered {
                    if let Some(tip) = toolbar_tooltip(*act) {
                        hovered_tip = Some((tip, *r));
                    }
                }
            }

            // Compact style popover bar: color + stroke width for Rect/Ellipse, or grain size for Mosaic.
            let style_kind = st
                .selected_annot
                .and_then(|idx| st.annotations.get(idx).map(|a| a.kind))
                .unwrap_or(st.draw_tool);
            let mut sub_bounds: Option<FRect> = None;
            if style_kind != DrawTool::None {
                let is_mosaic = style_kind == DrawTool::Mosaic;
                let sub_h = 28.0 * s;
                let sub_w = if is_mosaic { 116.0 * s } else { 196.0 * s };
                let sub_x = bar
                    .x
                    .clamp(8.0 * s, (st.vrect.w as f32 - sub_w - 8.0 * s).max(8.0 * s));
                let below = bar.y + bar.h + 5.0 * s;
                let sub_y = if below + sub_h <= st.vrect.h as f32 - 8.0 * s {
                    below
                } else {
                    (bar.y - sub_h - 5.0 * s).max(8.0 * s)
                };
                let sub = FRect::new(sub_x, sub_y, sub_w, sub_h);
                sub_bounds = Some(sub);
                draw_shadow_card(rt, sub, 7.0 * s, bar_bg, p.border, p.shadow);

                let active_color_idx = st
                    .selected_annot
                    .and_then(|idx| st.annotations.get(idx))
                    .and_then(|a| ANNOT_COLORS.iter().position(|c| *c == a.color))
                    .unwrap_or(st.color_idx);
                let active_width_idx = st
                    .selected_annot
                    .and_then(|idx| st.annotations.get(idx))
                    .and_then(|a| {
                        let table = if a.kind == DrawTool::Mosaic {
                            &MOSAIC_BLOCKS
                        } else {
                            &ANNOT_WIDTHS
                        };
                        table.iter().position(|w| (*w - a.width).abs() < 0.5)
                    })
                    .unwrap_or(st.width_idx);

                let cy = sub.y + sub.h * 0.5;
                let mut sx = sub.x + 12.0 * s;
                if is_mosaic {
                    draw_text(
                        &st.d2d,
                        rt,
                        "颗粒",
                        FRect::new(sub.x + 10.0 * s, sub.y, 32.0 * s, sub.h),
                        10.5 * s,
                        FontWeight::Medium,
                        p.text_secondary,
                        Align::Left,
                        false,
                    );
                    sx = sub.x + 50.0 * s;
                } else {
                    for (i, col) in ANNOT_COLORS.iter().enumerate() {
                        let hr = FRect::new(sx - 9.0 * s, cy - 9.0 * s, 18.0 * s, 18.0 * s);
                        if active_color_idx == i {
                            stroke_ellipse(rt, sx, cy, 7.5 * s, 7.5 * s, p.primary, 1.5);
                        }
                        fill_circle(rt, sx, cy, 5.2 * s, *col);
                        st.btn_rects.push((ToolbarAction::PickColor(i), hr));
                        sx += 20.0 * s;
                    }
                    draw_line(
                        rt,
                        sx - 5.0 * s,
                        sub.y + 6.0 * s,
                        sx - 5.0 * s,
                        sub.y + sub.h - 6.0 * s,
                        p.border,
                        1.0,
                    );
                    sx += 11.0 * s;
                }
                let dot_radii = [2.2 * s, 3.6 * s, 5.0 * s];
                for (i, rad) in dot_radii.iter().enumerate() {
                    let hr = FRect::new(sx - 10.0 * s, cy - 10.0 * s, 20.0 * s, 20.0 * s);
                    if active_width_idx == i {
                        fill_circle(rt, sx, cy, 8.5 * s, p.primary_bg);
                    }
                    fill_circle(
                        rt,
                        sx,
                        cy,
                        *rad,
                        if active_width_idx == i {
                            p.primary
                        } else {
                            p.text_secondary
                        },
                    );
                    st.btn_rects.push((ToolbarAction::PickWidth(i), hr));
                    sx += 22.0 * s;
                }
            }
            st.sub_bar_rect = sub_bounds;

            // Crisp floating dark tooltip on hovered toolbar icon.
            if let Some((tip, btn_r)) = hovered_tip {
                let tw = st.d2d.measure_text_width(tip, 10.5 * s, FontWeight::Medium) + 14.0 * s;
                let th = 22.0 * s;
                let tx = (btn_r.x + (btn_r.w - tw) * 0.5)
                    .clamp(6.0 * s, (w as f32 - tw - 6.0 * s).max(6.0 * s));
                let prefer_below = sub_bounds
                    .map(|sb| sb.y < bar.y)
                    .unwrap_or(false)
                    || bar.y < th + 10.0 * s;
                let ty = if prefer_below {
                    let below = bar.y + bar.h + 6.0 * s;
                    if let Some(sb) = sub_bounds {
                        if sb.y >= bar.y {
                            sb.y + sb.h + 5.0 * s
                        } else {
                            below
                        }
                    } else {
                        below
                    }
                } else {
                    bar.y - th - 6.0 * s
                };
                let tr = FRect::new(tx, ty, tw, th);
                fill_round_rect(rt, tr, 5.0 * s, p.hud_dark_bg);
                stroke_round_rect(rt, tr, 5.0 * s, p.hud_dark_border, 1.0);
                draw_text(
                    &st.d2d,
                    rt,
                    tip,
                    tr,
                    10.5 * s,
                    FontWeight::Medium,
                    Rgba::rgb(245, 247, 250),
                    Align::Center,
                    false,
                );
            }
        } else {
            st.toolbar_rect = FRect::new(0.0, 0.0, 0.0, 0.0);
            st.sub_bar_rect = None;
            st.btn_rects.clear();
        }
    } else {
        st.toolbar_rect = FRect::new(0.0, 0.0, 0.0, 0.0);
        st.sub_bar_rect = None;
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
                        DragKind::MovingAnnotation {
                            idx,
                            start_x,
                            start_y,
                            orig,
                        } => {
                            if let (Some(sel), Some(ann)) =
                                (st.selection, st.annotations.get_mut(idx))
                            {
                                let max_x = (sel.right() - orig.w).max(sel.x);
                                let max_y = (sel.bottom() - orig.h).max(sel.y);
                                ann.rect = ScreenRect {
                                    x: (orig.x + (x - start_x)).clamp(sel.x, max_x),
                                    y: (orig.y + (y - start_y)).clamp(sel.y, max_y),
                                    w: orig.w,
                                    h: orig.h,
                                };
                            }
                        }
                        DragKind::ResizingAnnotation {
                            idx,
                            corner,
                            start_x,
                            start_y,
                            orig,
                        } => {
                            if let (Some(sel), Some(ann)) =
                                (st.selection, st.annotations.get_mut(idx))
                            {
                                ann.rect = apply_annot_corner_resize(
                                    orig,
                                    corner,
                                    x - start_x,
                                    y - start_y,
                                    sel,
                                );
                            }
                        }
                    }
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            });
            apply_overlay_cursor(x, y);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let (sx, sy) = cursor_screen_pos();
                let local_xy = OVERLAY.with(|slot| {
                    slot.borrow()
                        .as_ref()
                        .map(|st| (sx - st.vrect.x, sy - st.vrect.y))
                });
                if let Some((lx, ly)) = local_xy {
                    apply_overlay_cursor(lx, ly);
                } else {
                    set_system_cursor(CursorKind::Arrow);
                }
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
                // Absorb clicks on toolbar gaps/dividers/sub-bar padding so they never wipe selection.
                if is_over_toolbar_chrome(st.toolbar_rect, st.sub_bar_rect, x as f32, y as f32) {
                    return (None, false);
                }
                if let Some(sel) = st.selection {
                    if let Some(h) = hit_test_resize(sel, x, y, st.scale) {
                        st.drag = DragKind::Resizing {
                            handle: h,
                            start_x: x,
                            start_y: y,
                            orig: sel,
                        };
                        return (None, true);
                    }
                    if let Some(sel_idx) = st.selected_annot {
                        if let Some(ann) = st.annotations.get(sel_idx).copied() {
                            if let Some(corner) = hit_test_annot_corner(ann.rect, x, y, st.scale) {
                                st.drag = DragKind::ResizingAnnotation {
                                    idx: sel_idx,
                                    corner,
                                    start_x: x,
                                    start_y: y,
                                    orig: ann.rect,
                                };
                                return (None, true);
                            }
                        }
                    }
                    if x >= sel.x && x < sel.right() && y >= sel.y && y < sel.bottom() {
                        if let Some(hit_idx) = hit_test_annotation(
                            &st.annotations,
                            st.selected_annot,
                            st.draw_tool,
                            x,
                            y,
                            st.scale,
                        ) {
                            let orig = st.annotations[hit_idx].rect;
                            st.selected_annot = Some(hit_idx);
                            st.drag = DragKind::MovingAnnotation {
                                idx: hit_idx,
                                start_x: x,
                                start_y: y,
                                orig,
                            };
                            unsafe {
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            return (None, true);
                        }
                        st.selected_annot = None;
                        if st.draw_tool != DrawTool::None {
                            st.drag = DragKind::Annotating {
                                kind: st.draw_tool,
                                start_x: x,
                                start_y: y,
                                cur_x: x,
                                cur_y: y,
                            };
                        } else {
                            st.drag = DragKind::Moving {
                                start_x: x,
                                start_y: y,
                                orig: sel,
                            };
                        }
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        return (None, true);
                    }
                }
                reset_annotation_state(
                    &mut st.draw_tool,
                    &mut st.annotations,
                    &mut st.selected_annot,
                );
                st.drag = DragKind::Creating {
                    start_x: x,
                    start_y: y,
                };
                st.selection = None;
                st.hovered_btn = None;
                st.toolbar_rect = FRect::new(0.0, 0.0, 0.0, 0.0);
                st.sub_bar_rect = None;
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
            } else {
                apply_overlay_cursor(x, y);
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
                    DragKind::Moving { .. }
                    | DragKind::Resizing { .. }
                    | DragKind::MovingAnnotation { .. }
                    | DragKind::ResizingAnnotation { .. } => {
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
                                    width: active_annot_width(kind, st.width_idx),
                                });
                                st.selected_annot = Some(st.annotations.len() - 1);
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
            let dispatched = was_creating && maybe_auto_dispatch_direct_mode();
            if !dispatched {
                apply_overlay_cursor(x, y);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_xy(lparam);
            let can_copy = OVERLAY.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|s| {
                        s.draw_tool == DrawTool::None
                            && !is_over_toolbar_chrome(
                                s.toolbar_rect,
                                s.sub_bar_rect,
                                x as f32,
                                y as f32,
                            )
                            && hit_test_annotation(
                                &s.annotations,
                                s.selected_annot,
                                s.draw_tool,
                                x,
                                y,
                                s.scale,
                            )
                            .is_none()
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
            let (x, y) = lparam_xy(lparam);
            let reset = OVERLAY.with(|slot| {
                let mut guard = slot.borrow_mut();
                if let Some(st) = guard.as_mut() {
                    if st.selection.is_some() {
                        reset_annotation_state(
                            &mut st.draw_tool,
                            &mut st.annotations,
                            &mut st.selected_annot,
                        );
                        st.drag = DragKind::None;
                        st.selection = None;
                        st.hovered_btn = None;
                        st.toolbar_rect = FRect::new(0.0, 0.0, 0.0, 0.0);
                        st.sub_bar_rect = None;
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
            } else {
                apply_overlay_cursor(x, y);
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
            } else if vk == VK_DELETE.0 || vk == VK_BACK.0 {
                OVERLAY.with(|slot| {
                    if let Some(st) = slot.borrow_mut().as_mut() {
                        if let Some(idx) = st.selected_annot.take() {
                            if idx < st.annotations.len() {
                                st.annotations.remove(idx);
                                unsafe {
                                    let _ = InvalidateRect(Some(hwnd), None, false);
                                }
                            }
                        }
                    }
                });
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
                        if let Some(sel) = st.selection {
                            if let Some(idx) = st.selected_annot {
                                if let Some(ann) = st.annotations.get_mut(idx) {
                                    let max_x = (sel.right() - ann.rect.w).max(sel.x);
                                    let max_y = (sel.bottom() - ann.rect.h).max(sel.y);
                                    ann.rect.x = (ann.rect.x + dx).clamp(sel.x, max_x);
                                    ann.rect.y = (ann.rect.y + dy).clamp(sel.y, max_y);
                                    unsafe {
                                        let _ = InvalidateRect(Some(hwnd), None, false);
                                    }
                                    return;
                                }
                            }
                            let mut next = sel;
                            next.x = (next.x + dx).clamp(0, st.vrect.w - next.w);
                            next.y = (next.y + dy).clamp(0, st.vrect.h - next.h);
                            translate_annotations(
                                &mut st.annotations,
                                next.x - sel.x,
                                next.y - sel.y,
                            );
                            st.selection = Some(next);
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

fn bake_mosaic_region(img: &mut ImageBuf, sel: ScreenRect, rect: ScreenRect, block_size: u32) {
    let w = img.width as i32;
    let h = img.height as i32;
    let origin_x = rect.x - sel.x;
    let origin_y = rect.y - sel.y;
    let rx0 = origin_x.clamp(0, w);
    let ry0 = origin_y.clamp(0, h);
    let rx1 = (rect.right() - sel.x).clamp(0, w);
    let ry1 = (rect.bottom() - sel.y).clamp(0, h);
    if rx1 <= rx0 || ry1 <= ry0 {
        return;
    }

    let bs = block_size.clamp(4, 64) as i32;
    let first_tx = (rx0 - origin_x).div_euclid(bs);
    let first_ty = (ry0 - origin_y).div_euclid(bs);
    let last_tx = (rx1 - 1 - origin_x).div_euclid(bs);
    let last_ty = (ry1 - 1 - origin_y).div_euclid(bs);

    for ty in first_ty..=last_ty {
        let y0 = (origin_y + ty * bs).max(ry0);
        let y1 = (origin_y + (ty + 1) * bs).min(ry1);
        for tx in first_tx..=last_tx {
            let x0 = (origin_x + tx * bs).max(rx0);
            let x1 = (origin_x + (tx + 1) * bs).min(rx1);
            let mut sum_b: u64 = 0;
            let mut sum_g: u64 = 0;
            let mut sum_r: u64 = 0;
            let mut cnt: u64 = 0;
            for py in y0..y1 {
                let row = (py * w) as usize;
                for px in x0..x1 {
                    let i = (row + px as usize) * 4;
                    sum_b += img.bgra[i] as u64;
                    sum_g += img.bgra[i + 1] as u64;
                    sum_r += img.bgra[i + 2] as u64;
                    cnt += 1;
                }
            }
            if cnt == 0 {
                continue;
            }
            let avg_b = (sum_b / cnt) as u8;
            let avg_g = (sum_g / cnt) as u8;
            let avg_r = (sum_r / cnt) as u8;
            for py in y0..y1 {
                let row = (py * w) as usize;
                for px in x0..x1 {
                    let i = (row + px as usize) * 4;
                    img.bgra[i] = avg_b;
                    img.bgra[i + 1] = avg_g;
                    img.bgra[i + 2] = avg_r;
                    img.bgra[i + 3] = 255;
                }
            }
        }
    }
}

/// Anti-aliased SDF stroke rasterizer + pixel-block mosaic baker for copied/saved captures.
fn bake_annotations(img: &mut ImageBuf, sel: ScreenRect, anns: &[Annotation]) {
    let w = img.width as i32;
    let h = img.height as i32;
    for ann in anns {
        if ann.kind == DrawTool::Mosaic {
            let bs = ann.width.round().clamp(4.0, 64.0) as u32;
            bake_mosaic_region(img, sel, ann.rect, bs);
            continue;
        }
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
                    DrawTool::Mosaic | DrawTool::None => continue,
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
        let mut selected = Some(0);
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

        reset_annotation_state(&mut tool, &mut anns, &mut selected);

        assert_eq!(tool, DrawTool::None);
        assert!(anns.is_empty());
        assert_eq!(selected, None);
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

    #[test]
    fn hit_test_resize_covers_corners_and_full_border_edges() {
        let sel = ScreenRect {
            x: 100,
            y: 80,
            w: 300,
            h: 200,
        };
        // Corners take priority
        assert_eq!(hit_test_resize(sel, 100, 80, 1.0), Some(0));
        assert_eq!(hit_test_resize(sel, 400, 80, 1.0), Some(2));
        assert_eq!(hit_test_resize(sel, 400, 280, 1.0), Some(4));
        assert_eq!(hit_test_resize(sel, 100, 280, 1.0), Some(6));
        // Arbitrary points along all 4 border edges (not just midpoints!)
        assert_eq!(hit_test_resize(sel, 160, 82, 1.0), Some(1)); // top
        assert_eq!(hit_test_resize(sel, 330, 278, 1.0), Some(5)); // bottom
        assert_eq!(hit_test_resize(sel, 398, 135, 1.0), Some(3)); // right
        assert_eq!(hit_test_resize(sel, 102, 220, 1.0), Some(7)); // left
        // Interior returns None (so Grab/Annotate wins)
        assert_eq!(hit_test_resize(sel, 200, 180, 1.0), None);
        // Far outside returns None (so Crosshair wins)
        assert_eq!(hit_test_resize(sel, 50, 50, 1.0), None);
    }

    #[test]
    fn toolbar_chrome_guard_protects_gaps_and_sub_bar() {
        let tb = FRect::new(100.0, 300.0, 260.0, 36.0);
        let sub = Some(FRect::new(100.0, 341.0, 196.0, 28.0));
        assert!(is_over_toolbar_chrome(tb, sub, 150.0, 318.0));
        assert!(is_over_toolbar_chrome(tb, sub, 140.0, 355.0));
        assert!(!is_over_toolbar_chrome(tb, sub, 50.0, 50.0));
        assert!(!is_over_toolbar_chrome(
            FRect::new(0.0, 0.0, 0.0, 0.0),
            None,
            0.0,
            0.0
        ));
    }

    #[test]
    fn hit_test_annotation_supports_moving_boxes_ellipses_and_mosaics() {
        let anns = vec![
            Annotation {
                kind: DrawTool::Rect,
                rect: ScreenRect {
                    x: 100,
                    y: 100,
                    w: 140,
                    h: 90,
                },
                color: ANNOT_COLORS[0],
                width: 2.5,
            },
            Annotation {
                kind: DrawTool::Mosaic,
                rect: ScreenRect {
                    x: 300,
                    y: 120,
                    w: 80,
                    h: 50,
                },
                color: ANNOT_COLORS[0],
                width: 10.0,
            },
        ];

        // Selected Rect hits anywhere inside AND along its border even while DrawTool::Rect is active
        assert_eq!(
            hit_test_annotation(&anns, Some(0), DrawTool::Rect, 170, 145, 1.0),
            Some(0)
        );
        // Unselected Rect hits generously along its border while drawing another tool (e.g. Mosaic)
        assert_eq!(
            hit_test_annotation(&anns, None, DrawTool::Mosaic, 100, 145, 1.0),
            Some(0)
        );
        // Hollow interior of unselected Rect stays free when drawing Mosaic inside it
        assert_eq!(
            hit_test_annotation(&anns, None, DrawTool::Mosaic, 170, 145, 1.0),
            None
        );
        // Mosaic is solid and always hits anywhere inside
        assert_eq!(
            hit_test_annotation(&anns, None, DrawTool::Rect, 340, 145, 1.0),
            Some(1)
        );
    }

    #[test]
    fn bake_annotations_averages_pixels_into_mosaic_blocks() {
        // 40x40 alternating black/white pixel checkerboard
        let mut bgra = vec![0u8; 40 * 40 * 4];
        for y in 0..40 {
            for x in 0..40 {
                let v = if (x + y) % 2 == 0 { 250u8 } else { 10u8 };
                let i = (y * 40 + x) * 4;
                bgra[i] = v;
                bgra[i + 1] = v;
                bgra[i + 2] = v;
                bgra[i + 3] = 255;
            }
        }
        let mut img = ImageBuf {
            width: 40,
            height: 40,
            bgra,
        };
        let sel = ScreenRect {
            x: 10,
            y: 10,
            w: 40,
            h: 40,
        };
        let anns = vec![Annotation {
            kind: DrawTool::Mosaic,
            rect: ScreenRect {
                x: 20,
                y: 20,
                w: 20,
                h: 20,
            },
            color: ANNOT_COLORS[0],
            width: 10.0,
        }];

        bake_annotations(&mut img, sel, &anns);

        // Inside the mosaic block (local 10..30), alternating 250/10 averages to ~130 uniformly.
        let p1 = img.pixel_rgb(12, 12);
        let p2 = img.pixel_rgb(15, 16);
        assert_eq!(p1, p2);
        assert!((125..=135).contains(&p1.0), "expected ~130 avg, got {p1:?}");
        // Outside the mosaic block (local 2,2), original checkerboard pixel stays intact (250).
        assert_eq!(img.pixel_rgb(2, 2), (250, 250, 250));
    }
}
