use crate::image_buf::ScreenRect;
use std::mem::size_of;
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, SendInput, UnregisterHotKey, HOT_KEY_MODIFIERS, INPUT, INPUT_0, INPUT_MOUSE,
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    VK_F1, VK_F10, VK_F11, VK_F12, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9,
    VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7, VK_OEM_COMMA,
    VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_SNAPSHOT, VK_SPACE,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetCursorPos, GetWindowLongW, GetWindowRect, IsIconic, IsWindowVisible,
    LoadCursorW, RegisterClassExW, SetCursorPos, SetWindowDisplayAffinity, GWL_EXSTYLE,
    HICON, IDC_ARROW, SW_SHOWNORMAL, WDA_EXCLUDEFROMCAPTURE, WNDCLASSEXW, WNDPROC,
    WS_EX_TOOLWINDOW,
};

pub const HOTKEY_CAPTURE: i32 = 1001;
pub const HOTKEY_SCROLL: i32 = 1002;
pub const HOTKEY_OCR: i32 = 1003;
pub const HOTKEY_TRANSLATE: i32 = 1004;
pub const HOTKEY_TRANSLATE_WIN: i32 = 1005;

pub const TRAY_ICON_ID: u32 = 1;

pub fn register_window_class(class_name: PCWSTR, wnd_proc: WNDPROC, cursor: PCWSTR) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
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

pub fn exclude_from_capture(hwnd: HWND) {
    unsafe {
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
    }
}

pub fn cursor_screen_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

pub fn send_wheel_scroll(screen_x: i32, screen_y: i32, notches: i32) {
    unsafe {
        let _ = SetCursorPos(screen_x, screen_y);
        let delta = (-120 * notches.max(1)) as u32;
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: delta,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let _ = SendInput(&[input], size_of::<INPUT>() as i32);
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
        for id in [
            HOTKEY_CAPTURE,
            HOTKEY_SCROLL,
            HOTKEY_OCR,
            HOTKEY_TRANSLATE,
            HOTKEY_TRANSLATE_WIN,
        ] {
            let _ = UnregisterHotKey(Some(hwnd), id);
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
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(
            hwnd,
            PCWSTR(w.as_ptr()),
        );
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

        assert_eq!(format_vk_hotkey(true, true, false, false, b'Q' as u32), Some("Ctrl+Alt+Q".to_string()));
        assert_eq!(format_vk_hotkey(false, true, false, false, 0x70), Some("Alt+F1".to_string()));
        assert_eq!(format_vk_hotkey(false, false, false, false, 0x70), Some("F1".to_string()));
        assert_eq!(format_vk_hotkey(false, false, false, false, b'A' as u32), None);
        assert_eq!(format_vk_hotkey(false, false, true, true, b'S' as u32), Some("Shift+Win+S".to_string()));
    }
}
