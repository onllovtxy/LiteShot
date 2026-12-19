use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::fs;
use std::path::PathBuf;

pub const HOTKEY_ACTION_COUNT: usize = 6;
pub const HOTKEY_SLOT_COUNT: usize = 3;
const LEGACY_CUSTOM_API_URL: &str = "https://api.deepseek.com/v1";
const LEGACY_CUSTOM_API_MODEL: &str = "deepseek-chat";

/// Up to three alternative global shortcuts for one action.
///
/// Older config files stored a single string; deserialization keeps that value
/// in slot 0 so existing shortcuts continue to work without manual migration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeySlots([String; HOTKEY_SLOT_COUNT]);

impl Default for HotkeySlots {
    fn default() -> Self {
        Self(std::array::from_fn(|_| String::new()))
    }
}

impl HotkeySlots {
    pub fn single(value: impl Into<String>) -> Self {
        let mut slots = Self::default();
        slots.set(0, value);
        slots
    }

    pub fn slot(&self, index: usize) -> &str {
        self.0.get(index).map(String::as_str).unwrap_or("")
    }

    pub fn primary(&self) -> &str {
        self.0
            .iter()
            .map(String::as_str)
            .find(|value| !value.trim().is_empty())
            .unwrap_or("")
    }

    pub fn set(&mut self, index: usize, value: impl Into<String>) {
        if let Some(slot) = self.0.get_mut(index) {
            *slot = value.into();
        }
    }

    pub fn clear_slot(&mut self, index: usize) {
        if let Some(slot) = self.0.get_mut(index) {
            slot.clear();
        }
    }
}

impl Serialize for HotkeySlots {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for HotkeySlots {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct HotkeySlotsVisitor;

        impl<'de> Visitor<'de> for HotkeySlotsVisitor {
            type Value = HotkeySlots;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a shortcut string or an array of up to three shortcut strings")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(HotkeySlots::single(value))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(HotkeySlots::single(value))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(HotkeySlots::default())
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(HotkeySlots::default())
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut slots = HotkeySlots::default();
                for index in 0..HOTKEY_SLOT_COUNT {
                    let Some(value) = seq.next_element::<String>()? else {
                        break;
                    };
                    slots.set(index, value);
                }
                while seq.next_element::<de::IgnoredAny>()?.is_some() {}
                Ok(slots)
            }
        }

        deserializer.deserialize_any(HotkeySlotsVisitor)
    }
}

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
    pub hotkey_capture: HotkeySlots,
    pub hotkey_scroll: HotkeySlots,
    pub hotkey_ocr: HotkeySlots,
    pub hotkey_translate: HotkeySlots,
    pub hotkey_translate_window: HotkeySlots,
    pub hotkey_record: HotkeySlots,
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
            hotkey_capture: HotkeySlots::single("Ctrl+Alt+A"),
            hotkey_scroll: HotkeySlots::single("Ctrl+Alt+S"),
            hotkey_ocr: HotkeySlots::single("Ctrl+Alt+O"),
            hotkey_translate: HotkeySlots::single("Ctrl+Alt+T"),
            hotkey_translate_window: HotkeySlots::single("Ctrl+Alt+W"),
            hotkey_record: HotkeySlots::single("Ctrl+Alt+Shift+R"),
            ocr_lang: "auto".to_string(),
            translate_engine: TranslateEngine::IndexTranslate,
            translate_source: "auto".to_string(),
            translate_target: "zh-CN".to_string(),
            custom_api_url: String::new(),
            custom_api_key: String::new(),
            custom_api_model: String::new(),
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
    pub fn hotkey_slots(&self, action: usize) -> Option<&HotkeySlots> {
        match action {
            0 => Some(&self.hotkey_capture),
            1 => Some(&self.hotkey_scroll),
            2 => Some(&self.hotkey_ocr),
            3 => Some(&self.hotkey_translate),
            4 => Some(&self.hotkey_translate_window),
            5 => Some(&self.hotkey_record),
            _ => None,
        }
    }

    pub fn hotkey_slots_mut(&mut self, action: usize) -> Option<&mut HotkeySlots> {
        match action {
            0 => Some(&mut self.hotkey_capture),
            1 => Some(&mut self.hotkey_scroll),
            2 => Some(&mut self.hotkey_ocr),
            3 => Some(&mut self.hotkey_translate),
            4 => Some(&mut self.hotkey_translate_window),
            5 => Some(&mut self.hotkey_record),
            _ => None,
        }
    }

    /// The old build pre-filled DeepSeek's endpoint/model in otherwise empty
    /// configurations. Clear only those untouched legacy defaults; keep values
    /// intact when an API key is present so existing working setups continue to work.
    fn clear_legacy_text_defaults(&mut self) -> bool {
        if !self.custom_api_key.trim().is_empty() {
            return false;
        }
        let mut changed = false;
        if self.custom_api_url.trim() == LEGACY_CUSTOM_API_URL {
            self.custom_api_url.clear();
            changed = true;
        }
        if self.custom_api_model.trim() == LEGACY_CUSTOM_API_MODEL {
            self.custom_api_model.clear();
            changed = true;
        }
        changed
    }

    pub fn load() -> Self {
        let path = config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(&raw) {
                let _ = cfg.clear_legacy_text_defaults();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_leave_custom_api_fields_empty() {
        let cfg = AppConfig::default();
        assert!(cfg.custom_api_url.is_empty());
        assert!(cfg.custom_api_key.is_empty());
        assert!(cfg.custom_api_model.is_empty());
    }

    #[test]
    fn legacy_single_hotkey_loads_into_first_slot() {
        let cfg: AppConfig = serde_json::from_str(r#"{"hotkey_capture":"Ctrl+Alt+A"}"#).unwrap();
        assert_eq!(cfg.hotkey_capture.slot(0), "Ctrl+Alt+A");
        assert!(cfg.hotkey_capture.slot(1).is_empty());
        assert!(cfg.hotkey_capture.slot(2).is_empty());
        assert_eq!(cfg.hotkey_record.primary(), "Ctrl+Alt+Shift+R");
    }

    #[test]
    fn three_hotkey_slots_roundtrip() {
        let mut slots = HotkeySlots::default();
        slots.set(0, "Ctrl+Alt+1");
        slots.set(1, "Ctrl+Shift+2");
        slots.set(2, "Alt+F3");
        let json = serde_json::to_string(&slots).unwrap();
        let parsed: HotkeySlots = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, slots);
        assert_eq!(parsed.slot(0), "Ctrl+Alt+1");
        assert_eq!(parsed.slot(1), "Ctrl+Shift+2");
        assert_eq!(parsed.slot(2), "Alt+F3");
    }

    #[test]
    fn every_hotkey_action_exposes_its_own_slots() {
        let mut cfg = AppConfig::default();
        for action in 0..HOTKEY_ACTION_COUNT {
            cfg.hotkey_slots_mut(action)
                .unwrap()
                .set(1, format!("Ctrl+Alt+F{}", action + 1));
        }
        for action in 0..HOTKEY_ACTION_COUNT {
            assert_eq!(
                cfg.hotkey_slots(action).unwrap().slot(1),
                format!("Ctrl+Alt+F{}", action + 1)
            );
        }
        assert_eq!(cfg.hotkey_slots(HOTKEY_ACTION_COUNT), None);
        assert!(cfg.hotkey_slots_mut(HOTKEY_ACTION_COUNT).is_none());
    }

    #[test]
    fn untouched_legacy_api_defaults_are_cleared_but_configured_values_are_kept() {
        let mut cfg = AppConfig::default();
        cfg.custom_api_url = LEGACY_CUSTOM_API_URL.to_string();
        cfg.custom_api_model = LEGACY_CUSTOM_API_MODEL.to_string();
        assert!(cfg.clear_legacy_text_defaults());
        assert!(cfg.custom_api_url.is_empty());
        assert!(cfg.custom_api_model.is_empty());

        let mut configured = cfg;
        configured.custom_api_url = LEGACY_CUSTOM_API_URL.to_string();
        configured.custom_api_key = "sk-test".to_string();
        assert!(!configured.clear_legacy_text_defaults());
        assert_eq!(configured.custom_api_url, LEGACY_CUSTOM_API_URL);
    }
}
