mod bluetooth_windows;
mod listener;
mod protocol;
mod wire;

use crate::recorder;
use crate::settings;
use crate::voice_loop;
use std::thread;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub(crate) use listener::EventSink;

/// Starts the Windows-only earbud listener on a background thread.
pub fn start(
    status_events: EventSink,
    gesture_events: EventSink,
    recording_events: Arc<recorder::EventSink>,
    voice_events: voice_loop::EventSink,
    voice: voice_loop::Controller,
    settings: settings::Store,
) -> thread::JoinHandle<Result<(), String>> {
    thread::spawn(move || {
        let current = settings.read().map(|value| value.clone()).map_err(|_| "settings unavailable".to_string())?;
        status_events(serde_json::json!({
            "connected": false,
            "connecting": true,
            "device_name": null,
            "trigger_action": current.trigger_action,
            "trigger_label": trigger_label(current.trigger_action)
        }));
        let recording = Arc::new(AtomicBool::new(false));
        let trigger = recorder::spawn(settings.clone(), recording.clone(), recording_events, voice.clone(), voice_events.clone());
        let result = listener::run(
            settings,
            trigger,
            recording,
            status_events.clone(),
            gesture_events,
            voice_events.clone(),
            voice,
        );
        if let Err(error) = &result {
            status_events(serde_json::json!({ "connected": false, "error": error }));
        }
        result
    })
}

fn trigger_label(action: u8) -> &'static str {
    match action {
        0x00 => "Single-tap",
        0x02 => "Double-tap",
        0x03 => "Triple-tap",
        0x04 => "Long press",
        0x07 => "Slide up",
        0x08 => "Slide down",
        _ => "Configured gesture",
    }
}
