use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static LOG_FILE: OnceLock<Mutex<Option<File>>> = OnceLock::new();
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

#[repr(C)]
struct WinSystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millis: u16,
}

extern "system" {
    fn GetLocalTime(st: *mut WinSystemTime);
}

fn resolve_log_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        PathBuf::from(appdata).join("LiteShot").join("logs")
    } else {
        PathBuf::from(".").join("LiteShot").join("logs")
    }
}

pub fn open_log_dir() {
    let dir = resolve_log_dir();
    let _ = fs::create_dir_all(&dir);
    let text = dir.to_string_lossy().to_string();
    crate::win_util::open_folder(&text);
}

pub fn init() {
    let dir = resolve_log_dir();
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("liteshot.log");

    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() >= MAX_LOG_BYTES {
            let prev = dir.join("liteshot.prev.log");
            let _ = fs::remove_file(&prev);
            let _ = fs::rename(&path, &prev);
        }
    }

    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok();
    let _ = LOG_FILE.set(Mutex::new(file));

    std::panic::set_hook(Box::new(|info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let backtrace = std::backtrace::Backtrace::force_capture();
        write_line(
            "PANIC",
            &format!("location={location} message={payload}\r\nbacktrace:\r\n{backtrace}"),
        );
    }));

    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "<unknown>".to_string());
    write_line(
        "INFO",
        &format!(
            "===== LiteShot {} startup pid={} exe={} log={} =====",
            env!("CARGO_PKG_VERSION"),
            std::process::id(),
            exe,
            path.display()
        ),
    );
}

pub fn log(level: &str, args: fmt::Arguments<'_>) {
    write_line(level, &args.to_string());
}

fn write_line(level: &str, message: &str) {
    let line = format!("{} [{level}] {message}\r\n", local_timestamp());
    if let Some(lock) = LOG_FILE.get() {
        if let Ok(mut guard) = lock.lock() {
            if let Some(file) = guard.as_mut() {
                let _ = file.write_all(line.as_bytes());
                let _ = file.flush();
            }
        }
    }
    #[cfg(debug_assertions)]
    {
        eprint!("{line}");
    }
}

fn local_timestamp() -> String {
    let mut st = WinSystemTime {
        year: 0,
        month: 6,
        day_of_week: 0,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
        millis: 0,
    };
    unsafe { GetLocalTime(&mut st) };
    if st.year >= 1970 {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            st.year, st.month, st.day, st.hour, st.minute, st.second, st.millis
        )
    } else {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("epoch:{secs}")
    }
}

#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => {
        $crate::logging::log("INFO", format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => {
        $crate::logging::log("WARN", format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => {
        $crate::logging::log("ERROR", format_args!($($arg)*))
    };
}
