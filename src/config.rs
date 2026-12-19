use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccentPreset {
    Purple,
    Blue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TranslateEngine {
    IndexTranslate,
    Google,
    MyMemory,
    CustomOpenAi,
}

impl TranslateEngine {
    pub fn display_name(self) -> &'static str {
        match self {
            TranslateEngine::IndexTranslate => "Index Translate（免费）",
            TranslateEngine::Google => "Google 翻译（免费）",
            TranslateEngine::MyMemory => "MyMemory（免费）",
            TranslateEngine::CustomOpenAi => "自定义 OpenAI API",
        }
    }

    pub fn all() -> &'static [TranslateEngine] {
        &[
            TranslateEngine::IndexTranslate,
            TranslateEngine::Google,
            TranslateEngine::MyMemory,
            TranslateEngine::CustomOpenAi,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScrollMode {
    Auto,
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub theme: ThemeMode,
    pub accent: AccentPreset,
    pub hotkey_capture: String,
    pub hotkey_scroll: String,
    pub hotkey_ocr: String,
    pub hotkey_translate: String,
    pub hotkey_translate_window: String,
    pub ocr_lang: String,
    pub translate_engine: TranslateEngine,
    pub translate_source: String,
    pub translate_target: String,
    pub custom_api_url: String,
    pub custom_api_key: String,
    pub custom_api_model: String,
    pub save_dir: String,
    pub show_tray_icon: bool,
    pub close_to_tray: bool,
    pub show_magnifier: bool,
    pub scroll_mode: ScrollMode,
    pub auto_scroll_step: i32,
    pub auto_scroll_interval_ms: u64,
}

impl Default for AppConfig {
    fn default() -> Self {
        let default_save = default_pictures_dir()
            .join("LiteShot")
            .to_string_lossy()
            .to_string();
        Self {
            theme: ThemeMode::Light,
            accent: AccentPreset::Purple,
            hotkey_capture: "Ctrl+Alt+A".to_string(),
            hotkey_scroll: "Ctrl+Alt+S".to_string(),
            hotkey_ocr: "Ctrl+Alt+O".to_string(),
            hotkey_translate: "Ctrl+Alt+T".to_string(),
            hotkey_translate_window: "Ctrl+Alt+W".to_string(),
            ocr_lang: "auto".to_string(),
            translate_engine: TranslateEngine::IndexTranslate,
            translate_source: "auto".to_string(),
            translate_target: "zh-CN".to_string(),
            custom_api_url: "https://api.deepseek.com/v1".to_string(),
            custom_api_key: String::new(),
            custom_api_model: "deepseek-chat".to_string(),
            save_dir: default_save,
            show_tray_icon: true,
            close_to_tray: true,
            show_magnifier: true,
            scroll_mode: ScrollMode::Auto,
            auto_scroll_step: 4,
            auto_scroll_interval_ms: 260,
        }
    }
}

pub fn config_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        PathBuf::from(appdata).join("LiteShot")
    } else {
        PathBuf::from(".").join("LiteShot")
    }
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

pub fn default_pictures_dir() -> PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        PathBuf::from(profile).join("Pictures")
    } else {
        PathBuf::from(".")
    }
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<AppConfig>(&raw) {
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = config_dir();
        fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败：{e}"))?;
        let data = serde_json::to_string_pretty(self).map_err(|e| format!("保存配置失败：{e}"))?;
        fs::write(config_path(), data).map_err(|e| format!("写入配置失败：{e}"))?;
        Ok(())
    }

    pub fn ensure_save_dir(&self) -> PathBuf {
        let p = PathBuf::from(&self.save_dir);
        let _ = fs::create_dir_all(&p);
        p
    }
}
