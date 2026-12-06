use crate::settings::Settings;
use cpal::traits::{DeviceTrait, HostTrait};
use serde::Serialize;
use std::sync::Mutex;

pub struct DeviceSelection {
    pub device: cpal::Device,
    pub name: String,
    pub is_windows_default: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct AudioDeviceInfo {
    pub input_device: String,
    pub input_device_name: String,
    pub output_device: String,
    pub output_device_name: String,
    pub current_input: String,
    pub current_output: String,
    pub available_inputs: Vec<String>,
    pub available_outputs: Vec<String>,
}

static LAST_LOGGED_DEVICES: Mutex<Option<(String, String)>> = Mutex::new(None);
static LAST_INPUT_FALLBACK: Mutex<Option<(String, String)>> = Mutex::new(None);
static LAST_OUTPUT_FALLBACK: Mutex<Option<(String, String)>> = Mutex::new(None);

fn device_name(device: &cpal::Device) -> String {
    device.name().unwrap_or_else(|_| "Unnamed device".to_string())
}

fn default_input(host: &cpal::Host) -> Result<DeviceSelection, String> {
    let device = host.default_input_device().ok_or_else(|| "no Windows default input device".to_string())?;
    let name = device_name(&device);
    device.default_input_config().map_err(|error| format!("default input config for '{name}': {error}"))?;
    Ok(DeviceSelection { device, name, is_windows_default: true })
}

pub fn default_output(host: &cpal::Host) -> Result<DeviceSelection, String> {
    let device = host.default_output_device().ok_or_else(|| "no Windows default output device".to_string())?;
    let name = device_name(&device);
    if device.supported_output_configs().map_err(|error| format!("default output config for '{name}': {error}"))?.next().is_none() {
        return Err(format!("Windows default output device '{name}' has no supported output config"));
    }
    Ok(DeviceSelection { device, name, is_windows_default: true })
}

fn log_fallback(kind: &str, requested: &str, default_name: &str) {
    let cache = if kind == "input" { &LAST_INPUT_FALLBACK } else { &LAST_OUTPUT_FALLBACK };
    if let Ok(mut previous) = cache.lock() {
        let current = (requested.to_string(), default_name.to_string());
        if previous.as_ref() != Some(&current) {
            eprintln!("[crowkey] {kind} device fallback: '{}' -> Windows default '{}'", current.0, current.1);
            *previous = Some(current);
        }
    }
}

fn clear_fallback(kind: &str) {
    let cache = if kind == "input" { &LAST_INPUT_FALLBACK } else { &LAST_OUTPUT_FALLBACK };
    if let Ok(mut previous) = cache.lock() {
        *previous = None;
    }
}

fn laptop_microphone_name(name: &str) -> bool {
    let normalized = name.to_ascii_lowercase();
    if ["bluetooth", "headset", "hands-free", "earbuds", "nord buds"].iter().any(|marker| normalized.contains(marker)) {
        return false;
    }
    ["microphone array", "internal microphone", "built-in microphone", "built in microphone",
        "laptop microphone", "microphone (realtek", "microphone (conexant", "microphone (intel"]
        .iter()
        .any(|marker| normalized.contains(marker))
}

pub fn fallback_input(host: &cpal::Host, requested: &str) -> Result<DeviceSelection, String> {
    let default = default_input(host)?;
    log_fallback("input", requested, &default.name);
    Ok(default)
}

pub fn fallback_output(host: &cpal::Host, requested: &str) -> Result<DeviceSelection, String> {
    let default = default_output(host)?;
    log_fallback("output", requested, &default.name);
    Ok(default)
}

pub fn select_input(settings: &Settings) -> Result<DeviceSelection, String> {
    select_input_mode(&settings.input_device, &settings.input_device_name)
}

pub fn select_input_mode(mode: &str, name: &str) -> Result<DeviceSelection, String> {
    let host = cpal::default_host();
    match mode {
        "windows_default" => {
            let selected = default_input(&host)?;
            clear_fallback("input");
            Ok(selected)
        }
        mode => {
            let devices = match host.input_devices() {
                Ok(devices) => devices,
                Err(_) => return fallback_input(&host, if name.trim().is_empty() { mode } else { name.trim() }),
            };
            let requested_name = match mode {
                "earbuds" => "Nord Buds",
                "laptop_microphone" => "Laptop microphone",
                "named" => name.trim(),
                _ => return Err(format!("unsupported input device mode '{mode}'")),
            };
            let selected = devices.into_iter().find(|device| {
                device.name().map(|name| match mode {
                    "earbuds" => name.to_ascii_lowercase().contains("nord buds"),
                    "laptop_microphone" => laptop_microphone_name(&name),
                    "named" => name.eq_ignore_ascii_case(requested_name),
                    _ => false,
                }).unwrap_or(false)
            });
            let Some(device) = selected else {
                return fallback_input(&host, if requested_name.is_empty() { "named device" } else { requested_name });
            };
            let name = device_name(&device);
            if device.default_input_config().is_err() {
                return fallback_input(&host, &name);
            }
            clear_fallback("input");
            Ok(DeviceSelection { device, name, is_windows_default: false })
        }
    }
}

pub fn select_output(settings: &Settings) -> Result<DeviceSelection, String> {
    select_output_mode(&settings.output_device, &settings.output_device_name)
}

pub fn select_output_mode(mode: &str, name: &str) -> Result<DeviceSelection, String> {
    let host = cpal::default_host();
    match mode {
        "windows_default" => {
            let selected = default_output(&host)?;
            clear_fallback("output");
            Ok(selected)
        }
        mode => {
            let devices = match host.output_devices() {
                Ok(devices) => devices,
                Err(_) => return fallback_output(&host, if name.trim().is_empty() { mode } else { name.trim() }),
            };
            let requested_name = match mode {
                "earbuds" => "Nord Buds",
                "named" => name.trim(),
                _ => return Err(format!("unsupported output device mode '{mode}'")),
            };
            let selected = devices.into_iter().find(|device| {
                device.name().map(|name| match mode {
                    "earbuds" => name.to_ascii_lowercase().contains("nord buds"),
                    "named" => name.eq_ignore_ascii_case(requested_name),
                    _ => false,
                }).unwrap_or(false)
            });
            let Some(device) = selected else {
                return fallback_output(&host, if requested_name.is_empty() { "named device" } else { requested_name });
            };
            let name = device_name(&device);
            let has_config = device.supported_output_configs()
                .map(|mut configs| configs.next().is_some())
                .unwrap_or(false);
            if !has_config {
                return fallback_output(&host, &name);
            }
            clear_fallback("output");
            Ok(DeviceSelection { device, name, is_windows_default: false })
        }
    }
}

pub fn log_device_names(input: &str, output: &str) {
    if let Ok(mut previous) = LAST_LOGGED_DEVICES.lock() {
        let current = (input.to_string(), output.to_string());
        if previous.as_ref() != Some(&current) {
            eprintln!("[crowkey] audio devices: input='{}', output='{}'", current.0, current.1);
            *previous = Some(current);
        }
    }
}

pub fn log_selected_devices(settings: &Settings) -> Result<(String, String), String> {
    let input = select_input(settings);
    let output = select_output(settings);
    log_device_names(
        input.as_ref().map(|selection| selection.name.as_str()).unwrap_or("Unavailable"),
        output.as_ref().map(|selection| selection.name.as_str()).unwrap_or("Unavailable"),
    );
    Ok((input?.name, output?.name))
}

pub fn get_info(settings: &Settings) -> Result<AudioDeviceInfo, String> {
    let host = cpal::default_host();
    let input = select_input(settings);
    let output = select_output(settings);
    log_device_names(
        input.as_ref().map(|selection| selection.name.as_str()).unwrap_or("Unavailable"),
        output.as_ref().map(|selection| selection.name.as_str()).unwrap_or("Unavailable"),
    );
    let input = input?;
    let output = output?;
    let available_inputs = host.input_devices()
        .map_err(|error| format!("input devices: {error}"))?
        .map(|device| device_name(&device))
        .collect();
    let available_outputs = host.output_devices()
        .map_err(|error| format!("output devices: {error}"))?
        .map(|device| device_name(&device))
        .collect();
    Ok(AudioDeviceInfo {
        input_device: settings.input_device.clone(),
        input_device_name: settings.input_device_name.clone(),
        output_device: settings.output_device.clone(),
        output_device_name: settings.output_device_name.clone(),
        current_input: input.name,
        current_output: output.name,
        available_inputs,
        available_outputs,
    })
}
