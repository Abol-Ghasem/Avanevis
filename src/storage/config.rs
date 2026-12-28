use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::hotkey::binding::{HotkeyBinding, TriggerMode};
use crate::storage::paths;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LanguageMode {
    #[serde(alias = "AutoAll", alias = "Uk")]
    Auto,
    #[serde(alias = "Ru")]
    Fa,
    En,
}

impl LanguageMode {
    /// Language codes passed to `tinyasr::Session::new`.
    pub fn tinyasr_langs(self) -> &'static [&'static str] {
        match self {
            LanguageMode::Auto => &["fa", "en"],
            LanguageMode::Fa => &["fa"],
            LanguageMode::En => &["en"],
        }
    }

    pub fn start_lang(self) -> &'static str {
        match self {
            LanguageMode::Auto | LanguageMode::Fa => "fa",
            LanguageMode::En => "en",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            LanguageMode::Auto => "Auto (FA + EN)",
            LanguageMode::Fa => "Persian (FA)",
            LanguageMode::En => "English (EN)",
        }
    }

    pub fn all() -> [LanguageMode; 3] {
        [LanguageMode::Auto, LanguageMode::Fa, LanguageMode::En]
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserConfig {
    pub version: u32,
    pub first_run_completed: bool,
    pub hotkey: HotkeyBinding,
    pub trigger_mode: TriggerMode,
    pub hold_threshold_ms: u32,
    pub input_device_id: Option<String>,
    pub language_mode: LanguageMode,
    pub show_live_text: bool,
    pub sound_cues: bool,
    pub autostart: bool,
    pub persist_history: bool,
    pub auto_check_updates: bool,
    pub last_update_check_unix_ms: u64,
    // AI correction (Gemini), off by default.
    pub ai_correction_enabled: bool,
    pub ai_model: String,
    pub ai_system_prompt: String,
    /// Legacy Gemini keys (unused since OpenAI-compatible switch).
    #[serde(default)]
    pub ai_keys_encrypted: Vec<String>,
    #[serde(default = "default_ai_base_url")]
    pub ai_base_url: String,
    #[serde(default)]
    pub ai_prompt_v2_migrated: bool,
    #[serde(default)]
    pub ai_api_key_encrypted: String,
    pub ai_proxy_enabled: bool,
    pub ai_proxy_url: String,
    pub ai_proxy_username: String,
    /// DPAPI-encrypted proxy password.
    pub ai_proxy_password_encrypted: String,
}

fn default_ai_base_url() -> String {
    "https://api.openai.com/v1".to_string()
}

impl Default for UserConfig {
    fn default() -> Self {
        Self {
            version: 1,
            first_run_completed: false,
            hotkey: HotkeyBinding::default(),
            trigger_mode: TriggerMode::Toggle,
            hold_threshold_ms: 250,
            input_device_id: None,
            language_mode: LanguageMode::Auto,
            show_live_text: true,
            sound_cues: true,
            autostart: false,
            persist_history: true,
            auto_check_updates: false,
            last_update_check_unix_ms: 0,
            ai_correction_enabled: false,
            ai_model: crate::ai::DEFAULT_MODEL.to_string(),
            ai_system_prompt: crate::ai::DEFAULT_SYSTEM_PROMPT.to_string(),
            ai_keys_encrypted: Vec::new(),
            ai_base_url: default_ai_base_url(),
            ai_prompt_v2_migrated: true,
            ai_api_key_encrypted: String::new(),
            ai_proxy_enabled: false,
            ai_proxy_url: String::new(),
            ai_proxy_username: String::new(),
            ai_proxy_password_encrypted: String::new(),
        }
    }
}

impl UserConfig {
    pub fn sanitized(mut self) -> Self {
        self.version = 1;
        // Fork: fully offline. Update checks (the only network use) are
        // disabled regardless of any stored setting.
        self.auto_check_updates = false;
        if self.ai_model.trim().is_empty() || self.ai_model.starts_with("gemini") {
            self.ai_model = crate::ai::DEFAULT_MODEL.to_string();
        }
        if self.ai_base_url.trim().is_empty() {
            self.ai_base_url = default_ai_base_url();
        }
        self.ai_base_url = self.ai_base_url.trim().trim_end_matches('/').to_string();
        if !self.ai_prompt_v2_migrated {
            self.ai_system_prompt = crate::ai::DEFAULT_SYSTEM_PROMPT.to_string();
            self.ai_prompt_v2_migrated = true;
        }
        if self.ai_system_prompt.trim().is_empty()
            || self.ai_system_prompt == crate::ai::OLD_DEFAULT_SYSTEM_PROMPT
            || self.ai_system_prompt == crate::ai::PREV_DEFAULT_SYSTEM_PROMPT
        {
            self.ai_system_prompt = crate::ai::DEFAULT_SYSTEM_PROMPT.to_string();
        }
        // A proxy toggle with an empty/invalid address must not kill AI
        // correction (seen after the 0.4 settings page).
        if self.ai_proxy_enabled && self.ai_proxy_url.trim().is_empty() {
            self.ai_proxy_enabled = false;
        }
        self.ai_model = self.ai_model.trim().to_string();
        self.hold_threshold_ms = self.hold_threshold_ms.clamp(100, 1000);
        self.hotkey = self.hotkey.normalized();
        if !self.hotkey.is_valid() {
            self.hotkey = HotkeyBinding::default();
        }
        self
    }

    pub fn load_default_location() -> Self {
        match paths::config_file_path() {
            Ok(path) => Self::load_from(&path),
            Err(_) => Self::default(),
        }
    }

    pub fn save_default_location(&self) -> io::Result<()> {
        let path = paths::config_file_path()?;
        self.save_to(&path)
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str::<Self>(&raw)
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let sanitized = self.clone().sanitized();
        let json = serde_json::to_vec_pretty(&sanitized)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        paths::atomic_write(path, &json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!("tinyasr_test_{nanos}"))
            .join(name)
    }

    #[test]
    fn defaults_and_sanitization() {
        let cfg = UserConfig {
            hold_threshold_ms: 20,
            hotkey: HotkeyBinding {
                modifiers: vec![],
                key: None,
            },
            ..Default::default()
        };
        let s = cfg.sanitized();
        assert_eq!(s.hold_threshold_ms, 100);
        assert_eq!(s.hotkey, HotkeyBinding::default());
        assert_eq!(s.trigger_mode, TriggerMode::Toggle);
    }

    #[test]
    fn roundtrip_save_and_load() {
        let path = temp_path("config.json");
        let mut cfg = UserConfig {
            first_run_completed: true,
            language_mode: LanguageMode::Fa,
            sound_cues: false,
            ..Default::default()
        };
        cfg.save_to(&path).expect("save config");
        cfg.language_mode = LanguageMode::En;
        cfg.save_to(&path).expect("replace config");

        let loaded = UserConfig::load_from(&path);
        assert_eq!(loaded, cfg);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn older_language_preferences_keep_the_other_settings() {
        for language in ["Uk", "AutoAll"] {
            let json = format!(
                r#"{{"language_mode":"{language}","sound_cues":false,"first_run_completed":true}}"#
            );
            let config: UserConfig = serde_json::from_str(&json).unwrap();
            assert_eq!(config.language_mode, LanguageMode::Auto);
            assert!(!config.sound_cues);
            assert!(config.first_run_completed);
        }
        assert_eq!(LanguageMode::Auto.tinyasr_langs(), &["fa", "en"]);
        assert_eq!(LanguageMode::Fa.tinyasr_langs(), &["fa"]);
        assert_eq!(LanguageMode::En.tinyasr_langs(), &["en"]);
    }

    #[test]
    fn ai_settings_roundtrip_and_defaults() {
        let cfg = UserConfig::default();
        assert!(!cfg.ai_correction_enabled);
        assert_eq!(cfg.ai_model, crate::ai::DEFAULT_MODEL);
        assert!(cfg.ai_system_prompt.contains("فقط متن نهایی"));
        let mut cfg = cfg;
        cfg.ai_correction_enabled = true;
        cfg.ai_system_prompt = "پرامپت من".into();
        cfg.ai_keys_encrypted = vec!["blob".into()];
        cfg.ai_proxy_enabled = true;
        cfg.ai_proxy_url = "socks5://127.0.0.1:1080".into();
        let path = temp_path("ai-config.json");
        cfg.save_to(&path).unwrap();
        assert_eq!(UserConfig::load_from(&path), cfg);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn old_ai_defaults_migrate_user_settings_stay() {
        let mut cfg = UserConfig::default();
        cfg.ai_model = crate::ai::OLD_DEFAULT_MODEL.into();
        cfg.ai_system_prompt = crate::ai::OLD_DEFAULT_SYSTEM_PROMPT.into();
        let cfg = cfg.sanitized();
        assert_eq!(cfg.ai_model, crate::ai::DEFAULT_MODEL);
        assert_eq!(cfg.ai_system_prompt, crate::ai::DEFAULT_SYSTEM_PROMPT);

        let mut cfg = UserConfig::default();
        cfg.ai_model = "my-model".into();
        cfg.ai_system_prompt = "پرامپت خودم".into();
        let cfg = cfg.sanitized();
        assert_eq!(cfg.ai_model, "my-model");
        assert_eq!(cfg.ai_system_prompt, "پرامپت خودم");
    }

    #[test]
    fn older_config_without_update_fields_defaults_safely() {
        let json = r#"{"first_run_completed":true,"sound_cues":false}"#;
        let config: UserConfig = serde_json::from_str(json).expect("deserialize old config");
        assert!(!config.auto_check_updates);
        assert_eq!(config.last_update_check_unix_ms, 0);
        assert!(config.first_run_completed);
        assert!(!config.sound_cues);
    }
}
