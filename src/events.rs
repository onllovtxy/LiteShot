use crate::config::AppConfig;
use crate::image_buf::{ImageBuf, ScreenRect};
use crate::ocr::OcrOutput;
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_EVENT: u32 = WM_APP + 41;
pub const WM_APP_TRAY: u32 = WM_APP + 42;
pub const WM_APP_SCROLL_UPDATE: u32 = WM_APP + 43;
pub const WM_APP_OCR_DONE: u32 = WM_APP + 44;
pub const WM_APP_TRANSLATE_DONE: u32 = WM_APP + 45;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    Normal,
    Scroll,
    Ocr,
    Translate,
    Record,
}

pub enum AppEvent {
    StartCapture(CaptureMode),
    RegionCaptured {
        mode: CaptureMode,
        image: ImageBuf,
        rect: ScreenRect,
    },
    SaveImage(ImageBuf),
    CopyImage(ImageBuf),
    OpenOcr(ImageBuf),
    OpenTranslateText(String),
    OpenTranslateFromImage(ImageBuf),
    OpenStandaloneTranslate,
    StartRecording(ScreenRect),
    ConfigUpdated(AppConfig),
    ConfigApiUpdated(AppConfig),
    PauseHotkeys(bool),
    ShowToast(String),
    ScrollSessionClosed,
    OverlayClosed,
    RecordingFinished {
        path: Option<String>,
        error: Option<String>,
        cancelled: bool,
    },
}

struct EventBus {
    hwnd: isize,
    queue: Vec<AppEvent>,
}

static BUS: OnceLock<Mutex<EventBus>> = OnceLock::new();

pub fn init_bus(hwnd: HWND) {
    let bus = BUS.get_or_init(|| {
        Mutex::new(EventBus {
            hwnd: 0,
            queue: Vec::new(),
        })
    });
    if let Ok(mut guard) = bus.lock() {
        guard.hwnd = hwnd.0 as isize;
    }
}

pub fn post_event(evt: AppEvent) {
    if let Some(bus) = BUS.get() {
        let target = if let Ok(mut guard) = bus.lock() {
            guard.queue.push(evt);
            guard.hwnd
        } else {
            return;
        };
        if target != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(target as *mut _)),
                    WM_APP_EVENT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

pub fn drain_events() -> Vec<AppEvent> {
    if let Some(bus) = BUS.get() {
        if let Ok(mut guard) = bus.lock() {
            return std::mem::take(&mut guard.queue);
        }
    }
    Vec::new()
}

pub struct OcrDoneMsg {
    pub seq: u64,
    pub result: Result<OcrOutput, String>,
}

pub struct TranslateDoneMsg {
    pub seq: u64,
    pub result: Result<(String, String), String>,
}
