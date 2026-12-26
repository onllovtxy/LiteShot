use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::{
    LoadCursorW, SetCursor, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS,
    IDC_SIZENWSE, IDC_SIZEWE,
};

pub const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

/// Semantic cursor roles mapped directly to Windows system default cursors (`IDC_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CursorKind {
    Arrow,
    Hand,
    Crosshair,
    Move,
    ResizeEW,
    ResizeNS,
    ResizeNWSE,
    ResizeNESW,
}

fn system_cursor_resource(kind: CursorKind) -> PCWSTR {
    match kind {
        CursorKind::Arrow => IDC_ARROW,
        CursorKind::Hand => IDC_HAND,
        CursorKind::Crosshair => IDC_CROSS,
        CursorKind::Move => IDC_SIZEALL,
        CursorKind::ResizeEW => IDC_SIZEWE,
        CursorKind::ResizeNS => IDC_SIZENS,
        CursorKind::ResizeNWSE => IDC_SIZENWSE,
        CursorKind::ResizeNESW => IDC_SIZENESW,
    }
}

/// Applies the Windows system cursor for `kind`.
pub fn set_system_cursor(kind: CursorKind) {
    unsafe {
        if let Ok(handle) = LoadCursorW(None, system_cursor_resource(kind)) {
            let _ = SetCursor(Some(handle));
        }
    }
}

/// Registers one-shot `WM_MOUSELEAVE` delivery for `hwnd` so hover visuals clear cleanly.
pub fn track_mouse_leave(hwnd: HWND) {
    unsafe {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        let _ = TrackMouseEvent(&mut tme);
    }
}

#[cfg(test)]
mod tests {
    use super::{system_cursor_resource, CursorKind};
    use windows::Win32::UI::WindowsAndMessaging::LoadCursorW;

    #[test]
    fn all_cursor_kinds_load_valid_windows_system_cursors() {
        let kinds = [
            CursorKind::Arrow,
            CursorKind::Hand,
            CursorKind::Crosshair,
            CursorKind::Move,
            CursorKind::ResizeEW,
            CursorKind::ResizeNS,
            CursorKind::ResizeNWSE,
            CursorKind::ResizeNESW,
        ];
        for kind in kinds {
            let hcur = unsafe { LoadCursorW(None, system_cursor_resource(kind)) }
                .unwrap_or_else(|e| panic!("LoadCursorW failed for {kind:?}: {e:?}"));
            assert!(!hcur.0.is_null(), "{kind:?} returned null system cursor");
        }
    }
}
