use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

pub type Store = Arc<RwLock<Settings>>;

pub const MIN_AUDIO_BUFFER_MS: u64 = 150;
pub const DEFAULT_CALENDAR_PROVIDER: &str = "local";
pub const DEFAULT_CALENDAR_ACCESS: &str = "read_only";
pub const DEFAULT_STT_MODEL: &str = "whisper-large-v3";

fn default_session_end_phrases() -> Vec<String> {
    vec![
        "that's all".into(),
        "thanks, that's all".into(),
        "stop".into(),
        "goodbye".into(),
        "bye".into(),
        "never mind".into(),
        "stop listening".into(),
        "thank you".into(),
        "thankyou".into(),
        "thanks".into(),
        "go idle".into(),
        "go to idle".into(),
        "go offline".into(),
        "idle".into(),
    ]
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub user_name: String,
    pub trigger_action: u8,
    pub trigger_side: String,
    pub input_device: String,
    pub input_device_name: String,
    pub output_device: String,
    pub output_device_name: String,
    pub vad_threshold: f32,
    pub silence_duration_ms: u64,
    pub max_recording_seconds: u64,
    pub keep_recordings: bool,
    pub stt_engine: String,
    pub stt_model: String,
    pub ai_provider: String,
    pub ai_model: String,
    pub language: String,
    pub voice: String,
    pub speech_engine_voice: String,
    pub tts_engine: String,
    pub elevenlabs_voice_id: String,
    pub voice_speed: f32,
    pub voice_volume: f32,
    pub wait_for_full_reply_before_speaking: bool,
    pub audio_buffer_ms: u64,
    pub conversation_memory_turns: u64,
    pub debug_voice: bool,
    pub start_with_windows: bool,
    pub hide_to_tray: bool,
    pub game_mode: bool,
    pub allowed_apps: Vec<String>,
    pub session_listening_timeout_s: u64,
    pub session_silence_duration_ms: u64,
    pub session_cooldown_ms: u64,
    pub session_max_length_ms: u64,
    pub session_end_phrases: Vec<String>,
    pub play_session_sounds: bool,
    pub memory_enabled: bool,
    pub learn_from_conversations: bool,
    pub speak_reminders_when_due: bool,
    pub game_processes: Vec<String>,
    pub allowed_folders: Vec<String>,
    pub capability_states: BTreeMap<String, bool>,
    pub capability_ask_modes: BTreeMap<String, String>,
    pub calendar_provider: String,
    pub calendar_access_level: String,
    pub google_calendar_email: Option<String>,
    pub google_calendar_connected: bool,
    pub calendar_action_rules: BTreeMap<String, String>,
    pub payment_action_rules: BTreeMap<String, String>,
    pub mail_provider: String,
    pub mail_access_level: String,
    pub google_mail_email: Option<String>,
    pub google_mail_connected: bool,
    pub mail_action_rules: BTreeMap<String, String>,
}

pub fn default_ai_model_for(_provider: &str) -> String {
    String::new()
}

pub fn app_settings_path() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
        .join("Crowkey")
        .join("settings.json")
}

fn normalize_ai_model_value(provider: &str, model: &str) -> String {
    let provider = provider.trim();
    let model = model.trim();
    if model.is_empty() || model.eq_ignore_ascii_case("none") {
        return default_ai_model_for(provider);
    }
    let lowered = model.to_ascii_lowercase();
    if lowered.starts_with("openai/")
        || matches!(lowered.as_str(), "llama-3.3-70b-versatile" | "llama-3.1-8b-instant" | "llama-3.3-70b" | "llama-3.1-8b")
    {
        return String::new();
    }
    model.to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            user_name: String::new(),
            trigger_action: 0x03,
            trigger_side: "any".into(),
            input_device: "laptop_microphone".into(),
            input_device_name: String::new(),
            output_device: "windows_default".into(),
            output_device_name: String::new(),
            vad_threshold: 0.5,
            silence_duration_ms: 1200,
            max_recording_seconds: 10,
            keep_recordings: false,
            stt_engine: "groq".into(),
            stt_model: DEFAULT_STT_MODEL.into(),
            ai_provider: "gemini".into(),
            ai_model: default_ai_model_for("gemini"),
            language: "auto".into(),
            voice: "Microsoft David Desktop".into(),
            speech_engine_voice: "Microsoft David Desktop".into(),
            tts_engine: "elevenlabs".into(),
            elevenlabs_voice_id: "JBFqnCBsd6RMkjVDRZzb".into(),
            voice_speed: 1.0,
            voice_volume: 1.0,
            wait_for_full_reply_before_speaking: false,
            audio_buffer_ms: MIN_AUDIO_BUFFER_MS,
            conversation_memory_turns: 6,
            debug_voice: false,
            start_with_windows: false,
            hide_to_tray: false,
            game_mode: false,
            allowed_apps: vec!["Chrome".into()],
            session_listening_timeout_s: 7,
            session_silence_duration_ms: 900,
            session_cooldown_ms: 400,
            session_max_length_ms: 300000,
            session_end_phrases: default_session_end_phrases(),
            play_session_sounds: true,
            memory_enabled: true,
            learn_from_conversations: true,
            speak_reminders_when_due: false,
            game_processes: vec!["VALORANT.exe".into()],
            allowed_folders: vec![],
            capability_states: BTreeMap::new(),
            capability_ask_modes: BTreeMap::new(),
            calendar_provider: DEFAULT_CALENDAR_PROVIDER.to_string(),
            calendar_access_level: DEFAULT_CALENDAR_ACCESS.to_string(),
            google_calendar_email: None,
            google_calendar_connected: false,
            calendar_action_rules: BTreeMap::from([
                ("list_events".to_string(), "always".to_string()),
                ("find_free_slot".to_string(), "always".to_string()),
                ("add_event".to_string(), "ask".to_string()),
                ("move_event".to_string(), "ask".to_string()),
                ("rename_event".to_string(), "ask".to_string()),
                ("delete_event".to_string(), "ask".to_string()),
            ]),
            payment_action_rules: BTreeMap::from([
                ("list_bills".to_string(), "always".to_string()),
                ("add_bill".to_string(), "ask".to_string()),
                ("pay_bill".to_string(), "ask".to_string()),
                ("cancel_bill".to_string(), "ask".to_string()),
            ]),
            mail_provider: "local".to_string(),
            mail_access_level: crate::mail::default_access_level(),
            google_mail_email: None,
            google_mail_connected: false,
            mail_action_rules: crate::mail::default_action_rules(),
        }
    }
}

pub fn is_valid_stt_model(model: &str) -> bool {
    matches!(model.trim(), "whisper-large-v3-turbo" | "whisper-large-v3")
}

pub fn load(path: PathBuf) -> Result<Settings, String> {
    match fs::read_to_string(&path) {
        Ok(text) => {
            let mut settings: Settings = serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
            for phrase in default_session_end_phrases() {
                if !settings.session_end_phrases.iter().any(|saved| saved.trim().eq_ignore_ascii_case(&phrase)) {
                    settings.session_end_phrases.push(phrase);
                }
            }
            if !is_valid_stt_model(&settings.stt_model) || settings.stt_model.trim() == "whisper-large-v3-turbo" {
                settings.stt_model = DEFAULT_STT_MODEL.into();
            }
            settings.ai_provider = settings.ai_provider.trim().to_ascii_lowercase();
            if settings.ai_provider != "gemini" {
                settings.ai_provider = "gemini".to_string();
            }
            settings.ai_model = normalize_ai_model_value(&settings.ai_provider, &settings.ai_model);
            settings.calendar_access_level = match settings.calendar_access_level.trim().to_ascii_lowercase().as_str() {
                "read_add" | "read_and_add" | "add" => "read_add".to_string(),
                "full" => "full".to_string(),
                _ => "read_only".to_string(),
            };
            settings.mail_provider = match settings.mail_provider.trim().to_ascii_lowercase().as_str() {
                "gmail" => "gmail".to_string(),
                _ => "local".to_string(),
            };
            settings.mail_access_level = crate::mail::normalize_access_level(&settings.mail_access_level);
            for (action, default) in crate::mail::default_action_rules() {
                let rule = settings.mail_action_rules.get(&action).map(String::as_str).unwrap_or(&default);
                settings.mail_action_rules.insert(action.clone(), crate::mail::normalize_action_rule(&action, rule));
            }
            settings.payment_action_rules = Settings::default().payment_action_rules;
            settings.audio_buffer_ms = settings.audio_buffer_ms.max(MIN_AUDIO_BUFFER_MS);
            if settings.speech_engine_voice.trim().is_empty() {
                settings.speech_engine_voice = settings.voice.clone();
            }
            if settings.voice.trim().is_empty() {
                settings.voice = settings.speech_engine_voice.clone();
            }
            normalize_audio_device_settings(&mut settings);
            Ok(settings)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn normalize_audio_device_settings(settings: &mut Settings) {
    let input_mode = settings.input_device.trim().to_ascii_lowercase();
    if matches!(input_mode.as_str(), "windows_default" | "earbuds" | "named" | "laptop_microphone") {
        settings.input_device = input_mode;
    } else if input_mode == "nord buds" {
        settings.input_device = "laptop_microphone".into();
        settings.input_device_name.clear();
    } else if !input_mode.is_empty() {
        if settings.input_device_name.trim().is_empty() {
            settings.input_device_name = settings.input_device.trim().to_string();
        }
        settings.input_device = "named".into();
    } else {
        settings.input_device = "laptop_microphone".into();
    }

    let output_mode = settings.output_device.trim().to_ascii_lowercase();
    if matches!(output_mode.as_str(), "windows_default" | "earbuds" | "named") {
        settings.output_device = output_mode;
    } else if output_mode == "nord buds" {
        settings.output_device = "windows_default".into();
        settings.output_device_name.clear();
    } else if !output_mode.is_empty() {
        if settings.output_device_name.trim().is_empty() {
            settings.output_device_name = settings.output_device.trim().to_string();
        }
        settings.output_device = "named".into();
    } else {
        settings.output_device = "windows_default".into();
    }
}

pub fn save(path: &PathBuf, settings: &Settings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("create settings directory: {error}"))?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|error| format!("serialize settings: {error}"))?;
    fs::write(path, text).map_err(|error| format!("write settings: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminder_speech_is_off_by_default() {
        assert!(!Settings::default().speak_reminders_when_due);
    }

    #[test]
    fn audio_device_modes_default_to_laptop_input_and_windows_output() {
        let settings = Settings::default();
        assert_eq!(settings.input_device, "laptop_microphone");
        assert_eq!(settings.output_device, "windows_default");
    }

    #[test]
    fn existing_settings_gain_default_session_end_phrases() {
        let path = std::env::temp_dir().join(format!("crowkey-settings-{}.json", uuid::Uuid::new_v4()));
        fs::write(&path, r#"{"session_end_phrases":["custom phrase"]}"#).unwrap();
        let loaded = load(path.clone()).unwrap();
        assert!(loaded.session_end_phrases.iter().any(|phrase| phrase == "custom phrase"));
        assert!(loaded.session_end_phrases.iter().any(|phrase| phrase == "go offline"));
        assert!(loaded.session_end_phrases.iter().any(|phrase| phrase == "idle"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn legacy_earbud_defaults_migrate_to_separate_default_devices() {
        let path = std::env::temp_dir().join(format!("crowkey-settings-{}.json", uuid::Uuid::new_v4()));
        fs::write(&path, r#"{"input_device":"Nord Buds","output_device":"Nord Buds"}"#).unwrap();
        let loaded = load(path.clone()).unwrap();
        assert_eq!(loaded.input_device, "laptop_microphone");
        assert!(loaded.input_device_name.is_empty());
        assert_eq!(loaded.output_device, "windows_default");
        assert!(loaded.output_device_name.is_empty());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn calendar_access_levels_save_and_reload() {
        for level in ["read_only", "read_add", "full"] {
            let path = std::env::temp_dir().join(format!("crowkey-settings-{}.json", uuid::Uuid::new_v4()));
            let mut settings = Settings::default();
            settings.calendar_access_level = level.to_string();
            save(&path, &settings).unwrap();
            let loaded = load(path.clone()).unwrap();
            assert_eq!(loaded.calendar_access_level, level);
            let _ = fs::remove_file(path);
        }
    }

    #[test]
    fn mail_access_levels_save_and_reload_with_shared_keys() {
        let definition: serde_json::Value =
            serde_json::from_str(include_str!("../../shared/mail-access-levels.json")).unwrap();
        for level in definition["levels"].as_array().unwrap() {
            let key = level["key"].as_str().unwrap();
            let path = std::env::temp_dir().join(format!("crowkey-settings-{}.json", uuid::Uuid::new_v4()));
            let mut settings = Settings::default();
            settings.mail_access_level = key.to_string();
            save(&path, &settings).unwrap();
            let loaded = load(path.clone()).unwrap();
            assert_eq!(loaded.mail_access_level, key);
            let _ = fs::remove_file(path);
        }
    }

    #[test]
    fn old_turbo_default_migrates_to_more_accurate_model() {
        let path = std::env::temp_dir().join(format!("crowkey-settings-{}.json", uuid::Uuid::new_v4()));
        let mut settings = Settings::default();
        settings.stt_model = "whisper-large-v3-turbo".to_string();
        save(&path, &settings).unwrap();
        let loaded = load(path.clone()).unwrap();
        assert_eq!(loaded.stt_model, DEFAULT_STT_MODEL);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn payment_rules_cannot_be_changed_to_always_allow() {
        let path = std::env::temp_dir().join(format!("crowkey-settings-{}.json", uuid::Uuid::new_v4()));
        fs::write(&path, r#"{"payment_action_rules":{"pay_bill":"always","add_bill":"always"}}"#).unwrap();
        let loaded = load(path.clone()).unwrap();
        assert_eq!(loaded.payment_action_rules.get("list_bills").map(String::as_str), Some("always"));
        assert_eq!(loaded.payment_action_rules.get("add_bill").map(String::as_str), Some("ask"));
        assert_eq!(loaded.payment_action_rules.get("pay_bill").map(String::as_str), Some("ask"));
        assert_eq!(loaded.payment_action_rules.get("cancel_bill").map(String::as_str), Some("ask"));
        let _ = fs::remove_file(path);
    }
}
