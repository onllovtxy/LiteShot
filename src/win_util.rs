use crate::config::{HOTKEY_ACTION_COUNT, HOTKEY_SLOT_COUNT};
use crate::image_buf::ScreenRect;
use std::mem::size_of;
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmGetWindowAttribute, DwmSetWindowAttribute,
    DWMWA_CAPTION_COLOR, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromRect, ScreenToClient, HBRUSH, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    IsWindowEnabled, RegisterHotKey, SendInput, UnregisterHotKey, HOT_KEY_MODIFIERS, INPUT,
    INPUT_0, INPUT_MOUSE, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, VK_F1, VK_F10, VK_F11, VK_F12, VK_F2, VK_F3, VK_F4, VK_F5,
    VK_F6, VK_F7, VK_F8, VK_F9, VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6,
    VK_OEM_7, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_SNAPSHOT, VK_SPACE,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChildWindowFromPointEx, EnumWindows, GetAncestor, GetCursorPos, GetForegroundWindow,
    GetTopWindow, GetWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassExW, SetCursorPos,
    SetForegroundWindow, SetWindowDisplayAffinity, CS_HREDRAW, CS_VREDRAW, CWP_SKIPDISABLED,
    CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, GA_ROOT, GWL_EXSTYLE, GW_HWNDNEXT, HICON, IDC_ARROW,
    SW_SHOWNORMAL, WDA_EXCLUDEFROMCAPTURE, WM_MOUSEWHEEL, WNDCLASSEXW, WNDPROC, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

const HOTKEY_ID_BASE: i32 = 1001;
const HOTKEY_ID_STRIDE: i32 = 10;

/// Stable Win32 hotkey ID for one of the up to three slots of an action.
pub const fn hotkey_id(action: usize, slot: usize) -> i32 {
    HOTKEY_ID_BASE + (action as i32) * HOTKEY_ID_STRIDE + slot as i32
}

/// Map a WM_HOTKEY id back to its action index (0..5).
pub fn hotkey_action_from_id(id: i32) -> Option<usize> {
    let offset = id.checked_sub(HOTKEY_ID_BASE)?;
    if offset < 0 {
        return None;
    }
    let action = (offset / HOTKEY_ID_STRIDE) as usize;
    let slot = offset % HOTKEY_ID_STRIDE;
    (action < HOTKEY_ACTION_COUNT && slot >= 0 && slot < HOTKEY_SLOT_COUNT as i32).then_some(action)
}

pub const TRAY_ICON_ID: u32 = 1;

pub fn register_window_class(class_name: PCWSTR, wnd_proc: WNDPROC, cursor: PCWSTR) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: wnd_proc,
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, cursor).unwrap_or_default(),
            hbrBackground: HBRUSH::default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    }
}

pub fn register_window_class_default(class_name: PCWSTR, wnd_proc: WNDPROC) {
    register_window_class(class_name, wnd_proc, IDC_ARROW);
}

pub fn dpi_scale_for_window(hwnd: HWND) -> f32 {
    unsafe {
        let dpi = if hwnd.0.is_null() {
            GetDpiForSystem()
        } else {
            let d = GetDpiForWindow(hwnd);
            if d == 0 {
                GetDpiForSystem()
            } else {
                d
            }
        };
        (dpi as f32 / 96.0).max(1.0)
    }
}

pub fn enable_dark_titlebar(hwnd: HWND, dark: bool) {
    let val: BOOL = dark.into();
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &val as *const _ as *const _,
            size_of::<BOOL>() as u32,
        );
    }
}

pub fn enable_rounded_corners(hwnd: HWND) {
    let pref = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as *const _,
            size_of::<u32>() as u32,
        );
    }
}

pub fn set_caption_color(hwnd: HWND, colorref: u32) {
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            &colorref as *const _ as *const _,
            size_of::<u32>() as u32,
        );
    }
}

pub fn extend_frame_top_1px(hwnd: HWND) {
    let margins = MARGINS {
        cxLeftWidth: 0,
        cxRightWidth: 0,
        cyTopHeight: 1,
        cyBottomHeight: 0,
    };
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    }
}

const RUN_KEY_PATH: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE_NAME: PCWSTR = w!("LiteShot");

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY_PATH,
            Some(0),
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut data_len = 0u32;
        let ok = RegQueryValueExW(hkey, RUN_VALUE_NAME, None, None, None, Some(&mut data_len))
            .is_ok()
            && data_len > 0;
        let _ = RegCloseKey(hkey);
        ok
    }
}

pub fn set_autostart_enabled(enabled: bool) -> Result<(), String> {
    unsafe {
        let mut hkey = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY_PATH,
            Some(0),
            KEY_SET_VALUE,
            &mut hkey,
        )
        .ok()
        .map_err(|e| format!("打开开机启动项失败：{e}"))?;
        let res = if enabled {
            let exe = std::env::current_exe().map_err(|e| format!("获取程序路径失败：{e}"))?;
            let cmd = format!("\"{}\" --autostart", exe.to_string_lossy());
            let wide = wide_null(&cmd);
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            RegSetValueExW(hkey, RUN_VALUE_NAME, Some(0), REG_SZ, Some(bytes))
                .ok()
                .map_err(|e| format!("写入开机启动项失败：{e}"))
        } else {
            let _ = RegDeleteValueW(hkey, RUN_VALUE_NAME);
            Ok(())
        };
        let _ = RegCloseKey(hkey);
        res
    }
}

pub fn exclude_from_capture(hwnd: HWND) -> bool {
    unsafe {
        if let Err(err) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
            crate::log_warn!("SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed: {err}");
            false
        } else {
            true
        }
    }
}

/// Returns the work area (excluding taskbar) of the monitor nearest to `rect`.
pub fn monitor_work_area_for_rect(rect: ScreenRect) -> ScreenRect {
    unsafe {
        let r = RECT {
            left: rect.x,
            top: rect.y,
            right: rect.right(),
            bottom: rect.bottom(),
        };
        let hmon = MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let w = mi.rcWork;
            return ScreenRect {
                x: w.left,
                y: w.top,
                w: (w.right - w.left).max(1),
                h: (w.bottom - w.top).max(1),
            };
        }
    }
    crate::image_buf::virtual_screen_rect()
}

pub fn cursor_screen_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

/// Returns the current foreground window when it belongs to another process.
/// Used to restore focus after our transient capture overlay closes.
pub fn external_foreground_window() -> Option<HWND> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (pid != 0 && pid != GetCurrentProcessId()).then_some(hwnd)
    }
}

/// Finds the topmost visible, enabled, non-cloaked external window under `(screen_x, screen_y)`,
/// skipping our own process's windows and click-through layered overlays.
pub fn find_external_window_at(screen_x: i32, screen_y: i32) -> Option<HWND> {
    unsafe {
        let my_pid = GetCurrentProcessId();
        let pass_through = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        let mut current = GetTopWindow(None).ok();
        while let Some(hwnd) = current {
            if hwnd.0.is_null() {
                break;
            }
            let next = GetWindow(hwnd, GW_HWNDNEXT).ok();
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0
                && pid != my_pid
                && IsWindowVisible(hwnd).as_bool()
                && IsWindowEnabled(hwnd).as_bool()
                && !IsIconic(hwnd).as_bool()
            {
                let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                if (ex & pass_through) != pass_through {
                    let mut bounds = RECT::default();
                    if GetWindowRect(hwnd, &mut bounds).is_ok()
                        && screen_x >= bounds.left
                        && screen_x < bounds.right
                        && screen_y >= bounds.top
                        && screen_y < bounds.bottom
                    {
                        let mut cloaked = 0u32;
                        let is_cloaked = DwmGetWindowAttribute(
                            hwnd,
                            windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
                            &mut cloaked as *mut _ as *mut _,
                            size_of::<u32>() as u32,
                        )
                        .is_ok()
                            && cloaked != 0;
                        if !is_cloaked {
                            let root = GetAncestor(hwnd, GA_ROOT);
                            return Some(if root.0.is_null() { hwnd } else { root });
                        }
                    }
                }
            }
            current = next;
        }
        None
    }
}

/// Activates the top-level window under a screen point (skipping our own windows).
/// Long-screenshot scrolling needs this target to own keyboard/mouse focus so that
/// physical wheel gestures and injected wheel messages reach the selected app.
pub fn focus_window_at(screen_x: i32, screen_y: i32) -> bool {
    let Some(target) = find_external_window_at(screen_x, screen_y) else {
        return false;
    };
    unsafe { SetForegroundWindow(target).as_bool() }
}

/// Dispatches a vertical `WM_MOUSEWHEEL` directly to the deepest child window underneath
/// `(screen_x, screen_y)` without moving the user's cursor. `delta` follows Win32 convention
/// (negative = scroll down, e.g. `-120` for one notch).
pub fn post_wheel_scroll(screen_x: i32, screen_y: i32, delta: i32) -> bool {
    let Some(top) = find_external_window_at(screen_x, screen_y) else {
        return false;
    };
    unsafe {
        let screen_pt = POINT {
            x: screen_x,
            y: screen_y,
        };
        let mut target = top;
        for _ in 0..32 {
            let mut client_pt = screen_pt;
            if !ScreenToClient(target, &mut client_pt).as_bool() {
                break;
            }
            let child = ChildWindowFromPointEx(
                target,
                client_pt,
                CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
            );
            if child.0.is_null() || child == target {
                break;
            }
            target = child;
        }
        let wparam = WPARAM(((delta.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16) as usize) << 16);
        let lparam = LPARAM(
            (((screen_y as i16 as u16 as u32) << 16) | (screen_x as i16 as u16 as u32)) as isize,
        );
        PostMessageW(Some(target), WM_MOUSEWHEEL, wparam, lparam).is_ok()
    }
}

/// Hardware-level wheel fallback via `SendInput`. Only moves the cursor when `move_cursor`
/// is true so callers can avoid hijacking the pointer when hovering control UI or steering.
pub fn send_wheel_input(screen_x: i32, screen_y: i32, delta: i32, move_cursor: bool) -> bool {
    unsafe {
        if move_cursor {
            let _ = SetCursorPos(screen_x, screen_y);
        }
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: delta as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let sent = SendInput(&[input], size_of::<INPUT>() as i32);
        if sent == 0 {
            crate::log_warn!("SendInput wheel failed at ({screen_x},{screen_y}) delta={delta}");
            false
        } else {
            true
        }
    }
}

pub fn add_tray_icon(hwnd: HWND, icon: HICON, callback_msg: u32, tip: &str) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: callback_msg,
        hIcon: icon,
        ..Default::default()
    };
    let tip_u16: Vec<u16> = tip.encode_utf16().collect();
    let len = tip_u16.len().min(nid.szTip.len() - 1);
    nid.szTip[..len].copy_from_slice(&tip_u16[..len]);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

pub fn update_tray_icon(hwnd: HWND, icon: HICON, tip: &str) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_ICON | NIF_TIP,
        hIcon: icon,
        ..Default::default()
    };
    let tip_u16: Vec<u16> = tip.encode_utf16().collect();
    let len = tip_u16.len().min(nid.szTip.len() - 1);
    nid.szTip[..len].copy_from_slice(&tip_u16[..len]);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

pub fn remove_tray_icon(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

pub fn parse_hotkey(spec: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut vk: Option<u32> = None;
    for raw in trimmed.split('+') {
        let tok = raw.trim().to_ascii_uppercase();
        match tok.as_str() {
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "ALT" => mods |= MOD_ALT,
            "SHIFT" => mods |= MOD_SHIFT,
            "WIN" | "SUPER" => mods |= MOD_WIN,
            "F1" => vk = Some(VK_F1.0 as u32),
            "F2" => vk = Some(VK_F2.0 as u32),
            "F3" => vk = Some(VK_F3.0 as u32),
            "F4" => vk = Some(VK_F4.0 as u32),
            "F5" => vk = Some(VK_F5.0 as u32),
            "F6" => vk = Some(VK_F6.0 as u32),
            "F7" => vk = Some(VK_F7.0 as u32),
            "F8" => vk = Some(VK_F8.0 as u32),
            "F9" => vk = Some(VK_F9.0 as u32),
            "F10" => vk = Some(VK_F10.0 as u32),
            "F11" => vk = Some(VK_F11.0 as u32),
            "F12" => vk = Some(VK_F12.0 as u32),
            "PRTSC" | "PRINTSCREEN" => vk = Some(VK_SNAPSHOT.0 as u32),
            "SPACE" => vk = Some(VK_SPACE.0 as u32),
            "`" | "TILDE" => vk = Some(VK_OEM_3.0 as u32),
            "-" => vk = Some(VK_OEM_MINUS.0 as u32),
            "=" => vk = Some(VK_OEM_PLUS.0 as u32),
            "[" => vk = Some(VK_OEM_4.0 as u32),
            "]" => vk = Some(VK_OEM_6.0 as u32),
            "\\" => vk = Some(VK_OEM_5.0 as u32),
            ";" => vk = Some(VK_OEM_1.0 as u32),
            "'" => vk = Some(VK_OEM_7.0 as u32),
            "," => vk = Some(VK_OEM_COMMA.0 as u32),
            "." => vk = Some(VK_OEM_PERIOD.0 as u32),
            "/" => vk = Some(VK_OEM_2.0 as u32),
            s if s.len() == 1 => {
                let ch = s.as_bytes()[0];
                if ch.is_ascii_alphanumeric() {
                    vk = Some(ch as u32);
                }
            }
            _ => return None,
        }
    }
    vk.map(|k| (mods | MOD_NOREPEAT, k))
}

pub fn format_vk_hotkey(ctrl: bool, alt: bool, shift: bool, win: bool, vk: u32) -> Option<String> {
    let is_fn_or_prtsc = matches!(vk, 0x70..=0x7B | 0x2C);
    // Require at least one modifier for regular keys so users don't hijack typing 'A' or 'Space'.
    if !is_fn_or_prtsc && !ctrl && !alt && !win && !shift {
        return None;
    }
    let key = match vk {
        0x41..=0x5A | 0x30..=0x39 => format!("{}", (vk as u8) as char),
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        0x2C => "PrtSc".to_string(),
        0x20 => "Space".to_string(),
        0xC0 => "`".to_string(),
        0xBD => "-".to_string(),
        0xBB => "=".to_string(),
        0xDB => "[".to_string(),
        0xDD => "]".to_string(),
        0xDC => "\\".to_string(),
        0xBA => ";".to_string(),
        0xDE => "'".to_string(),
        0xBC => ",".to_string(),
        0xBE => ".".to_string(),
        0xBF => "/".to_string(),
        _ => return None,
    };
    let mut parts = Vec::new();
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    if win {
        parts.push("Win");
    }
    parts.push(&key);
    Some(parts.join("+"))
}

pub fn register_app_hotkey(hwnd: HWND, id: i32, spec: &str) -> bool {
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), id);
        if spec.trim().is_empty() {
            return true;
        }
        if let Some((mods, vk)) = parse_hotkey(spec) {
            return RegisterHotKey(Some(hwnd), id, mods, vk).is_ok();
        }
        false
    }
}

pub fn unregister_app_hotkeys(hwnd: HWND) {
    unsafe {
        for action in 0..HOTKEY_ACTION_COUNT {
            for slot in 0..HOTKEY_SLOT_COUNT {
                let _ = UnregisterHotKey(Some(hwnd), hotkey_id(action, slot));
            }
        }
    }
}

pub fn open_folder(path: &str) {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

pub fn current_process_ram_mb() -> f32 {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        if GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
        .is_ok()
        {
            pmc.WorkingSetSize as f32 / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }
}

/// Enumerates visible top-level window bounds (excluding our own PID) for smart hover snap.
pub fn collect_window_rects(virtual_bounds: ScreenRect) -> Vec<ScreenRect> {
    struct Ctx {
        rects: Vec<ScreenRect>,
        my_pid: u32,
        bounds: ScreenRect,
    }
    extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let ctx = &mut *(lparam.0 as *mut Ctx);
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return true.into();
            }
            let mut pid = 0u32;
            windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == ctx.my_pid {
                return true.into();
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW.0) != 0 {
                return true.into();
            }
            // Skip cloaked UWP/desktop ghost windows.
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(
                hwnd,
                windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
                &mut cloaked as *mut _ as *mut _,
                size_of::<u32>() as u32,
            );
            if cloaked != 0 {
                return true.into();
            }
            let mut r = RECT::default();
            let got = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut r as *mut _ as *mut _,
                size_of::<RECT>() as u32,
            )
            .is_ok();
            if !got && GetWindowRect(hwnd, &mut r).is_err() {
                return true.into();
            }
            let sr = ScreenRect {
                x: r.left,
                y: r.top,
                w: r.right - r.left,
                h: r.bottom - r.top,
            }
            .clamp_to(ctx.bounds);
            if sr.w >= 48 && sr.h >= 36 {
                ctx.rects.push(sr);
            }
            true.into()
        }
    }
    let mut ctx = Ctx {
        rects: Vec::new(),
        my_pid: std::process::id(),
        bounds: virtual_bounds,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
    }
    ctx.rects
}

pub fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn read_window_text(hwnd: HWND) -> String {
    unsafe {
        let len = windows::Win32::UI::WindowsAndMessaging::GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let got = windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..got as usize])
    }
}

pub fn set_window_text(hwnd: HWND, text: &str) {
    let w = wide_null(text);
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_custom_hotkeys() {
        assert!(parse_hotkey("Ctrl+Alt+A").is_some());
        assert!(parse_hotkey("Win+Shift+S").is_some());
        assert!(parse_hotkey("F1").is_some());
        assert!(parse_hotkey("PrtSc").is_some());
        assert!(parse_hotkey("").is_none());

        assert_eq!(
            format_vk_hotkey(true, true, false, false, b'Q' as u32),
            Some("Ctrl+Alt+Q".to_string())
        );
        assert_eq!(
            format_vk_hotkey(false, true, false, false, 0x70),
            Some("Alt+F1".to_string())
        );
        assert_eq!(
            format_vk_hotkey(false, false, false, false, 0x70),
            Some("F1".to_string())
        );
        assert_eq!(
            format_vk_hotkey(false, false, false, false, b'A' as u32),
            None
        );
        assert_eq!(
            format_vk_hotkey(false, false, true, true, b'S' as u32),
            Some("Shift+Win+S".to_string())
        );
        assert_eq!(
            format_vk_hotkey(true, true, true, false, b'Q' as u32),
            Some("Ctrl+Alt+Shift+Q".to_string())
        );
    }

    #[test]
    fn hotkey_ids_map_to_actions_and_slots() {
        for action in 0..HOTKEY_ACTION_COUNT {
            for slot in 0..HOTKEY_SLOT_COUNT {
                assert_eq!(hotkey_action_from_id(hotkey_id(action, slot)), Some(action));
            }
        }
        assert_eq!(hotkey_action_from_id(9999), None);
        assert_eq!(hotkey_action_from_id(HOTKEY_ID_BASE - 1), None);
        assert_eq!(hotkey_action_from_id(HOTKEY_ID_BASE + 3), None);
    }
}
