use crate::settings::{is_valid_stt_model, Settings};
use reqwest::blocking::{multipart, Client};
use serde::Deserialize;
use std::path::Path;

pub trait SpeechToText: Send + Sync {
    fn transcribe(&self, wav: &Path, settings: &Settings) -> Result<String, String>;
}

pub struct GroqWhisper {
    pub key: String,
}

#[derive(Deserialize)]
struct Response {
    text: String,
}

pub fn normalize_language(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let code = match trimmed.split_once('-') {
        Some((before, _)) => before.trim(),
        None => trimmed,
    };
    if code.is_empty() || code.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(code.to_string())
    }
}

pub fn extract_error_message(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    if let Some(msg) = value.get("error").and_then(|e| e.get("message")).and_then(|m| m.as_str()) {
        let trimmed = msg.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(msg) = value.get("error").and_then(|e| e.as_str()) {
        let trimmed = msg.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(msg) = value.get("message").and_then(|m| m.as_str()) {
        let trimmed = msg.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn sanitize_message(mut message: String, key: &str) -> String {
    let key_trimmed = key.trim();
    if !key_trimmed.is_empty() {
        message = message.replace(key_trimmed, "[REDACTED]");
    }
    message
}

pub fn api_error(status: u16, body: &str, key: &str) -> String {
    let raw_msg = extract_error_message(body);
    let error_msg = raw_msg.map(|m| sanitize_message(m, key));

    match (status, error_msg) {
        (401, Some(msg)) => {
            let clean_msg = msg
                .strip_prefix(&format!("{status}: "))
                .or_else(|| msg.strip_prefix(&format!("{status}:")))
                .unwrap_or(&msg)
                .trim();
            format!("speech-to-text API key is invalid ({status}: {clean_msg})")
        }
        (401, None) => "speech-to-text API key is invalid".into(),
        (429, Some(msg)) => {
            let clean_msg = msg
                .strip_prefix(&format!("{status}: "))
                .or_else(|| msg.strip_prefix(&format!("{status}:")))
                .unwrap_or(&msg)
                .trim();
            format!("speech-to-text rate limit reached ({status}: {clean_msg})")
        }
        (429, None) => "speech-to-text rate limit reached".into(),
        (status, Some(msg)) => {
            let clean_msg = msg
                .strip_prefix(&format!("{status}: "))
                .or_else(|| msg.strip_prefix(&format!("{status}:")))
                .unwrap_or(&msg)
                .trim();
            format!("speech-to-text request failed ({status}: {clean_msg})")
        }
        (status, None) => format!("speech-to-text request failed ({status})"),
    }
}

impl SpeechToText for GroqWhisper {
    fn transcribe(&self, wav: &Path, settings: &Settings) -> Result<String, String> {
        if !is_valid_stt_model(&settings.stt_model) {
            return Err("stt_model must be whisper-large-v3-turbo or whisper-large-v3".into());
        }
        let bytes = std::fs::read(wav).map_err(|error| format!("read recording: {error}"))?;
        if bytes.len() > 25 * 1024 * 1024 {
            return Err("recording exceeds Groq's 25 MB upload limit".into());
        }
        let file = multipart::Part::bytes(bytes).file_name("recording.wav").mime_str("audio/wav")
            .map_err(|error| format!("audio upload: {error}"))?;
        let mut form = multipart::Form::new().part("file", file).text("model", settings.stt_model.clone());
        if let Some(language) = normalize_language(&settings.language) {
            form = form.text("language", language);
        }
        let response = Client::builder().timeout(std::time::Duration::from_secs(45)).build()
            .map_err(|error| format!("network client: {error}"))?
            .post("https://api.groq.com/openai/v1/audio/transcriptions")
            .bearer_auth(&self.key).multipart(form).send()
            .map_err(network_error)?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let body = response.text().unwrap_or_default();
            return Err(api_error(status, &body, &self.key));
        }
        response.json::<Response>().map(|value| value.text.trim().to_string())
            .map_err(|error| format!("transcription response: {error}"))
    }
}

fn network_error(error: reqwest::Error) -> String {
    if error.is_timeout() { "speech-to-text timed out".into() } else { format!("speech-to-text network error: {error}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_language() {
        assert_eq!(normalize_language("en-US"), Some("en".into()));
        assert_eq!(normalize_language("en-GB"), Some("en".into()));
        assert_eq!(normalize_language("en"), Some("en".into()));
        assert_eq!(normalize_language("fr-CA"), Some("fr".into()));
        assert_eq!(normalize_language("zh-CN"), Some("zh".into()));
        assert_eq!(normalize_language("auto"), None);
        assert_eq!(normalize_language("Auto"), None);
        assert_eq!(normalize_language("AUTO"), None);
        assert_eq!(normalize_language(""), None);
        assert_eq!(normalize_language("   "), None);
        assert_eq!(normalize_language("-US"), None);
        assert_eq!(normalize_language("auto-detect"), None);
    }

    #[test]
    fn test_extract_error_message() {
        let json = r#"{"error":{"message":"language must be a valid ISO-639-1 code","type":"invalid_request_error","code":null}}"#;
        assert_eq!(extract_error_message(json), Some("language must be a valid ISO-639-1 code".into()));

        let json_error_str = r#"{"error":"simple error message"}"#;
        assert_eq!(extract_error_message(json_error_str), Some("simple error message".into()));

        let json_msg = r#"{"message":"fallback message"}"#;
        assert_eq!(extract_error_message(json_msg), Some("fallback message".into()));

        assert_eq!(extract_error_message(""), None);
        assert_eq!(extract_error_message("<html>502 Bad Gateway</html>"), None);
    }

    #[test]
    fn test_api_error_formatting() {
        let json_400 = r#"{"error":{"message":"language must be a valid ISO-639-1 code"}}"#;
        let err = api_error(400, json_400, "gsk_testkey");
        assert_eq!(err, "speech-to-text request failed (400: language must be a valid ISO-639-1 code)");

        // Strips duplicate status code if already in error message
        let json_400_with_code = r#"{"error":{"message":"400: language must be a valid ISO-639-1 code"}}"#;
        let err_duplicate = api_error(400, json_400_with_code, "gsk_testkey");
        assert_eq!(err_duplicate, "speech-to-text request failed (400: language must be a valid ISO-639-1 code)");

        let err_empty = api_error(400, "", "gsk_testkey");
        assert_eq!(err_empty, "speech-to-text request failed (400)");

        let json_401 = r#"{"error":{"message":"Invalid API Key provided"}}"#;
        let err_401 = api_error(401, json_401, "gsk_testkey");
        assert_eq!(err_401, "speech-to-text API key is invalid (401: Invalid API Key provided)");

        let json_429 = r#"{"error":{"message":"Rate limit reached for requests"}}"#;
        let err_429 = api_error(429, json_429, "gsk_testkey");
        assert_eq!(err_429, "speech-to-text rate limit reached (429: Rate limit reached for requests)");
    }

    #[test]
    fn test_api_error_redacts_api_key() {
        let json_leak = r#"{"error":{"message":"Invalid key gsk_secret_12345 in request"}}"#;
        let err = api_error(401, json_leak, "gsk_secret_12345");
        assert_eq!(err, "speech-to-text API key is invalid (401: Invalid key [REDACTED] in request)");
        assert!(!err.contains("gsk_secret_12345"));
    }

    #[test]
    fn test_rejects_invalid_stt_model() {
        let whisper = GroqWhisper { key: "test_key".into() };
        let mut settings = Settings::default();
        settings.stt_model = "distil-whisper-large-v3-en".into();
        let dummy_path = Path::new("dummy.wav");
        let result = whisper.transcribe(dummy_path, &settings);
        assert_eq!(result, Err("stt_model must be whisper-large-v3-turbo or whisper-large-v3".into()));
    }
}
