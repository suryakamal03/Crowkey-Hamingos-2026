use super::bluetooth_windows::connect_to_paired_buds;
use super::protocol;
use super::wire::Parser;
use crate::recorder;
use crate::settings;
use crate::voice_loop;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::sync::Arc;

pub(crate) type EventSink = Arc<dyn Fn(serde_json::Value) + Send + Sync + 'static>;

pub(crate) fn run(
    settings: settings::Store,
    trigger: Sender<()>,
    recording: Arc<AtomicBool>,
    status_events: EventSink,
    events: EventSink,
    voice_events: voice_loop::EventSink,
    voice: voice_loop::Controller,
) -> Result<(), String> {
    loop {
        let mut stream = loop {
            eprintln!("[crowkey] attempting Bluetooth earbud connection");
            match connect_to_paired_buds() {
                Ok(mut stream) => {
                    eprintln!("[crowkey] Bluetooth earbud connection established");
                    status_events(serde_json::json!({
                        "connected": true,
                        "connecting": false,
                        "device_name": "Paired earbuds"
                    }));
                    stream.send_all(&protocol::handshake())?;
                    stream.send_all(&protocol::query_events())?;
                    break stream;
                }
                Err(error) => {
                    status_events(serde_json::json!({
                        "connected": false,
                        "connecting": true,
                        "device_name": null,
                        "error": error
                    }));
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            }
        };

        let mut parser = Parser::default();
        let mut buffer = [0u8; 1024];
        let mut registered = false;
        loop {
            let count = match stream.receive(&mut buffer) {
                Ok(count) => count,
                Err(error) => {
                    eprintln!("[crowkey] Bluetooth connection lost: {error}");
                    status_events(serde_json::json!({
                        "connected": false,
                        "connecting": true,
                        "device_name": null,
                        "error": error
                    }));
                    break;
                }
            };
            if count == 0 {
                continue;
            }

            for message in parser.push(&buffer[..count]) {
                if let Some(events) = protocol::offered_events(&message) {
                    println!("Offered event codes: {}", protocol::hex(&events));
                    if events.contains(&protocol::EVENT_INTERACTION) && !registered {
                        stream.send_all(&protocol::register_interaction())?;
                        registered = true;
                        println!("Registered for gesture events");
                    }
                }

                if let Some(gesture) = protocol::decode_gesture(&message) {
                    let config = settings.read().map_err(|_| "settings unavailable".to_string())?.clone();
                    let (label, color) = gesture_label(gesture.action);
                    events(serde_json::json!({
                        "type": label,
                        "side": gesture.side,
                        "button": gesture.button,
                        "action": gesture.action,
                        "function": gesture.function,
                        "raw": protocol::hex(&gesture.raw),
                        "time": unix_timestamp_ms()
                    }));
                    println!(
                        "{color}F1 EVENT: {label}{} side=0x{:02X}, button=0x{:02X}, function=0x{:02X}, raw={}\x1b[0m",
                        "\x1b[0m",
                        gesture.side,
                        gesture.button,
                        gesture.function,
                        protocol::hex(&gesture.raw)
                    );
                    if gesture.action == protocol::ACTION_DOUBLE_TAP {
                        println!(
                            "\x1b[33mDOUBLE TAP\x1b[0m: side=0x{:02X}, button=0x{:02X}, function=0x{:02X}, raw={}",
                            gesture.side,
                            gesture.button,
                            gesture.function,
                            protocol::hex(&gesture.raw)
                        );
                    }

                    fn unix_timestamp_ms() -> u64 {
                        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                            .map(|duration| duration.as_millis() as u64).unwrap_or(0)
                    }
                    if gesture.action == 0x03 {
                        println!(
                            "\x1b[32mTRIPLE TAP\x1b[0m: side=0x{:02X}, button=0x{:02X}, function=0x{:02X}, raw={}",
                            gesture.side, gesture.button, gesture.function, protocol::hex(&gesture.raw)
                        );
                    }
                    let side_matches = config.trigger_side == "any"
                        || (config.trigger_side == "left" && gesture.side == 1)
                        || (config.trigger_side == "right" && gesture.side == 2);
                    if gesture.action == config.trigger_action && side_matches
                    {
                        eprintln!(
                            "[crowkey] trigger matched: action=0x{:02X}, side=0x{:02X}",
                            gesture.action, gesture.side
                        );
                        if voice.is_awaiting_approval() {
                            eprintln!("[crowkey] approval is already listening for a spoken decision");
                        } else if voice.state() != 0 {
                            voice.interrupt(&voice_events);
                        } else {
                            voice.start_session();
                            recorder::try_trigger(&trigger, &recording);
                        }
                    }
                }

                fn gesture_label(action: u8) -> (&'static str, &'static str) {
                    match action {
                        0x00 => ("SINGLE TAP", "\x1b[36m"),
                        0x02 => ("DOUBLE TAP", "\x1b[33m"),
                        0x03 => ("TRIPLE TAP", "\x1b[32m"),
                        0x04 => ("LONG PRESS", "\x1b[35m"),
                        0x07 => ("SLIDE UP", "\x1b[34m"),
                        0x08 => ("SLIDE DOWN", "\x1b[34m"),
                        _ => ("UNKNOWN GESTURE", "\x1b[37m"),
                    }
                }
            }
        }

        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}
