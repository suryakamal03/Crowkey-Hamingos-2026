mod audio;
mod audio_devices;
pub mod earbuds;
mod recorder;
mod settings;
mod stt;
mod brain;
mod tts;
mod memory_store;
mod voice_loop;
mod capabilities;
mod calendar;
mod mail;
mod confirmation;

use memory_store::MemoryStore;
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager, State};

type RuntimeStatus = Arc<Mutex<serde_json::Value>>;

fn provider_env_var(provider: &str) -> String {
    format!("{}_API_KEY", provider.trim().to_ascii_uppercase())
}

pub(crate) fn provider_key(provider: &str) -> Result<String, String> {
    let provider = provider.trim().to_ascii_lowercase();
    if let Ok(key) = std::env::var(provider_env_var(&provider)) {
        if !key.trim().is_empty() {
            return Ok(key);
        }
    }
    let entry = keyring::Entry::new("crowkey", &provider).map_err(|error| format!("credential store: {error}"))?;
    match entry.get_password() {
        Ok(key) if !key.trim().is_empty() => Ok(key),
        Ok(_) | Err(keyring::Error::NoEntry) => Err(format!("{provider} API key is not configured")),
        Err(error) => Err(format!("credential store: {error}")),
    }
}

fn load_project_environment() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(".env.local");
    match dotenvy::from_path(&path) {
        Ok(_) => {}
        Err(dotenvy::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => eprintln!("[crowkey] failed to load project environment: {error}"),
    }
}

fn gemini_models_url() -> String {
    "https://generativelanguage.googleapis.com/v1beta/models".to_string()
}

fn model_supports_chat_and_tools(model: &serde_json::Value) -> bool {
    let name = model.get("name").and_then(serde_json::Value::as_str).unwrap_or("");
    if !name.to_ascii_lowercase().contains("gemini") {
        return false;
    }
    let methods = model
        .get("supportedGenerationMethods")
        .and_then(serde_json::Value::as_array)
        .map(|methods| {
            methods.iter().filter_map(serde_json::Value::as_str).map(str::to_ascii_lowercase).collect::<Vec<_>>()
        })
        .unwrap_or_default();
    methods.iter().any(|method| method == "generatecontent")
}

pub(crate) fn choose_gemini_model(models: &[serde_json::Value]) -> Option<String> {
    let mut candidates = models.iter()
        .filter(|model| model_supports_chat_and_tools(model))
        .filter_map(|model| model.get("name").and_then(serde_json::Value::as_str))
        .filter_map(|name| name.strip_prefix("models/").map(str::to_string))
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| right.cmp(left));
    candidates.iter()
        .find(|name| name.to_ascii_lowercase().contains("flash-lite"))
        .or_else(|| candidates.iter().find(|name| name.to_ascii_lowercase().contains("flash")))
        .cloned()
}

pub(crate) fn list_gemini_models_inner() -> Result<Vec<serde_json::Value>, String> {
    let key = std::env::var("GEMINI_API_KEY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "GEMINI_API_KEY is not configured".to_string())?;
    let response = reqwest::blocking::Client::new()
        .get(gemini_models_url())
        .query(&[("key", key)])
        .send()
        .map_err(|error| format!("Gemini model list request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("Gemini model list request failed ({})", response.status().as_u16()));
    }
    let value: serde_json::Value = response.json()
        .map_err(|error| format!("Gemini model list response failed: {error}"))?;
    Ok(value.get("models").and_then(serde_json::Value::as_array).cloned().unwrap_or_default())
}

#[tauri::command]
fn list_gemini_models() -> Result<Vec<serde_json::Value>, String> {
    list_gemini_models_inner()
}

#[tauri::command]
fn get_audio_devices(settings: State<'_, settings::Store>) -> Result<audio_devices::AudioDeviceInfo, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    audio_devices::get_info(&current)
}

#[tauri::command]
fn save_audio_devices(
    settings: State<'_, settings::Store>,
    input_device: String,
    input_device_name: String,
    output_device: String,
    output_device_name: String,
) -> Result<audio_devices::AudioDeviceInfo, String> {
    if !matches!(input_device.as_str(), "windows_default" | "earbuds" | "named" | "laptop_microphone") {
        return Err("unsupported input device mode".to_string());
    }
    if !matches!(output_device.as_str(), "windows_default" | "earbuds" | "named") {
        return Err("unsupported output device mode".to_string());
    }
    if input_device == "named" && input_device_name.trim().is_empty() {
        return Err("choose a named input device".to_string());
    }
    if output_device == "named" && output_device_name.trim().is_empty() {
        return Err("choose a named output device".to_string());
    }

    let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
    let previous = (
        current.input_device.clone(),
        current.input_device_name.clone(),
        current.output_device.clone(),
        current.output_device_name.clone(),
    );
    current.input_device = input_device;
    current.input_device_name = input_device_name.trim().to_string();
    current.output_device = output_device;
    current.output_device_name = output_device_name.trim().to_string();
    if let Err(error) = settings::save(&settings::app_settings_path(), &current) {
        current.input_device = previous.0;
        current.input_device_name = previous.1;
        current.output_device = previous.2;
        current.output_device_name = previous.3;
        return Err(error);
    }
    audio_devices::get_info(&current)
}

#[tauri::command]
fn get_runtime_status(status: State<'_, RuntimeStatus>) -> Result<serde_json::Value, String> {
    status
        .lock()
        .map(|value| value.clone())
        .map_err(|_| "runtime status unavailable".to_string())
}

fn update_runtime_status(status: &RuntimeStatus, key: &str, value: serde_json::Value) {
    if let Ok(mut snapshot) = status.lock() {
        snapshot[key] = value;
    }
}

fn emit_assistant_state(
    app: &tauri::AppHandle,
    status: &RuntimeStatus,
    state: &str,
    message: Option<String>,
) {
    update_runtime_status(status, "assistant_state", serde_json::json!(state));
    update_runtime_status(
        status,
        "assistant_message",
        message.clone().map(serde_json::Value::String).unwrap_or(serde_json::Value::Null),
    );
    let mut payload = serde_json::json!({ "state": state });
    if let Some(message) = message {
        payload["message"] = serde_json::json!(message);
    }
    let _ = app.emit("assistant-state", payload);
}

fn assistant_state_for_voice_state(state: &str) -> &'static str {
    match state.to_ascii_lowercase().as_str() {
        "idle" => "idle",
        "listening" => "listening",
        "transcribing" | "thinking" => "thinking",
        "speaking" => "speaking",
        "confirming" => "confirming",
        "error" => "error",
        _ => "idle",
    }
}

#[tauri::command]
fn get_assistant_state(status: State<'_, RuntimeStatus>) -> Result<serde_json::Value, String> {
    let snapshot = status.lock().map_err(|_| "assistant state unavailable".to_string())?;
    Ok(serde_json::json!({
        "state": snapshot.get("assistant_state").and_then(serde_json::Value::as_str).unwrap_or("idle"),
        "message": snapshot.get("assistant_message").and_then(serde_json::Value::as_str),
    }))
}

fn browser_name_matches(name: &str) -> bool {
    let normalized = normalize_app_name(name);
    normalized == "chrome"
        || normalized.contains("chrome")
        || normalized == "msedge"
        || normalized.contains("edge")
        || normalized == "browser"
        || normalized == "defaultbrowser"
        || normalized == "webbrowser"
}

fn browser_is_allowed(apps: &[String]) -> bool {
    apps.iter().any(|app| browser_name_matches(app))
}

fn blocked_app_name(name: &str) -> bool {
    matches!(name.trim().to_ascii_lowercase().as_str(), "cmd" | "powershell" | "pwsh" | "bash" | "sh" | "python" | "python.exe" | "node" | "node.exe")
}

pub(crate) fn normalize_app_name(name: &str) -> String {
    let trimmed = name.trim().trim_matches('"');
    let without_ext = trimmed
        .strip_suffix(".lnk")
        .or_else(|| trimmed.strip_suffix(".url"))
        .or_else(|| trimmed.strip_suffix(".exe"))
        .or_else(|| trimmed.strip_suffix(".bat"))
        .or_else(|| trimmed.strip_suffix(".cmd"))
        .unwrap_or(trimmed);
    without_ext
        .replace(['-', '_', '.', ' '], "")
        .to_ascii_lowercase()
}

fn app_name_matches_allowed(allowed: &str, requested: &str) -> bool {
    let allowed_norm = normalize_app_name(allowed);
    let requested_norm = normalize_app_name(requested);
    if allowed_norm == requested_norm {
        return true;
    }
    if allowed_norm.is_empty() || requested_norm.is_empty() {
        return false;
    }
    allowed_norm.contains(&requested_norm) || requested_norm.contains(&allowed_norm)
}

fn browser_permission_error() -> String {
    "Browser access is disabled in Crowkey. Turn on Chrome in Permissions, then open Windows Settings > Apps > Default apps and set a browser as the default. If Chrome is still blocked, allow it in the Windows browser permission prompt.".to_string()
}

fn powershell_literal(value: &str) -> String {
    value
        .replace("'", "''")
        .replace("’", "''")
        .replace("‘", "''")
}

fn join_display_names(values: &[String]) -> String {
    match values {
        [] => String::new(),
        [one] => one.clone(),
        [first, second] => format!("{first} or {second}"),
        _ => {
            let mut joined = values[..values.len() - 1].join(", ");
            joined.push_str(", or ");
            joined.push_str(values.last().unwrap());
            joined
        }
    }
}

fn app_alias_matches(allowed: &str, requested: &str) -> bool {
    if app_name_matches_allowed(allowed, requested) {
        return true;
    }
    let allowed_norm = normalize_app_name(allowed);
    let requested_norm = normalize_app_name(requested);
    if allowed_norm.is_empty() || requested_norm.is_empty() {
        return false;
    }
    let allowed_tokens = allowed_norm.split(|ch: char| !ch.is_alphanumeric()).filter(|part| !part.is_empty()).collect::<Vec<_>>();
    let requested_tokens = requested_norm.split(|ch: char| !ch.is_alphanumeric()).filter(|part| !part.is_empty()).collect::<Vec<_>>();
    allowed_tokens.iter().any(|token| requested_tokens.iter().any(|candidate| token == candidate || allowed_norm.contains(candidate) || requested_norm.contains(token)))
}

fn matching_allowed_apps(requested: &str, allowed_apps: &[String]) -> Vec<String> {
    allowed_apps
        .iter()
        .filter(|allowed| app_alias_matches(allowed, requested))
        .cloned()
        .collect()
}

fn app_resolution_error(requested: &str, allowed_apps: &[String]) -> String {
    let matches = matching_allowed_apps(requested, allowed_apps);
    if matches.len() > 1 {
        return format!("{} isn't an app I can open. Did you mean {}?", requested, join_display_names(&matches));
    }
    if matches.len() == 1 {
        return format!("{} isn't an app I can open. Did you mean {}?", requested, matches[0]);
    }
    let closest = allowed_apps.iter().take(5).cloned().collect::<Vec<_>>();
    if closest.is_empty() {
        return format!("{} isn't an app I can open.", requested);
    }
    format!("{} isn't an app I can open. Closest allowed apps are {}.", requested, join_display_names(&closest))
}

fn resolve_shortcut_target(path: &std::path::Path) -> Option<std::path::PathBuf> {
    if !path.exists() || path.extension().and_then(|value| value.to_str()).map(|value| value.eq_ignore_ascii_case("lnk")).unwrap_or(false) == false {
        return Some(path.to_path_buf());
    }
    let script = format!(
        "try {{ $shell = New-Object -ComObject WScript.Shell; $link = $shell.CreateShortcut('{}'); if ($link -and $link.TargetPath) {{ $link.TargetPath }} }} catch {{ }}",
        powershell_literal(&path.to_string_lossy())
    );
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .ok()?;
    let target = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if target.is_empty() {
        return None;
    }
    let candidate = std::path::PathBuf::from(&target);
    if candidate.exists() { Some(candidate) } else { None }
}

fn path_in_trusted_app_root(path: &std::path::Path) -> bool {
    let lowered = path.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    let start_menu = [
        std::env::var("APPDATA").map(std::path::PathBuf::from).unwrap_or_else(|_| std::path::PathBuf::from(".")).join(r"Microsoft\Windows\Start Menu\Programs"),
        std::env::var("PROGRAMDATA").map(std::path::PathBuf::from).unwrap_or_else(|_| std::path::PathBuf::from(r"C:\ProgramData")).join(r"Microsoft\Windows\Start Menu\Programs"),
        std::env::var("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_else(|_| std::path::PathBuf::from(".")).join(r"Programs"),
        std::path::PathBuf::from(r"C:\Program Files"),
        std::path::PathBuf::from(r"C:\Program Files (x86)"),
        std::env::var("USERPROFILE").map(std::path::PathBuf::from).unwrap_or_else(|_| std::path::PathBuf::from(r"C:\Users\Default")),
    ];
    let normalized_roots = start_menu.iter().map(|root| root.to_string_lossy().replace('/', "\\").to_ascii_lowercase()).collect::<Vec<_>>();
    normalized_roots.iter().any(|root| lowered.starts_with(root))
}

fn app_path_matches_name(path: &std::path::Path, app_name: &str) -> bool {
    let normalized = normalize_app_name(app_name);
    if normalized.is_empty() { return false; }
    let path_text = path.to_string_lossy().to_ascii_lowercase();
    let stem = path.file_stem().map(|name| normalize_app_name(&name.to_string_lossy())).unwrap_or_default();
    let parent = path.parent().map(|parent| normalize_app_name(&parent.to_string_lossy())).unwrap_or_default();
    if path_text.contains(&normalized) || stem == normalized || stem.contains(&normalized) || parent.contains(&normalized) {
        return true;
    }
    let tokens = normalized
        .split(|ch: char| ch == ' ' || ch == '-' || ch == '_' || ch == '.')
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>();
    if tokens.is_empty() { return false; }
    tokens.iter().all(|token| path_text.contains(token) || stem.contains(token) || parent.contains(token))
}

fn find_app_in_common_windows_dirs(app_name: &str) -> Option<std::path::PathBuf> {
    let app_name = app_name.trim();
    if app_name.is_empty() { return None; }
    let roots = [
        std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from),
        std::env::var_os("PROGRAMFILES").map(std::path::PathBuf::from),
        std::env::var_os("PROGRAMFILES(X86)").map(std::path::PathBuf::from),
        std::env::var_os("PROGRAMDATA").map(std::path::PathBuf::from),
        std::env::var_os("USERPROFILE").map(std::path::PathBuf::from),
        std::env::var_os("APPDATA").map(std::path::PathBuf::from),
    ];

    fn walk(dir: &std::path::Path, app_name: &str, depth: usize, matches: &mut Vec<std::path::PathBuf>) {
        if depth > 4 || !dir.exists() { return; }
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, app_name, depth + 1, matches);
                    continue;
                }
                let ext = path.extension().and_then(|value| value.to_str()).unwrap_or("");
                if ["exe", "lnk", "bat", "cmd"].iter().any(|kind| ext.eq_ignore_ascii_case(kind))
                    && app_path_matches_name(&path, app_name)
                {
                    matches.push(path);
                }
            }
        }
    }

    let mut matches = Vec::new();
    for root in roots.into_iter().flatten() {
        walk(&root, app_name, 0, &mut matches);
    }
    matches.into_iter().next()
}

pub(crate) fn resolve_allowed_app_path(settings: &settings::Settings, app_name: &str) -> Result<std::path::PathBuf, String> {
    let normalized = app_name.trim();
    if normalized.is_empty() {
        return Err("App name is required.".into());
    }
    if blocked_app_name(normalized) {
        return Err("This app is blocked by Crowkey for safety.".into());
    }

    let matching = matching_allowed_apps(normalized, &settings.allowed_apps);
    if matching.is_empty() {
        return Err(app_resolution_error(normalized, &settings.allowed_apps));
    }
    let selected = matching.iter().find(|allowed| allowed.eq_ignore_ascii_case(normalized)).cloned().unwrap_or_else(|| matching[0].clone());

    let requested_is_browser = browser_name_matches(normalized) || browser_name_matches(&selected);
    let lookup_names = [
        selected.clone(),
        normalized.to_string(),
        normalized.replace(".exe", ""),
        selected.replace(".exe", ""),
        selected.replace(".lnk", ""),
    ];
    let mut absolute_candidates: Vec<std::path::PathBuf> = Vec::new();
    if requested_is_browser {
        absolute_candidates.extend([
            std::path::PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            std::path::PathBuf::from(r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"),
            std::path::PathBuf::from(r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"),
            std::path::PathBuf::from(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
        ]);
    }
    absolute_candidates.push(std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe"));

    let mut candidate_paths = Vec::new();
    for name in &lookup_names {
        let trimmed = name.trim();
        if trimmed.is_empty() { continue; }
        if let Ok(path) = std::path::PathBuf::from(trimmed).canonicalize() {
            if path.exists() && path.is_file() {
                candidate_paths.push(path);
            }
        }
        for base in &absolute_candidates {
            if base.exists() && app_path_matches_name(base, trimmed) {
                candidate_paths.push(base.clone());
            }
        }
        if !trimmed.contains(['\\', '/']) {
            if let Some(found) = find_app_in_common_windows_dirs(trimmed) {
                candidate_paths.push(found);
            }
        }
    }

    let mut verified = Vec::new();
    for path in candidate_paths {
        let concrete = if path.extension().and_then(|value| value.to_str()).map(|value| value.eq_ignore_ascii_case("lnk")).unwrap_or(false) {
            resolve_shortcut_target(&path).unwrap_or(path.clone())
        } else {
            path.clone()
        };
        if concrete.exists() && concrete.is_file() && path_in_trusted_app_root(&concrete) {
            verified.push(concrete);
        }
    }

    if verified.is_empty() {
        if matching.len() > 1 && !selected.eq_ignore_ascii_case(normalized) {
            return Err(format!("{} isn't an app I can open. Did you mean {}?", normalized, join_display_names(&matching)));
        }
        return Err(app_resolution_error(normalized, &settings.allowed_apps));
    }

    let best = verified.into_iter().fold(None, |best: Option<std::path::PathBuf>, path| match best {
        None => Some(path),
        Some(existing) => {
            let existing_norm = normalize_app_name(&existing.to_string_lossy());
            let path_norm = normalize_app_name(&path.to_string_lossy());
            let desired_norm = normalize_app_name(&selected);
            if path_norm.contains(&desired_norm) || desired_norm.contains(&path_norm) || existing_norm.len() > path_norm.len() {
                Some(existing)
            } else {
                Some(path)
            }
        }
    }).unwrap();

    if !best.exists() || !best.is_file() {
        return Err(format!("{} isn't an app I can open. The resolved path no longer exists.", normalized));
    }
    if !path_in_trusted_app_root(&best) {
        return Err(format!("{} isn't an app I can open. The resolved path is outside a trusted app folder.", normalized));
    }
    Ok(best)
}

pub(crate) fn launch_allowed_app(settings: &settings::Settings, app_name: &str) -> Result<String, String> {
    let resolved = resolve_allowed_app_path(settings, app_name)?;
    let extension = resolved.extension().and_then(|ext| ext.to_str()).unwrap_or("").to_ascii_lowercase();
    let launch_path = if extension == "lnk" {
        resolved.clone()
    } else {
        resolved.clone()
    };
    let status = if extension == "lnk" {
        std::process::Command::new("explorer.exe").arg(&launch_path).status().map_err(|error| format!("launch shortcut: {error}"))?
    } else {
        std::process::Command::new(&launch_path).status().map_err(|error| format!("launch app: {error}"))?
    };
    if !status.success() {
        return Err(format!("The app '{}' could not be launched.", app_name));
    }
    Ok(format!("Opened: {}", app_name.trim()))
}

fn launch_browser_url(target: &str) -> Result<(), String> {
    if let Some(chrome_path) = chrome_executable_path() {
        let status = std::process::Command::new(chrome_path)
            .arg(target)
            .status()
            .map_err(|error| format!("launch Chrome: {error}"))?;
        if status.success() {
            return Ok(());
        }
    }

    let status = std::process::Command::new("explorer.exe")
        .arg(target)
        .status()
        .map_err(|error| format!("launch default browser: {error}"))?;
    if !status.success() {
        return Err("The default browser could not be launched. Open Windows Settings > Apps > Default apps and set a browser.".to_string());
    }
    Ok(())
}

fn url_encode(value: &str) -> String {
    value
        .chars()
        .flat_map(|ch| match ch {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => vec![ch],
            ' ' => vec!['+'],
            _ => {
                let mut encoded = [0u8; 4];
                let bytes = ch.encode_utf8(&mut encoded).as_bytes();
                bytes.iter().flat_map(|byte| [ '%', hex_digit(*byte >> 4), hex_digit(*byte & 0x0F)]).collect()
            }
        })
        .collect()
}

fn hex_digit(value: u8) -> char {
    match value {
        0..=9 => (b'0' + value) as char,
        _ => (b'A' + (value - 10)) as char,
    }
}

fn chrome_executable_path() -> Option<std::path::PathBuf> {
    let mut candidates = vec![
        std::path::PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
        std::path::PathBuf::from(r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"),
    ];
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(std::path::PathBuf::from(local_app_data).join("Google\\Chrome\\Application\\chrome.exe"));
    }
    candidates.into_iter().find(|candidate| candidate.exists())
}

#[tauri::command]
fn open_windows_browser_settings() -> Result<(), String> {
    let status = std::process::Command::new("cmd")
        .args(["/C", "start", "", "ms-settings:defaultapps"])
        .status()
        .map_err(|error| format!("launch Windows settings: {error}"))?;
    if !status.success() {
        return Err("Windows settings could not be opened for browser permissions.".to_string());
    }
    Ok(())
}

#[tauri::command]
fn open_browser_if_allowed(settings: State<'_, settings::Store>, search_query: Option<String>) -> Result<String, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    if !browser_is_allowed(&current.allowed_apps) {
        return Err(browser_permission_error());
    }

    let target = match search_query.filter(|value| !value.trim().is_empty()) {
        Some(query) => format!("https://www.google.com/search?q={}", &url_encode(&query)),
        None => "https://www.google.com".to_string(),
    };

    launch_browser_url(&target).map(|_| {
        if chrome_executable_path().is_some() {
            "Chrome opened".to_string()
        } else {
            "Default browser opened".to_string()
        }
    }).or_else(|error| {
        if current.allowed_apps.iter().any(|app| app.eq_ignore_ascii_case("Chrome") || app.eq_ignore_ascii_case("Google Chrome")) {
            Err(format!("{error} Open Windows Settings > Apps > Default apps and choose a browser, then try again."))
        } else {
            Err(browser_permission_error())
        }
    })
}

#[tauri::command]
fn request_action_gate(
    settings: State<'_, settings::Store>,
    capability_id: String,
    tool_name: String,
    args: serde_json::Value,
    user_confirmed: Option<bool>,
) -> Result<serde_json::Value, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    capabilities::request_action(&current, &capability_id, &tool_name, &args, user_confirmed)
}

#[tauri::command]
fn calendar_status(settings: State<'_, settings::Store>) -> Result<calendar::CalendarStatus, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    Ok(calendar::calendar_status(&current))
}

#[tauri::command]
fn calendar_set_provider(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
    provider: String,
) -> Result<calendar::CalendarStatus, String> {
    let normalized = provider.trim().to_ascii_lowercase();
    if !matches!(normalized.as_str(), "local" | "google") {
        return Err("Unsupported calendar provider".to_string());
    }
    {
        let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
        current.calendar_provider = normalized;
    }
    let status = {
        let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
        let status = calendar::calendar_status(&current);
        let _ = settings::save(&settings::app_settings_path(), &current);
        status
    };
    let _ = app.emit("calendar-status", &status);
    Ok(status)
}

#[tauri::command]
fn calendar_get_permissions(settings: State<'_, settings::Store>) -> Result<serde_json::Value, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    Ok(serde_json::json!({
        "access_level": current.calendar_access_level,
        "permissions": current.calendar_action_rules
    }))
}

#[tauri::command]
fn calendar_set_permissions(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
    access_level: Option<String>,
    permissions: Option<std::collections::BTreeMap<String, String>>,
) -> Result<serde_json::Value, String> {
    let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
    if let Some(level) = access_level {
        current.calendar_access_level = match level.trim().to_ascii_lowercase().as_str() {
            "read_add" | "read_and_add" => "read_add".to_string(),
            "full" => "full".to_string(),
            "read_only" | "read" => "read_only".to_string(),
            _ => "read_only".to_string(),
        };
    }
    if let Some(rules) = permissions {
        for (action, rule) in rules {
            let normalized = match rule.trim().to_ascii_lowercase().as_str() {
                "always" if matches!(action.as_str(), "move_event" | "delete_event") => "ask".to_string(),
                "always" => "always".to_string(),
                "block" => "block".to_string(),
                _ => "ask".to_string(),
            };
            current.calendar_action_rules.insert(action, normalized);
        }
    }
    settings::save(&settings::app_settings_path(), &current)?;
    eprintln!(
        "[crowkey] calendar permissions saved: access_level={}",
        current.calendar_access_level
    );
    let result = serde_json::json!({
        "access_level": current.calendar_access_level,
        "permissions": current.calendar_action_rules
    });
    let _ = app.emit("calendar-status", calendar::calendar_status(&current));
    Ok(result)
}

#[tauri::command]
fn calendar_save_permissions(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
    access_level: calendar::CalendarAccessLevel,
    permissions: std::collections::BTreeMap<String, String>,
) -> Result<serde_json::Value, String> {
    let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
    current.calendar_access_level = access_level.as_str().to_string();
    for (action, rule) in permissions {
        let normalized = match rule.trim().to_ascii_lowercase().as_str() {
            "always" if matches!(action.as_str(), "move_event" | "delete_event") => "ask".to_string(),
            "always" => "always".to_string(),
            "block" => "block".to_string(),
            _ => "ask".to_string(),
        };
        current.calendar_action_rules.insert(action, normalized);
    }
    settings::save(&settings::app_settings_path(), &current)?;
    eprintln!("[crowkey] calendar permissions save: access_level={}", current.calendar_access_level);
    let result = serde_json::json!({
        "access_level": current.calendar_access_level,
        "permissions": current.calendar_action_rules
    });
    let _ = app.emit("calendar-status", calendar::calendar_status(&current));
    Ok(result)
}

#[tauri::command]
fn calendar_connect_google(app: tauri::AppHandle, settings: State<'_, settings::Store>) -> Result<calendar::CalendarStatus, String> {
    let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
    current.calendar_provider = "google".to_string();
    current.google_calendar_email = None;
    current.google_calendar_connected = false;
    let status = calendar::calendar_status(&current);
    let _ = app.emit("calendar-status", &status);
    drop(current);

    match calendar::connect_google() {
        Ok(email) => {
            let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
            current.google_calendar_email = Some(email);
            current.google_calendar_connected = true;
            settings::save(&settings::app_settings_path(), &current)?;
            let status = calendar::calendar_status(&current);
            let _ = app.emit("calendar-status", &status);
            Ok(status)
        }
        Err(error) => {
            let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
            if error.starts_with("Setup needed") {
                current.calendar_provider = "google".to_string();
                current.google_calendar_email = None;
                current.google_calendar_connected = false;
            } else {
                current.calendar_provider = "local".to_string();
                current.google_calendar_email = None;
                current.google_calendar_connected = false;
            }
            let status = calendar::calendar_status(&current);
            let _ = app.emit("calendar-status", &status);
            Err(error)
        }
    }
}

#[tauri::command]
fn calendar_disconnect(app: tauri::AppHandle, settings: State<'_, settings::Store>) -> Result<calendar::CalendarStatus, String> {
    let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
    mail::delete_calendar_token_local()?;
    current.calendar_provider = "local".to_string();
    current.google_calendar_email = None;
    current.google_calendar_connected = false;
    settings::save(&settings::app_settings_path(), &current)?;
    let status = calendar::calendar_status(&current);
    let _ = app.emit("calendar-status", &status);
    Ok(status)
}

#[tauri::command]
fn calendar_test(settings: State<'_, settings::Store>) -> Result<serde_json::Value, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let provider = calendar::selected_provider(&current);
    let now = chrono::Utc::now();
    let events = provider.list_events(now, now + chrono::Duration::days(7))?;
    Ok(serde_json::json!({ "events": events, "provider": current.calendar_provider }))
}

#[tauri::command]
fn mail_status(settings: State<'_, settings::Store>) -> Result<mail::MailStatus, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    Ok(mail::mail_status(&current))
}

#[tauri::command]
fn mail_set_provider(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
    provider: String,
) -> Result<mail::MailStatus, String> {
    let normalized = provider.trim().to_ascii_lowercase();
    if !matches!(normalized.as_str(), "local" | "gmail") {
        return Err("Unsupported mail provider.".to_string());
    }
    let status = {
        let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
        current.mail_provider = normalized;
        settings::save(&settings::app_settings_path(), &current)?;
        mail::mail_status(&current)
    };
    let _ = app.emit("mail-status", &status);
    mail::log_mail_action("set_provider", "allowed");
    Ok(status)
}

#[tauri::command(rename_all = "camelCase")]
fn mail_save_permissions(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
    access_level: String,
    permissions: std::collections::BTreeMap<String, String>,
) -> Result<mail::MailStatus, String> {
    let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
    let normalized_level = mail::normalize_access_level(&access_level);
    if normalized_level != access_level {
        return Err("Choose a valid mail access level.".to_string());
    }
    current.mail_access_level = normalized_level;
    for action in ["list", "read", "search", "draft", "send"] {
        if let Some(rule) = permissions.get(action) {
            current.mail_action_rules.insert(
                action.to_string(),
                mail::normalize_action_rule(action, rule),
            );
        }
    }
    settings::save(&settings::app_settings_path(), &current)?;
    let status = mail::mail_status(&current);
    let _ = app.emit("mail-status", &status);
    mail::log_mail_action("save_permissions", "allowed");
    Ok(status)
}

#[tauri::command]
fn mail_connect_gmail(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
) -> Result<mail::MailStatus, String> {
    let generation = mail::begin_gmail_sign_in();
    let level = {
        let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
        current.mail_provider = "gmail".to_string();
        let mut status = mail::mail_status(&current);
        status.gmail_status = "Connecting".to_string();
        status.status_reason = Some("Waiting for Google sign-in.".to_string());
        mail::log_mail_status_change(&status);
        let _ = app.emit("mail-status", &status);
        current.mail_access_level.clone()
    };
    match mail::connect_gmail(&level, generation) {
        Ok(email) => {
            if !mail::gmail_sign_in_is_current(generation) {
                let error = "cancelled: Sign-in cancelled because a newer flow started.".to_string();
                mail::log_mail_failure("connect_gmail", &error);
                return Err(error);
            }
            let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
            current.google_mail_email = Some(email);
            current.google_mail_connected = true;
            settings::save(&settings::app_settings_path(), &current)?;
            let status = mail::mail_status(&current);
            let _ = app.emit("mail-status", &status);
            mail::log_mail_action("connect_gmail", "allowed");
            Ok(status)
        }
        Err(error) => {
            if mail::gmail_sign_in_is_current(generation) {
                if let Ok(current) = settings.read() {
                    let mut status = mail::mail_status(&current);
                    status.status_reason = Some(error.clone());
                    mail::log_mail_status_change(&status);
                    let _ = app.emit("mail-status", &status);
                }
            }
            mail::log_mail_failure("connect_gmail", &error);
            Err(error)
        }
    }
}

#[tauri::command]
fn mail_cancel_connect(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
) -> Result<mail::MailStatus, String> {
    mail::cancel_gmail_sign_in();
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let mut status = mail::mail_status(&current);
    status.status_reason = Some("Sign-in cancelled.".to_string());
    mail::log_mail_status_change(&status);
    let _ = app.emit("mail-status", &status);
    mail::log_mail_action("cancel_connect_gmail", "cancelled");
    Ok(status)
}

#[tauri::command]
fn mail_disconnect(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
) -> Result<mail::MailStatus, String> {
    mail::disconnect_gmail_local()?;
    let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
    current.mail_provider = "local".to_string();
    current.mail_access_level = mail::default_access_level();
    current.google_mail_email = None;
    current.google_mail_connected = false;
    current.mail_action_rules = mail::default_action_rules();
    settings::save(&settings::app_settings_path(), &current)?;
    let status = mail::mail_status(&current);
    let _ = app.emit("mail-status", &status);
    mail::log_mail_action("disconnect_gmail", "allowed");
    Ok(status)
}

#[tauri::command]
fn mail_disconnect_all(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
) -> Result<serde_json::Value, String> {
    mail::disconnect_all_google()?;
    let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
    current.calendar_provider = "local".to_string();
    current.google_calendar_email = None;
    current.google_calendar_connected = false;
    current.mail_provider = "local".to_string();
    current.google_mail_email = None;
    current.google_mail_connected = false;
    current.mail_access_level = mail::default_access_level();
    current.mail_action_rules = mail::default_action_rules();
    settings::save(&settings::app_settings_path(), &current)?;
    let calendar_status = calendar::calendar_status(&current);
    let mail_status = mail::mail_status(&current);
    let _ = app.emit("calendar-status", &calendar_status);
    let _ = app.emit("mail-status", &mail_status);
    mail::log_mail_action("disconnect_all_google", "allowed");
    Ok(serde_json::json!({ "calendar": calendar_status, "mail": mail_status }))
}

#[tauri::command]
fn mail_test(settings: State<'_, settings::Store>) -> Result<serde_json::Value, String> {
    let result = (|| {
        let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
        let provider = mail::selected_provider(&current);
        let newest = provider.list_emails(None, None, 1)?;
        let email = newest.first().ok_or_else(|| "No emails were found.".to_string())?;
        Ok(serde_json::json!({ "sender": email.sender_name, "subject": email.subject }))
    })();
    mail::log_mail_action("test_connection", if result.is_ok() { "allowed" } else { "failed" });
    result
}

fn system_status_summary() -> Result<serde_json::Value, String> {
    let mut summary = serde_json::json!({
        "battery": null,
        "ram": null,
        "cpu": null,
        "wifi": null,
    });
    let output = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-CimInstance -ClassName Win32_ComputerSystem | Select-Object -ExpandProperty Model; Get-CimInstance -ClassName Win32_OperatingSystem | Select-Object @{Name='TotalVisibleMemorySize';Expression={[math]::Round($_.TotalVisibleMemorySize / 1024 / 1024, 2)}}; Get-CimInstance -ClassName Win32_Battery -ErrorAction SilentlyContinue | Select-Object -ExpandProperty EstimatedChargeRemaining -ErrorAction SilentlyContinue; (Get-NetAdapter -Physical | Where-Object {$_.Status -eq 'Up'} | Select-Object -First 1 -ExpandProperty Name) 2>$null",
        ])
        .output()
        .map_err(|error| format!("system query: {error}"))?;
    if output.status.success() {
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
        if lines.len() >= 1 { summary["cpu"] = serde_json::Value::String(lines[0].trim().to_string()); }
        if lines.len() >= 2 { summary["ram"] = serde_json::Value::String(lines[1].trim().to_string()); }
        if lines.len() >= 3 { summary["battery"] = serde_json::Value::String(lines[2].trim().to_string()); }
        if lines.len() >= 4 { summary["wifi"] = serde_json::Value::String(lines[3].trim().to_string()); }
    }
    Ok(summary)
}

#[tauri::command]
fn system_status(settings: State<'_, settings::Store>, kind: Option<String>) -> Result<serde_json::Value, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let args = serde_json::json!({ "kind": kind.as_deref().unwrap_or("") });
    capabilities::request_action(&current, "system_status", "system_status", &args, Some(true))?;
    let summary = system_status_summary()?;
    Ok(match kind.as_deref() {
        Some("battery") => summary["battery"].clone(),
        Some("ram") => summary["ram"].clone(),
        Some("cpu") => summary["cpu"].clone(),
        Some("wifi") => summary["wifi"].clone(),
        _ => summary,
    })
}

#[tauri::command]
fn media_and_volume(settings: State<'_, settings::Store>, action: String, value: Option<f64>) -> Result<String, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let args = serde_json::json!({ "action": action, "value": value });
    capabilities::request_action(&current, "media_and_volume", "media_and_volume", &args, Some(true))?;
    let action_norm = action.trim();
    match action_norm {
        "volume_up" | "volume_down" | "mute" | "play_pause" | "next" | "previous" => {
            let script = format!(
                "$wshell = New-Object -ComObject WScript.Shell; switch ('{}') {{ 'volume_up' {{ $wshell.SendKeys([char]175) }} 'volume_down' {{ $wshell.SendKeys([char]174) }} 'mute' {{ $wshell.SendKeys([char]173) }} 'play_pause' {{ $wshell.SendKeys([char]32) }} 'next' {{ $wshell.SendKeys('^{{RIGHT}}') }} 'previous' {{ $wshell.SendKeys('^{{LEFT}}') }} }}",
                action_norm
            );
            let output = std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    &script,
                ])
                .output()
                .map_err(|error| format!("media action: {error}"))?;
            if output.status.success() { return Ok(format!("{action_norm} ok")); }
            return Err(format!("Failed to send media command: {action_norm}"));
        }
        "set_volume" => {
            let target = value.unwrap_or(0.5);
            let level = target.clamp(0.0, 1.0) * 100.0;
            let output = std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    &format!("(New-Object -ComObject WScript.Shell).SendKeys('%{{Volume {}}}')", level as i32),
                ])
                .output()
                .map_err(|error| format!("volume set: {error}"))?;
            if output.status.success() { return Ok(format!("volume set to {target}")); }
            return Err("Failed to set volume".into());
        }
        _ => Err(format!("Unsupported media action '{action}'")),
    }
}

#[tauri::command]
fn timers_and_notes(settings: State<'_, settings::Store>, action: String, value: Option<String>) -> Result<String, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let args = serde_json::json!({ "action": action, "value": value });
    capabilities::request_action(&current, "timers_and_notes", "timers_and_notes", &args, Some(true))?;
    match action.as_str() {
        "note" => {
            let note = value.unwrap_or_default();
            if note.trim().is_empty() { return Err("note text is required".into()); }
            let path = std::env::var_os("APPDATA").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))).join("Crowkey").join("notes.txt");
            if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(|error| format!("notes dir: {error}"))?; }
            let mut existing = std::fs::read_to_string(&path).unwrap_or_default();
            existing.push_str(&format!("\n{}\n", note));
            std::fs::write(&path, existing).map_err(|error| format!("save note: {error}"))?;
            Ok("Note saved".into())
        }
        "timer" => {
            let seconds = value.and_then(|value| value.parse::<u64>().ok()).unwrap_or(60);
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(seconds));
                let _ = std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", "[console]::beep(800, 500)"]).status();
            });
            Ok(format!("Timer set for {seconds} seconds"))
        }
        _ => Err(format!("Unsupported timer action '{action}'")),
    }
}

fn canonicalize_path(path: &str) -> Result<std::path::PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() { return Err("path is required".into()); }
    let candidate = std::path::PathBuf::from(trimmed);
    let canonical = candidate.canonicalize().map_err(|error| format!("resolve path: {error}"))?;
    Ok(canonical)
}

fn normalized_windows_path(path: &std::path::Path) -> String {
    let mut value = path.to_string_lossy().replace('/', "\\");
    if let Some(unprefixed) = value.strip_prefix(r"\\?\UNC\") {
        value = format!(r"\\{}", unprefixed);
    } else if let Some(unprefixed) = value.strip_prefix(r"\\?\") {
        value = unprefixed.to_string();
    }
    value
}

fn ensure_allowed_folder(settings: &settings::Settings, path: &str) -> Result<std::path::PathBuf, String> {
    let canonical = canonicalize_path(path)?;
    let path_str = normalized_windows_path(&canonical).to_ascii_lowercase();
    let user_profile = std::env::var("USERPROFILE").unwrap_or_default();
    let user_profile_path = std::path::PathBuf::from(&user_profile);
    if normalized_windows_path(&canonical).eq_ignore_ascii_case(&normalized_windows_path(&user_profile_path)) {
        return Err("The user profile root itself is blocked for safety.".into());
    }
    if path_str.starts_with("c:\\windows") || path_str.starts_with("c:\\program files") || path_str.starts_with("c:\\program files (x86)") {
        return Err("Windows system folders are not allowed.".into());
    }
    let ok = settings.allowed_folders.iter().any(|allowed| {
        let allowed_norm = std::path::PathBuf::from(allowed).canonicalize().unwrap_or_else(|_| std::path::PathBuf::from(allowed));
        let allowed_str = normalized_windows_path(&allowed_norm).to_ascii_lowercase();
        path_str.starts_with(&allowed_str)
    });
    if !ok { return Err("Path is outside the allowed folders.".into()); }
    Ok(canonical)
}

#[tauri::command]
fn read_files(settings: State<'_, settings::Store>, path: String, mode: Option<String>) -> Result<serde_json::Value, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let file_path = ensure_allowed_folder(&current, &path)?;
    let args = serde_json::json!({ "path": file_path.to_string_lossy(), "mode": mode.clone().unwrap_or_else(|| "read".to_string()) });
    capabilities::request_action(&current, "read_files", "read_text_file", &args, Some(true))?;
    if file_path.is_dir() {
        let mut entries = Vec::new();
        for item in std::fs::read_dir(&file_path).map_err(|error| format!("list folder: {error}"))? {
            let entry = item.map_err(|error| format!("list folder entry: {error}"))?;
            entries.push(entry.file_name().to_string_lossy().to_string());
        }
        return Ok(serde_json::json!({ "entries": entries }));
    }
    let bytes = std::fs::read(&file_path).map_err(|error| format!("read file: {error}"))?;
    let content = String::from_utf8_lossy(&bytes).to_string();
    Ok(serde_json::json!({ "content": content.chars().take(1_048_576).collect::<String>() }))
}

#[tauri::command]
fn open_app_if_allowed(settings: State<'_, settings::Store>, app_name: String) -> Result<String, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let args = serde_json::json!({ "name": app_name });
    capabilities::request_action(&current, "open_apps", "open_app", &args, Some(true))?;
    launch_allowed_app(&current, &app_name)
}

#[tauri::command]
fn open_website_or_search(settings: State<'_, settings::Store>, query: Option<String>, url: Option<String>) -> Result<String, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let query_value = query.clone();
    let url_value = url.clone();
    let target = query_value
        .filter(|value| !value.trim().is_empty())
        .map(|value| format!("https://www.google.com/search?q={}", url_encode(&value)))
        .or_else(|| url_value.filter(|value| !value.trim().is_empty()));
    let args = serde_json::json!({ "query": query, "url": url });
    capabilities::request_action(&current, "open_websites_and_search", "open_website", &args, Some(true))?;
    let target = target.ok_or_else(|| "A URL or search query is required".to_string())?;
    if !target.starts_with("https://") {
        return Err("Only https:// URLs may be opened.".into());
    }
    launch_browser_url(&target)
        .map(|_| "Browser opened".to_string())
        .or_else(|error| Err(error))
}

fn memory_db_path(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|error| format!("settings path: {error}"))?;
    Ok(dir.join("memory.db"))
}

fn check_due_reminders(app: &tauri::AppHandle, settings: &settings::Store) {
    let path = match memory_db_path(app) {
        Ok(path) => path,
        Err(_) => {
            eprintln!("[crowkey] memory scheduler: result=failed reason=database_path");
            return;
        }
    };
    let store = memory_store::SQLiteMemoryStore::new(path);
    let now = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    let due = match store.claim_due_reminders(&now) {
        Ok(due) => due,
        Err(_) => {
            eprintln!("[crowkey] memory scheduler: result=failed reason=claim_due");
            return;
        }
    };
    if due.is_empty() {
        return;
    }

    memory_store::log_memory_activity("reminder_delivery", "delivered");
    let _ = app.emit("memory-reminders-due", &due);
    let current = match settings.read() {
        Ok(current) => current.clone(),
        Err(_) => {
            eprintln!("[crowkey] memory scheduler: result=failed reason=settings");
            return;
        }
    };
    if current.speak_reminders_when_due {
        match tts::engine_for("windows") {
            Ok(engine) => {
                for reminder in due {
                    let asked_on = brain::human_calendar_date(&reminder.created_at)
                        .unwrap_or_else(|| "an earlier date".to_string());
                    let announcement = format!(
                        "On {asked_on}, you asked me to remind you about {}.",
                        reminder.text
                    );
                    if engine.speak(&announcement, &current, &|| false).is_err() {
                        eprintln!("[crowkey] memory scheduler: result=failed reason=speech");
                        break;
                    }
                }
            }
            Err(_) => eprintln!("[crowkey] memory scheduler: result=failed reason=speech_engine"),
        }
    }
}

fn configured_trigger_matches(settings: &settings::Settings, gesture: &serde_json::Value) -> bool {
    if gesture.get("action").and_then(serde_json::Value::as_u64) != Some(settings.trigger_action as u64) {
        return false;
    }
    match (settings.trigger_side.as_str(), gesture.get("side").and_then(serde_json::Value::as_u64)) {
        ("any", Some(_)) => true,
        ("left", Some(1)) | ("right", Some(2)) => true,
        _ => false,
    }
}

#[tauri::command]
fn list_memory_facts(app: tauri::AppHandle, settings: State<'_, settings::Store>) -> Result<Vec<memory_store::MemoryFact>, String> {
    let _current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    store.list_facts(50).map_err(|error| format!("memory list: {error}"))
}

#[tauri::command]
fn list_bills(app: tauri::AppHandle, filter: String) -> Result<Vec<memory_store::Bill>, String> {
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    store.list_bills(&filter, 10).map_err(|_| "Bills are unavailable.".to_string())
}

#[tauri::command]
fn reset_demo_bills(app: tauri::AppHandle) -> Result<(), String> {
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    store.reset_sample_bills().map_err(|_| "Demo bills could not be reset.".to_string())?;
    memory_store::log_bill_activity("reset_demo_bills", None, "completed");
    Ok(())
}

#[tauri::command]
fn add_memory_fact(app: tauri::AppHandle, settings: State<'_, settings::Store>, text: String, category: String) -> Result<memory_store::MemoryFact, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    if !current.memory_enabled { return Err("memory is disabled".to_string()); }
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    let id = store.add_fact(&text, &category, None).map_err(|error| format!("memory add: {error}"))?;
    let facts = store.list_facts(50).map_err(|error| format!("memory list: {error}"))?;
    memory_store::log_memory_activity("remember", "completed");
    facts.into_iter().find(|fact| fact.id == id).ok_or_else(|| "memory add failed".to_string())
}

#[tauri::command]
fn toggle_memory_pin(app: tauri::AppHandle, settings: State<'_, settings::Store>, id: String, pinned: bool) -> Result<(), String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    if !current.memory_enabled { return Ok(()); }
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    store.toggle_pin(&id, pinned).map_err(|error| format!("memory pin: {error}"))?;
    memory_store::log_memory_activity("pin_memory", "completed");
    Ok(())
}

#[tauri::command]
fn delete_memory_fact(app: tauri::AppHandle, settings: State<'_, settings::Store>, id: String) -> Result<(), String> {
    let _current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    store.delete_fact(&id).map_err(|error| format!("memory delete: {error}"))?;
    memory_store::log_memory_activity("forget", "completed");
    Ok(())
}

#[tauri::command]
fn forget_everything_memory(app: tauri::AppHandle, settings: State<'_, settings::Store>) -> Result<(), String> {
    let _current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    store.forget_everything().map_err(|error| format!("memory reset: {error}"))?;
    memory_store::log_memory_activity("delete_all", "completed");
    Ok(())
}

#[tauri::command]
fn recent_memory_conversations(app: tauri::AppHandle, settings: State<'_, settings::Store>) -> Result<Vec<memory_store::ConversationSummary>, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    if !current.memory_enabled { return Ok(vec![]); }
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    store.recent_conversations(10).map_err(|error| format!("memory conversations: {error}"))
}

#[tauri::command]
fn export_memory(app: tauri::AppHandle, settings: State<'_, settings::Store>) -> Result<String, String> {
    let _current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    let data = store.export_json().map_err(|error| format!("memory export: {error}"))?;
    memory_store::log_memory_activity("export", "completed");
    Ok(data)
}

#[tauri::command]
fn retrieve_memory_context(app: tauri::AppHandle, settings: State<'_, settings::Store>, query: String) -> Result<Vec<memory_store::MemoryFact>, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    if !current.memory_enabled { return Ok(vec![]); }
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    store.top_retrieval(&query, 5).map_err(|error| format!("memory retrieve: {error}"))
}

#[tauri::command]
fn list_memory_reminders(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
    range: Option<String>,
) -> Result<Vec<memory_store::Reminder>, String> {
    let _current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    store.list_reminders(range.as_deref().unwrap_or("all"))
        .map_err(|error| format!("reminder list: {error}"))
}

#[tauri::command]
fn complete_memory_reminder(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
    id: String,
) -> Result<(), String> {
    let _current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    store.complete_reminder(&id).map_err(|error| format!("reminder complete: {error}"))?;
    memory_store::log_memory_activity("complete_reminder", "completed");
    Ok(())
}

#[tauri::command]
fn cancel_memory_reminder(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
    id: String,
) -> Result<(), String> {
    let _current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    store.cancel_reminder(&id).map_err(|error| format!("reminder cancel: {error}"))?;
    memory_store::log_memory_activity("cancel_reminder", "completed");
    Ok(())
}

#[tauri::command]
fn snooze_memory_reminder(
    app: tauri::AppHandle,
    settings: State<'_, settings::Store>,
    id: String,
    new_when: String,
) -> Result<memory_store::Reminder, String> {
    let _current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    let due = memory_store::parse_reminder_datetime(&new_when, chrono::Local::now())?;
    let due_at = due.to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    let store = memory_store::SQLiteMemoryStore::new(memory_db_path(&app)?);
    store.snooze_reminder(&id, &due_at).map_err(|error| format!("reminder snooze: {error}"))?;
    memory_store::log_memory_activity("snooze_reminder", "completed");
    store.reminder_by_id(&id).map_err(|error| format!("reminder list: {error}"))?
        .ok_or_else(|| "reminder could not be found".to_string())
}

#[tauri::command]
fn get_memory_preferences(settings: State<'_, settings::Store>) -> Result<serde_json::Value, String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?;
    Ok(serde_json::json!({
        "speak_reminders_when_due": current.speak_reminders_when_due,
    }))
}

#[tauri::command]
fn set_speak_reminders_when_due(
    settings: State<'_, settings::Store>,
    enabled: bool,
) -> Result<bool, String> {
    let mut current = settings.write().map_err(|_| "settings unavailable".to_string())?;
    let previous = current.speak_reminders_when_due;
    current.speak_reminders_when_due = enabled;
    if let Err(error) = settings::save(&settings::app_settings_path(), &current) {
        current.speak_reminders_when_due = previous;
        return Err(error);
    }
    memory_store::log_memory_activity("reminder_speech_setting", "updated");
    Ok(enabled)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    load_project_environment();
    let app_data_dir = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("Crowkey");
    let panic_log_path = app_data_dir.join("panic.log");
    std::panic::set_hook(Box::new({
        let path = panic_log_path.clone();
        move |info| {
            let location = info.location().map(|loc| format!("{}:{}", loc.file(), loc.line())).unwrap_or_else(|| "unknown".to_string());
            let message = info.to_string();
            let backtrace = std::backtrace::Backtrace::capture();
            let log_contents = format!("panic at {location}\nmessage: {message}\nbacktrace:\n{backtrace}\n");
            let _ = std::fs::create_dir_all(path.parent().unwrap_or_else(|| std::path::Path::new(".")));
            let _ = std::fs::write(&path, log_contents.as_bytes());
            eprintln!("[crowkey] panic log written to {}", path.display());
            eprintln!("{log_contents}");
        }
    }));
    println!("[crowkey] panic log: {}", panic_log_path.display());

    let settings_path = settings::app_settings_path();
    let mut startup_settings = settings::load(settings_path.clone()).unwrap_or_default();
    if audio_devices::log_selected_devices(&startup_settings).is_err() {
        eprintln!("[crowkey] audio devices: one or more devices unavailable");
    }
    if startup_settings.ai_provider.eq_ignore_ascii_case("gemini") {
        match list_gemini_models_inner() {
            Ok(models) => {
                let available = models.iter()
                    .filter(|model| model_supports_chat_and_tools(model))
                    .filter_map(|model| model.get("name").and_then(serde_json::Value::as_str))
                    .filter_map(|name| name.strip_prefix("models/").map(str::to_string))
                    .collect::<Vec<_>>();
                let selected = if available.iter().any(|name| name == &startup_settings.ai_model) {
                    startup_settings.ai_model.clone()
                } else if let Some(model) = choose_gemini_model(&models) {
                    startup_settings.ai_model = model.clone();
                    model
                } else {
                    String::new()
                };
                if !selected.is_empty() {
                    let _ = settings::save(&settings_path, &startup_settings);
                    eprintln!("[crowkey] Gemini brain model selected: {selected}");
                } else {
                    startup_settings.ai_provider = "groq".to_string();
                    startup_settings.ai_model = "openai/gpt-oss-20b".to_string();
                    let _ = settings::save(&settings_path, &startup_settings);
                    eprintln!("[crowkey] Gemini model list returned no usable chat models; falling back to Groq.");
                }
            }
            Err(error) => {
                startup_settings.ai_provider = "groq".to_string();
                startup_settings.ai_model = "openai/gpt-oss-20b".to_string();
                let _ = settings::save(&settings_path, &startup_settings);
                eprintln!("[crowkey] Gemini model discovery failed; falling back to Groq.");
                eprintln!("[crowkey] Gemini model discovery detail: {error}");
            }
        }
    }
    let selected_ai_model = startup_settings.ai_model.clone();
    let selected_ai_provider = startup_settings.ai_provider.clone();
    let runtime_status: RuntimeStatus = Arc::new(Mutex::new(serde_json::json!({
        "status": {
            "connected": false,
            "connecting": false,
            "device_name": null
        },
        "gestures": [],
        "recording": {"type": "idle"},
        "voice_state": {"state": "Idle"},
        "assistant_state": "idle",
        "assistant_message": null,
        "conversation": null,
        "last_error": null,
        "pending_approval": null,
        "current_transcript": null,
        "ai_provider": selected_ai_provider,
        "ai_model": selected_ai_model
    })));
    let settings_store = Arc::new(std::sync::RwLock::new(startup_settings));
    tauri::Builder::default()
        .manage(runtime_status)
        .manage(settings_store)
        .manage(confirmation::ApprovalBroker::default())
        .plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            eprintln!("[crowkey] existing instance received launch request: argv={argv:?}, cwd={cwd:?}");
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .setup(|app| {
            eprintln!("[crowkey] Tauri setup complete; starting backend workers");
            mail::init_activity_sink(app.handle().clone());
            memory_store::init_activity_sink(app.handle().clone());
            let settings_path = settings::app_settings_path();
            let loaded = settings::load(settings_path).map_err(std::io::Error::other)?;
            *app.state::<settings::Store>().write().map_err(|_| std::io::Error::other("settings unavailable"))? = loaded;
            let memory_settings = app.state::<settings::Store>().inner().clone();
            let scheduler_handle = app.handle().clone();
            memory_store::set_default_db_path(memory_db_path(&scheduler_handle).map_err(std::io::Error::other)?)
                .map_err(std::io::Error::other)?;
            check_due_reminders(&scheduler_handle, &memory_settings);
            let scheduler_settings = memory_settings.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
                check_due_reminders(&scheduler_handle, &scheduler_settings);
            });
            let handle = app.handle().clone();
            let runtime_status = app.state::<RuntimeStatus>().inner().clone();
            let status_events: earbuds::EventSink = Arc::new(move |payload| {
                eprintln!("[crowkey] emitting earbuds_status: {payload}");
                update_runtime_status(&runtime_status, "status", payload.clone());
                let connected = payload.get("connected").and_then(serde_json::Value::as_bool).unwrap_or(false);
                let connecting = payload.get("connecting").and_then(serde_json::Value::as_bool).unwrap_or(false);
                if connected {
                    let is_error = runtime_status.lock().ok()
                        .and_then(|snapshot| snapshot.get("assistant_state").and_then(serde_json::Value::as_str).map(|state| state == "error"))
                        .unwrap_or(false);
                    if is_error {
                        emit_assistant_state(&handle, &runtime_status, "idle", None);
                    }
                } else if let Some(error) = payload.get("error").and_then(serde_json::Value::as_str) {
                    emit_assistant_state(&handle, &runtime_status, "error", Some(format!("Earbuds disconnected: {error}")));
                } else if !connecting {
                    emit_assistant_state(&handle, &runtime_status, "error", Some("Earbuds disconnected".to_string()));
                }
                let _ = handle.emit("earbuds_status", payload);
            });
            let handle = app.handle().clone();
            let runtime_status = app.state::<RuntimeStatus>().inner().clone();
            let gesture_events: earbuds::EventSink = Arc::new(move |payload| {
                eprintln!("[crowkey] emitting gesture: {payload}");
                if let Ok(current) = memory_settings.read() {
                    if configured_trigger_matches(&current, &payload) {
                        memory_store::begin_reminder_session();
                        check_due_reminders(&handle, &memory_settings);
                    }
                }
                if let Ok(mut snapshot) = runtime_status.lock() {
                    let gestures = snapshot
                        .get("gestures")
                        .and_then(serde_json::Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut updated = vec![payload.clone()];
                    updated.extend(gestures.into_iter().take(9));
                    snapshot["gestures"] = serde_json::Value::Array(updated);
                }
                let _ = handle.emit("gesture", payload);
            });
            let handle = app.handle().clone();
            let runtime_status = app.state::<RuntimeStatus>().inner().clone();
            let voice_runtime_status = runtime_status.clone();
            let recording_events: Arc<recorder::EventSink> = Arc::new(Box::new(move |payload| {
                eprintln!("[crowkey] emitting recording: {payload}");
                update_runtime_status(&runtime_status, "recording", payload.clone());
                let _ = handle.emit("recording", payload);
            }));
            let approval_broker = app.state::<confirmation::ApprovalBroker>().inner().clone();
            let voice_events: voice_loop::EventSink = Arc::new({
                let handle = app.handle().clone();
                let runtime_status = voice_runtime_status;
                move |payload| {
                    let event_type = payload.get("type").and_then(serde_json::Value::as_str);
                    if event_type == Some("level") {
                        if let Some(level) = payload.get("level").and_then(serde_json::Value::as_f64).filter(|level| level.is_finite()) {
                            let _ = handle.emit("assistant-level", level.clamp(0.0, 1.0));
                        }
                    } else {
                        if let Some(state) = payload.get("state").and_then(serde_json::Value::as_str) {
                            update_runtime_status(&runtime_status, "voice_state", payload.clone());
                            let disconnected = runtime_status.lock().ok().and_then(|snapshot| {
                                let status = snapshot.get("status")?;
                                if status.get("connected").and_then(serde_json::Value::as_bool) != Some(false) {
                                    return None;
                                }
                                status.get("error").and_then(serde_json::Value::as_str).map(str::to_string)
                            });
                            if let Some(error) = disconnected {
                                emit_assistant_state(&handle, &runtime_status, "error", Some(format!("Earbuds disconnected: {error}")));
                            } else {
                                emit_assistant_state(&handle, &runtime_status, assistant_state_for_voice_state(state), None);
                            }
                        }
                        if event_type == Some("conversation") {
                            update_runtime_status(&runtime_status, "conversation", payload.clone());
                        }
                        if matches!(event_type, Some("transcript" | "approval_transcript")) {
                            update_runtime_status(&runtime_status, "current_transcript", payload.get("user").cloned().unwrap_or(serde_json::Value::Null));
                            update_runtime_status(&runtime_status, "current_assistant_response", serde_json::Value::Null);
                        }
                        if event_type == Some("assistant_response") {
                            update_runtime_status(&runtime_status, "current_assistant_response", payload.get("assistant").cloned().unwrap_or(serde_json::Value::Null));
                        }
                        if event_type == Some("error") {
                            update_runtime_status(&runtime_status, "last_error", payload.clone());
                            let message = payload.get("message").and_then(serde_json::Value::as_str).map(str::to_string);
                            emit_assistant_state(&handle, &runtime_status, "error", message);
                        }
                        let _ = handle.emit("voice_state", payload);
                    }
                }
            });
            let approval_events: voice_loop::ApprovalSessionHandler = Arc::new({
                let approval_broker = approval_broker.clone();
                let handle = app.handle().clone();
                let runtime_status = app.state::<RuntimeStatus>().inner().clone();
                move |summary, start_listening| {
                    let status = runtime_status.clone();
                    let result = approval_broker.request(summary, |prompt| {
                        let is_pending = prompt.is_some();
                        let value = prompt.map_or(serde_json::Value::Null, |prompt| serde_json::to_value(prompt).unwrap_or(serde_json::Value::Null));
                        update_runtime_status(&status, "pending_approval", value.clone());
                        if value.is_null() {
                            emit_assistant_state(&handle, &status, "thinking", None);
                        } else {
                            emit_assistant_state(&handle, &status, "confirming", None);
                        }
                        let _ = handle.emit("approval-requested", value);
                        if is_pending {
                            if let Err(error) = start_listening() {
                                eprintln!("[crowkey] {error}");
                                let _ = approval_broker.resolve_current(false);
                            }
                        }
                    });
                    if let Ok(approved) = result {
                        let _ = handle.emit("approval-resolved", serde_json::json!({ "approved": approved }));
                    }
                    result
                }
            });
            let approval_resolver: voice_loop::ApprovalDecisionHandler = Arc::new({
                let approval_broker = approval_broker.clone();
                move |approved| approval_broker.resolve_current(approved)
            });
            let voice = voice_loop::Controller::new(approval_events, approval_resolver);
            let listener = earbuds::start(status_events, gesture_events, recording_events, voice_events, voice, app.state::<settings::Store>().inner().clone());
            std::thread::spawn(move || {
                if let Err(error) = listener.join().unwrap_or_else(|_| Err("Earbud listener thread panicked".to_string())) {
                    eprintln!("Earbud listener stopped: {error}");
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_runtime_status, get_assistant_state, request_action_gate,
            get_audio_devices, save_audio_devices,
            open_windows_browser_settings, open_browser_if_allowed, open_app_if_allowed,
            open_website_or_search, read_files, system_status, media_and_volume, timers_and_notes,
            calendar_status, calendar_connect_google, calendar_disconnect, calendar_test,
            calendar_set_provider, calendar_get_permissions, calendar_set_permissions,
            calendar_save_permissions,
            mail_status, mail_set_provider, mail_save_permissions, mail_connect_gmail,
            mail_cancel_connect, mail_disconnect, mail_disconnect_all, mail_test,
            list_gemini_models,
            list_bills, reset_demo_bills,
            list_memory_facts, add_memory_fact,
            toggle_memory_pin, delete_memory_fact, forget_everything_memory,
            recent_memory_conversations, export_memory, retrieve_memory_context,
            list_memory_reminders, complete_memory_reminder, cancel_memory_reminder,
            snooze_memory_reminder, get_memory_preferences, set_speak_reminders_when_due
        ])
        .run(tauri::generate_context!())
        .expect("error while running Crowkey");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_loop_phases_map_to_assistant_visualizer_states() {
        assert_eq!(assistant_state_for_voice_state("Idle"), "idle");
        assert_eq!(assistant_state_for_voice_state("Listening"), "listening");
        assert_eq!(assistant_state_for_voice_state("Transcribing"), "thinking");
        assert_eq!(assistant_state_for_voice_state("Thinking"), "thinking");
        assert_eq!(assistant_state_for_voice_state("Speaking"), "speaking");
        assert_eq!(assistant_state_for_voice_state("Confirming"), "confirming");
        assert_eq!(assistant_state_for_voice_state("Error"), "error");
    }

    #[test]
    fn browser_permission_accepts_common_browser_names() {
        assert!(browser_is_allowed(&["Chrome".to_string()]));
        assert!(browser_is_allowed(&["Google Chrome".to_string()]));
        assert!(browser_is_allowed(&["browser".to_string()]));
        assert!(browser_is_allowed(&["Default Browser".to_string()]));
        assert!(!browser_is_allowed(&["Notepad".to_string()]));
    }

    #[test]
    fn riot_resolution_does_not_fall_back_to_chrome() {
        let settings = settings::Settings {
            allowed_apps: vec!["Riot Games".to_string()],
            ..settings::Settings::default()
        };
        let resolved = resolve_allowed_app_path(&settings, "Riot Games");
        if let Ok(path) = resolved {
            let lowered = path.to_string_lossy().to_ascii_lowercase();
            assert!(!lowered.contains("chrome") && !lowered.contains("msedge"), "Riot path resolved to a browser: {}", path.display());
        }
    }

    #[test]
    fn app_open_logs_for_riot_names() {
        let mut settings = settings::Settings::default();
        settings.capability_states.insert("open_apps".to_string(), true);
        settings.allowed_apps = vec!["Riot Client".to_string(), "VALORANT".to_string()];

        println!("[proof] tool call: open_app name='Riot Client'");
        let open_client = crate::capabilities::request_action(
            &settings,
            "open_apps",
            "open_app",
            &serde_json::json!({ "name": "Riot Client" }),
            Some(true),
        );
        println!("[proof] gate decision: {:?}", open_client);
        let resolved = resolve_allowed_app_path(&settings, "Riot Client");
        println!("[proof] resolved path: {:?}", resolved);

        println!("[proof] tool call: open_app name='Riot Games'");
        let open_riot_games = crate::capabilities::request_action(
            &settings,
            "open_apps",
            "open_app",
            &serde_json::json!({ "name": "Riot Games" }),
            Some(true),
        );
        println!("[proof] gate decision: {:?}", open_riot_games);
        let refusal = app_resolution_error("Riot Games", &settings.allowed_apps);
        println!("[proof] refusal: {}", refusal);

        assert!(open_client.is_ok());
        assert!(open_riot_games.is_err());
        assert!(refusal.contains("Riot Games") || refusal.contains("Riot Client") || refusal.contains("VALORANT"));
    }

}
