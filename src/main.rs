#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod cursor;
mod d2d;
mod events;
mod icon;
mod image_buf;
mod logging;
mod main_window;
mod ocr;
mod ocr_window;
mod overlay;
mod recorder;
mod scroll_ui;
mod stitch;
mod theme;
mod translate;
mod translate_window;
mod win_util;

use crate::config::{AppConfig, HOTKEY_ACTION_COUNT, HOTKEY_SLOT_COUNT};
use crate::events::{drain_events, init_bus, AppEvent, CaptureMode, WM_APP_EVENT, WM_APP_TRAY};
use crate::icon::create_app_hicon;
use crate::image_buf::{copy_image_to_clipboard, default_filename, ImageBuf};
use crate::main_window::{
    create_main_window, hide_main_window, show_main_window, show_toast, sync_config,
};
use crate::ocr::recognize_image;
use crate::ocr_window::{open_ocr_window, update_ocr_theme};
use crate::overlay::start_overlay;
use crate::scroll_ui::start_scroll_session;
use crate::translate_window::{open_translate_window, update_translate_theme};
use crate::win_util::{
    add_tray_icon, cursor_screen_pos, hotkey_action_from_id, hotkey_id, register_app_hotkey,
    register_window_class_default, remove_tray_icon, unregister_app_hotkeys, update_tray_icon,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::thread;
use windows::core::w;
use windows::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_SINGLETHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetMessageW, PostQuitMessage, SetForegroundWindow, TrackPopupMenu, TranslateMessage, HICON,
    HWND_MESSAGE, MF_SEPARATOR, MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
    WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP,
};

const MENU_CAPTURE: usize = 1;
const MENU_SCROLL: usize = 2;
const MENU_OCR: usize = 3;
const MENU_TRANSLATE_SHOT: usize = 4;
const MENU_TRANSLATE_WIN: usize = 5;
const MENU_SHOW_MAIN: usize = 6;
const MENU_EXIT: usize = 7;
const MENU_RECORD: usize = 8;

struct Controller {
    msg_hwnd: HWND,
    cfg: AppConfig,
    tray_icon: Option<HICON>,
    tray_visible: bool,
    restore_main_after_shot: bool,
}

thread_local! {
    static CTRL: RefCell<Option<Controller>> = const { RefCell::new(None) };
}

fn main() {
    logging::init();

    unsafe {
        // Per-Monitor DPI Awareness v2 before creating any windows.
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
        let _ = RoInitialize(RO_INIT_SINGLETHREADED);

        // Single-instance guard so relaunching focuses the running instance.
        let _mutex = CreateMutexW(None, true, w!("Local\\LiteShot_SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(existing) =
                windows::Win32::UI::WindowsAndMessaging::FindWindowW(w!("LiteShotMainWin"), None)
            {
                if !existing.0.is_null() {
                    let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                        existing,
                        windows::Win32::UI::WindowsAndMessaging::SW_RESTORE,
                    );
                    let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                        existing,
                        windows::Win32::UI::WindowsAndMessaging::SW_SHOW,
                    );
                    let _ = SetForegroundWindow(existing);
                }
            }
            return;
        }
    }

    let cfg = AppConfig::load();
    let tray_icon = create_app_hicon(32);

    // Hidden message-only coordinator window for tray icon, hotkeys, and event bus.
    register_window_class_default(w!("LiteShotMsgHost"), Some(msg_host_proc));
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let msg_hwnd = match unsafe {
        CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            w!("LiteShotMsgHost"),
            w!("LiteShotHost"),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinst.into()),
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(err) => {
            log_error!("create message host window failed: {err}");
            return;
        }
    };

    init_bus(msg_hwnd);
    let tray_visible = cfg.show_tray_icon;
    if tray_visible {
        if let Some(ic) = tray_icon {
            add_tray_icon(msg_hwnd, ic, WM_APP_TRAY, "LiteShot");
        }
    }
    apply_hotkeys(msg_hwnd, &cfg);

    let started_from_autostart = std::env::args().any(|a| a == "--autostart");
    log_info!("startup args_autostart={started_from_autostart}");
    if let Err(err) = create_main_window(cfg.clone(), !started_from_autostart) {
        log_error!("create main window failed: {err}");
        eprintln!("{err}");
        return;
    }

    CTRL.with(|slot| {
        *slot.borrow_mut() = Some(Controller {
            msg_hwnd,
            cfg,
            tray_icon,
            tray_visible,
            restore_main_after_shot: false,
        });
    });

    // Standard Win32 message loop (0% idle CPU).
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        unregister_app_hotkeys(msg_hwnd);
        remove_tray_icon(msg_hwnd);
    }
    log_info!("main message loop exited");
}

fn apply_hotkeys(hwnd: HWND, cfg: &AppConfig) {
    let mut conflicts = Vec::new();
    let names = [
        "区域截图",
        "长截图",
        "提取文字",
        "截图翻译",
        "文本翻译",
        "屏幕录制",
    ];
    let mut states = [true; HOTKEY_ACTION_COUNT * HOTKEY_SLOT_COUNT];
    for action in 0..HOTKEY_ACTION_COUNT {
        let Some(slots) = cfg.hotkey_slots(action) else {
            continue;
        };
        for slot in 0..HOTKEY_SLOT_COUNT {
            let spec = slots.slot(slot);
            let ok = register_app_hotkey(hwnd, hotkey_id(action, slot), spec);
            states[action * HOTKEY_SLOT_COUNT + slot] = ok;
            if !ok && !spec.trim().is_empty() {
                conflicts.push(format!("{} #{} ({})", names[action], slot + 1, spec));
            }
        }
    }
    crate::main_window::set_hotkey_states(states);
    if !conflicts.is_empty() {
        show_toast(format!("热键被占用: {}", conflicts.join(", ")));
    }
}

fn begin_capture(mode: CaptureMode) {
    if crate::recorder::is_active() {
        if mode == CaptureMode::Record {
            crate::recorder::finish_active_recording();
        }
        return;
    }
    let cfg_opt = CTRL.with(|slot| {
        let mut g = slot.borrow_mut();
        let c = g.as_mut()?;
        c.restore_main_after_shot = false;
        Some(c.cfg.clone())
    });
    if let Some(cfg) = cfg_opt {
        log_info!("begin capture mode={mode:?}");
        hide_main_window();
        // Give DWM a moment to hide the main window before BitBlt captures the screen.
        thread::sleep(std::time::Duration::from_millis(80));
        if let Err(err) = start_overlay(cfg, mode) {
            log_warn!("start overlay failed mode={mode:?}: {err}");
            show_main_window();
            show_toast(err);
        }
    }
}

fn save_image_dialog(img: ImageBuf, cfg: &AppConfig) {
    let dir = cfg.ensure_save_dir();
    let default_name = default_filename("LiteShot");
    let picked: Option<PathBuf> = rfd::FileDialog::new()
        .set_directory(&dir)
        .set_file_name(&default_name)
        .add_filter("PNG 图片", &["png"])
        .add_filter("JPEG 图片", &["jpg", "jpeg"])
        .save_file();
    if let Some(path) = picked {
        match img.save_to_file(&path) {
            Ok(_) => show_toast(format!(
                "已保存: {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            )),
            Err(e) => show_toast(e),
        }
    }
}

fn handle_app_events() {
    for evt in drain_events() {
        log_info!("app event: {}", event_name(&evt));
        match evt {
            AppEvent::StartCapture(mode) => begin_capture(mode),
            AppEvent::StartRecording(rect) => {
                let cfg = CTRL.with(|slot| slot.borrow().as_ref().map(|c| c.cfg.clone()));
                if let Some(cfg) = cfg {
                    if let Err(err) = crate::recorder::start_recording(cfg, rect) {
                        log_warn!("start recording failed: {err}");
                        show_main_window();
                        show_toast(err);
                    }
                }
            }
            AppEvent::RegionCaptured { mode, image, rect } => {
                if mode == CaptureMode::Scroll {
                    let cfg = CTRL.with(|slot| slot.borrow().as_ref().map(|c| c.cfg.clone()));
                    if let Some(cfg) = cfg {
                        if let Err(err) = start_scroll_session(cfg, image, rect) {
                            log_warn!("start scroll session failed: {err}");
                            show_toast(err);
                            show_main_window();
                        }
                    }
                }
            }
            AppEvent::CopyImage(img) => match copy_image_to_clipboard(&img) {
                Ok(_) => show_toast(format!("已复制 {} × {}", img.width, img.height)),
                Err(e) => show_toast(e),
            },
            AppEvent::SaveImage(img) => {
                let cfg = CTRL.with(|slot| slot.borrow().as_ref().map(|c| c.cfg.clone()));
                if let Some(cfg) = cfg {
                    save_image_dialog(img, &cfg);
                }
            }
            AppEvent::OpenOcr(img) => {
                let cfg = CTRL.with(|slot| slot.borrow().as_ref().map(|c| c.cfg.clone()));
                if let Some(cfg) = cfg {
                    if let Err(e) = open_ocr_window(cfg, img) {
                        show_toast(e);
                    }
                }
            }
            AppEvent::OpenTranslateText(text) => {
                let cfg = CTRL.with(|slot| slot.borrow().as_ref().map(|c| c.cfg.clone()));
                if let Some(cfg) = cfg {
                    if let Err(e) = open_translate_window(cfg, Some(text)) {
                        show_toast(e);
                    }
                }
            }
            AppEvent::OpenTranslateFromImage(img) => {
                let cfg = CTRL.with(|slot| slot.borrow().as_ref().map(|c| c.cfg.clone()));
                if let Some(cfg) = cfg {
                    // Run OCR quickly on a background thread then pop open Translate window.
                    let ocr_lang = cfg.ocr_lang.clone();
                    thread::spawn(move || match recognize_image(&img, &ocr_lang) {
                        Ok(out) => {
                            crate::events::post_event(AppEvent::OpenTranslateText(out.text));
                        }
                        Err(e) => {
                            log_warn!("translate-from-image OCR failed: {e}");
                            crate::events::post_event(AppEvent::ShowToast(format!(
                                "识别文字失败: {e}"
                            )));
                        }
                    });
                }
            }
            AppEvent::OpenStandaloneTranslate => {
                let cfg = CTRL.with(|slot| slot.borrow().as_ref().map(|c| c.cfg.clone()));
                if let Some(cfg) = cfg {
                    if let Err(e) = open_translate_window(cfg, None) {
                        show_toast(e);
                    }
                }
            }
            AppEvent::ConfigUpdated(new_cfg) => {
                let state = CTRL.with(|slot| {
                    let mut guard = slot.borrow_mut();
                    let c = guard.as_mut()?;
                    c.cfg = new_cfg.clone();
                    Some((c.msg_hwnd, c.cfg.clone()))
                });
                if let Some((msg_hwnd, cfg_snapshot)) = state {
                    apply_hotkeys(msg_hwnd, &cfg_snapshot);
                    if new_cfg.show_tray_icon {
                        if let Some(ic) = create_app_hicon(32) {
                            let already_visible = CTRL.with(|slot| {
                                slot.borrow()
                                    .as_ref()
                                    .map(|c| c.tray_visible)
                                    .unwrap_or(false)
                            });
                            if already_visible {
                                update_tray_icon(msg_hwnd, ic, "LiteShot");
                            } else {
                                add_tray_icon(msg_hwnd, ic, WM_APP_TRAY, "LiteShot");
                            }
                            CTRL.with(|slot| {
                                if let Some(c) = slot.borrow_mut().as_mut() {
                                    c.tray_icon = Some(ic);
                                    c.tray_visible = true;
                                }
                            });
                        }
                    } else {
                        let already_visible = CTRL.with(|slot| {
                            slot.borrow()
                                .as_ref()
                                .map(|c| c.tray_visible)
                                .unwrap_or(false)
                        });
                        if already_visible {
                            remove_tray_icon(msg_hwnd);
                        }
                        CTRL.with(|slot| {
                            if let Some(c) = slot.borrow_mut().as_mut() {
                                c.tray_visible = false;
                            }
                        });
                    }
                }
                update_ocr_theme(&new_cfg);
                update_translate_theme(&new_cfg);
                sync_config(&new_cfg);
            }
            AppEvent::ConfigApiUpdated(new_cfg) => {
                CTRL.with(|slot| {
                    if let Some(c) = slot.borrow_mut().as_mut() {
                        c.cfg = new_cfg.clone();
                    }
                });
            }
            AppEvent::PauseHotkeys(pause) => {
                let state =
                    CTRL.with(|slot| slot.borrow().as_ref().map(|c| (c.msg_hwnd, c.cfg.clone())));
                if let Some((msg_hwnd, cfg)) = state {
                    if pause {
                        unregister_app_hotkeys(msg_hwnd);
                    } else {
                        apply_hotkeys(msg_hwnd, &cfg);
                    }
                }
            }
            AppEvent::ShowToast(msg) => show_toast(msg),
            AppEvent::OverlayClosed | AppEvent::ScrollSessionClosed => {}
            AppEvent::RecordingFinished {
                path,
                error,
                cancelled,
            } => {
                crate::recorder::close_recording_bar();
                show_main_window();
                if cancelled {
                    log_info!("recording cancelled");
                    show_toast("已取消录制".to_string());
                } else if let Some(err) = error {
                    show_toast(format!("录制失败: {err}"));
                } else if let Some(path) = path {
                    let name = std::path::Path::new(&path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or(path);
                    show_toast(format!("录制已保存: {name}"));
                }
            }
        }
    }
}

fn event_name(evt: &AppEvent) -> &'static str {
    match evt {
        AppEvent::StartCapture(_) => "StartCapture",
        AppEvent::StartRecording(_) => "StartRecording",
        AppEvent::RegionCaptured { .. } => "RegionCaptured",
        AppEvent::SaveImage(_) => "SaveImage",
        AppEvent::CopyImage(_) => "CopyImage",
        AppEvent::OpenOcr(_) => "OpenOcr",
        AppEvent::OpenTranslateText(_) => "OpenTranslateText",
        AppEvent::OpenTranslateFromImage(_) => "OpenTranslateFromImage",
        AppEvent::OpenStandaloneTranslate => "OpenStandaloneTranslate",
        AppEvent::ConfigUpdated(_) => "ConfigUpdated",
        AppEvent::ConfigApiUpdated(_) => "ConfigApiUpdated",
        AppEvent::PauseHotkeys(_) => "PauseHotkeys",
        AppEvent::ShowToast(_) => "ShowToast",
        AppEvent::ScrollSessionClosed => "ScrollSessionClosed",
        AppEvent::OverlayClosed => "OverlayClosed",
        AppEvent::RecordingFinished { .. } => "RecordingFinished",
    }
}

fn show_tray_menu(hwnd: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, MENU_CAPTURE, w!("区域截图"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_SCROLL, w!("长截图"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_OCR, w!("提取文字"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_RECORD, w!("屏幕录制"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_TRANSLATE_SHOT, w!("截图翻译"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_TRANSLATE_WIN, w!("打开翻译"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, MENU_SHOW_MAIN, w!("打开主窗口"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT, w!("退出"));

        let (px, py) = cursor_screen_pos();
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            px,
            py,
            None,
            hwnd,
            None,
        )
        .0 as usize;
        let _ = DestroyMenu(menu);

        match cmd {
            MENU_CAPTURE => begin_capture(CaptureMode::Normal),
            MENU_SCROLL => begin_capture(CaptureMode::Scroll),
            MENU_OCR => begin_capture(CaptureMode::Ocr),
            MENU_RECORD => begin_capture(CaptureMode::Record),
            MENU_TRANSLATE_SHOT => begin_capture(CaptureMode::Translate),
            MENU_TRANSLATE_WIN => crate::events::post_event(AppEvent::OpenStandaloneTranslate),
            MENU_SHOW_MAIN => show_main_window(),
            MENU_EXIT => PostQuitMessage(0),
            _ => {}
        }
    }
}

extern "system" fn msg_host_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_EVENT => {
            handle_app_events();
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let sub = lparam.0 as u32;
            if sub == WM_RBUTTONUP {
                show_tray_menu(hwnd);
            } else if sub == WM_LBUTTONUP || sub == WM_LBUTTONDBLCLK {
                show_main_window();
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            let id = wparam.0 as i32;
            if let Some(action) = hotkey_action_from_id(id) {
                match action {
                    0 => begin_capture(CaptureMode::Normal),
                    1 => begin_capture(CaptureMode::Scroll),
                    2 => begin_capture(CaptureMode::Ocr),
                    3 => begin_capture(CaptureMode::Translate),
                    4 => crate::events::post_event(AppEvent::OpenStandaloneTranslate),
                    5 => begin_capture(CaptureMode::Record),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
