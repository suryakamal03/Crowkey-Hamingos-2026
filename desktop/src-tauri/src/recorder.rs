use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{Sample, SampleFormat, SupportedStreamConfig, StreamConfig};
use rodio::{source::Source, OutputStream, Sink};
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use voice_activity_detector::VoiceActivityDetector;
use crate::settings;
use crate::voice_loop;

pub(crate) type EventSink = Box<dyn Fn(serde_json::Value) + Send + Sync + 'static>;

const TARGET_RATE: u32 = 16_000;
const VAD_FRAME_LENGTH: usize = 512;
const DEFAULT_VAD_THRESHOLD: f32 = 0.5;
const MAX_RECORDING: Duration = Duration::from_secs(10);
const MIN_RECORDING: Duration = Duration::from_secs(1);
const SILENCE_AFTER_SPEECH: Duration = Duration::from_millis(1_200);
const IGNORE_AFTER_BEEP: Duration = Duration::from_millis(300);

pub(crate) fn recording_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
        .join("Crowkey")
        .join("recordings")
}

pub(crate) fn recording_path() -> PathBuf {
    recording_dir().join("latest.wav")
}

#[derive(Clone, Debug)]
pub(crate) struct TriggerConfig {
    pub(crate) vad_threshold: f32,
    silence_duration: Duration,
    max_recording: Duration,
    input_device: String,
    input_device_name: String,
    output_device: String,
    output_device_name: String,
}

impl Default for TriggerConfig {
    fn default() -> Self {
        Self {
            vad_threshold: DEFAULT_VAD_THRESHOLD,
            silence_duration: SILENCE_AFTER_SPEECH,
            max_recording: MAX_RECORDING,
            input_device: "laptop_microphone".to_string(),
            input_device_name: String::new(),
            output_device: "windows_default".to_string(),
            output_device_name: String::new(),
        }
    }
}

pub(crate) fn spawn(
    settings: settings::Store,
    recording: Arc<AtomicBool>,
    events: Arc<EventSink>,
    voice: voice_loop::Controller,
    voice_events: voice_loop::EventSink,
) -> Sender<()> {
    let (sender, receiver) = mpsc::channel();
    voice.bind_trigger(sender.clone());
    let (approval_sender, approval_receiver) = mpsc::channel();
    voice.bind_approval_trigger(approval_sender);

    let approval_settings = settings.clone();
    let approval_voice = voice.clone();
    let approval_events = voice_events.clone();
    thread::spawn(move || {
        while approval_receiver.recv().is_ok() {
            run_voice_approval(
                &approval_settings,
                &approval_voice,
                &approval_events,
            );
        }
    });

    thread::spawn(move || {
        while receiver.recv().is_ok() {
            events(serde_json::json!({ "type": "started" }));
            voice.set_listening();
            let config = settings.read().map(|value| TriggerConfig::from_settings(&value)).map_err(|_| "settings unavailable".to_string());
            match config.and_then(|config| record_once(&config, &voice_events)) {
                Ok(()) => {
                    let recording = recording_path();
                    if let Ok(metadata) = fs::metadata(&recording) {
                        let duration = metadata.len() as f64 / (TARGET_RATE as f64 * 2.0);
                        events(serde_json::json!({
                            "type": "saved",
                            "path": recording.to_string_lossy().to_string(),
                            "duration": duration
                        }));
                    }
                    voice_loop::process_recording(&recording, settings.clone(), voice.clone(), voice_events.clone());
                }
                Err(error) => {
                    eprintln!("Recording failed: {error}");
                    events(serde_json::json!({ "type": "failed", "error": error }));
                    voice_events(serde_json::json!({ "type": "error", "message": format!("Microphone recording failed: {error}") }));
                }
            }
            recording.store(false, Ordering::Release);
        }
    });
    sender
}

fn run_voice_approval(
    settings: &settings::Store,
    voice: &voice_loop::Controller,
    events: &voice_loop::EventSink,
) {
    for attempt in 0..3 {
        if !voice.is_awaiting_approval() {
            return;
        }
        let current = match settings.read() {
            Ok(settings) => settings.clone(),
            Err(_) => {
                resolve_approval(voice, false);
                return;
            }
        };
        let config = TriggerConfig::from_settings(&current);
        if let Err(error) = record_once(&config, events) {
            eprintln!("[crowkey] voice approval recording failed: {error}");
            speak_feedback(&current, "I couldn't hear that. I won't make the change.");
            resolve_approval(voice, false);
            return;
        }

        let transcription = crate::provider_key("groq")
            .and_then(|key| {
                let recognizer = crate::stt::GroqWhisper { key };
                crate::stt::SpeechToText::transcribe(&recognizer, &recording_path(), &current)
            });
        if !current.keep_recordings {
            let _ = fs::remove_file(recording_path());
        }
        let transcript = match transcription {
            Ok(transcript) => transcript,
            Err(error) => {
                eprintln!("[crowkey] approval transcription failed: {error}");
                speak_feedback(&current, "I couldn't hear that clearly. I won't make the change.");
                resolve_approval(voice, false);
                return;
            }
        };
        events(serde_json::json!({ "type": "approval_transcript", "user": transcript }));
        if let Some(approved) = voice_loop::parse_approval_transcript(&transcript) {
            resolve_approval(voice, approved);
            return;
        }
        if attempt < 2 {
            speak_feedback(&current, "I didn't catch that. Say yes to approve, or no to deny.");
        } else {
            speak_feedback(&current, "I couldn't confirm, so I won't make the change.");
            resolve_approval(voice, false);
        }
    }
}

fn resolve_approval(voice: &voice_loop::Controller, approved: bool) {
    if let Err(error) = voice.resolve_voice_approval(approved) {
        eprintln!("[crowkey] voice approval could not be resolved: {error}");
    }
}

fn speak_feedback(settings: &settings::Settings, text: &str) {
    match crate::tts::engine_for(&settings.tts_engine) {
        Ok(tts) => {
            if let Err(error) = tts.speak(text, settings, &|| false) {
                eprintln!("[crowkey] approval voice feedback failed: {error}");
            }
        }
        Err(error) => eprintln!("[crowkey] approval voice feedback unavailable: {error}"),
    }
}

impl TriggerConfig {
    fn from_settings(settings: &settings::Settings) -> Self {
        if crate::audio_devices::log_selected_devices(settings).is_err() {
            eprintln!("[crowkey] audio devices: one or more devices unavailable");
        }
        Self {
            vad_threshold: settings.vad_threshold,
            silence_duration: Duration::from_millis(settings.silence_duration_ms),
            max_recording: Duration::from_secs(settings.max_recording_seconds),
            input_device: settings.input_device.clone(),
            input_device_name: settings.input_device_name.clone(),
            output_device: settings.output_device.clone(),
            output_device_name: settings.output_device_name.clone(),
        }
    }
}

pub(crate) fn try_trigger(sender: &Sender<()>, recording: &AtomicBool) {
    if recording.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_ok()
        && sender.send(()).is_err()
    {
        recording.store(false, Ordering::Release);
        eprintln!("Recording worker is unavailable");
    }
}

fn record_once(settings: &TriggerConfig, voice_events: &voice_loop::EventSink) -> Result<(), String> {
    let host = cpal::default_host();
    let selected_input = crate::audio_devices::select_input_mode(&settings.input_device, &settings.input_device_name)?;
    let (samples_tx, samples_rx) = mpsc::sync_channel::<Vec<f32>>(16);
    let (input, input_config, stream) = match start_input(&selected_input.device, samples_tx.clone()) {
        Ok(result) => (selected_input, result.0, result.1),
        Err(_error) if !selected_input.is_windows_default => {
            let fallback = crate::audio_devices::fallback_input(&host, &selected_input.name)?;
            let result = start_input(&fallback.device, samples_tx)?;
            (fallback, result.0, result.1)
        }
        Err(error) => return Err(error),
    };
    let selected_output = crate::audio_devices::select_output_mode(&settings.output_device, &settings.output_device_name)?;
    crate::audio_devices::log_device_names(&input.name, &selected_output.name);
    let input_rate = input_config.sample_rate().0;
    let channels = input_config.channels() as usize;
    voice_events(serde_json::json!({ "state": "Listening" }));

    let first = samples_rx.recv_timeout(Duration::from_secs(3))
        .map_err(|error| format!("waiting for first microphone samples: {error}"))?;
    play_beep(&selected_output, &input.name)?;
    let beep_time = Instant::now();

    let mut vad = VoiceActivityDetector::builder()
        .sample_rate(TARGET_RATE as i64)
        .chunk_size(VAD_FRAME_LENGTH)
        .build()
        .map_err(|error| format!("Silero VAD: {error}"))?;
    let mut resampler = Resampler::new(input_rate, TARGET_RATE);
    let mut audio = Vec::new();
    let mut frame = Vec::with_capacity(VAD_FRAME_LENGTH);
    let mut speech_seen = false;
    let mut silence_started = None;
    let mut smoothed_level = 0.0f32;
    let mut last_level_emit = Instant::now();
    let started = beep_time;
    let mut process = |chunk: &[f32]| -> bool {
        if beep_time.elapsed() < IGNORE_AFTER_BEEP {
            return false;
        }
        let mono = mono_mix(chunk, channels);
        if !mono.is_empty() {
            let rms = (mono.iter().map(|sample| sample * sample).sum::<f32>() / mono.len() as f32).sqrt();
            smoothed_level = smoothed_level * 0.7 + rms.clamp(0.0, 1.0) * 0.3;
            if last_level_emit.elapsed() >= Duration::from_millis(60) {
                voice_events(serde_json::json!({ "type": "level", "level": smoothed_level.clamp(0.0, 1.0) }));
                last_level_emit = Instant::now();
            }
        }
        let converted = resampler.push(&mono);
        audio.extend(converted.iter().map(|sample| float_to_i16(*sample)));
        frame.extend_from_slice(&converted);
        while frame.len() >= VAD_FRAME_LENGTH {
            let probability = vad.predict(frame[..VAD_FRAME_LENGTH].to_vec());
            frame.drain(..VAD_FRAME_LENGTH);
            if probability >= settings.vad_threshold {
                speech_seen = true;
                silence_started = None;
            } else if speech_seen {
                silence_started.get_or_insert_with(Instant::now);
            }
        }
        speech_seen && started.elapsed() >= MIN_RECORDING
            && silence_started.is_some_and(|time| time.elapsed() >= settings.silence_duration)
    };
    if process(&first) {
        close_input_stream(stream);
        save_wav(&audio)?;
        println!("Saved {} ({:.2} s)", recording_path().display(), audio.len() as f64 / TARGET_RATE as f64);
        return Ok(());
    }
    while started.elapsed() < settings.max_recording {
        let chunk = samples_rx.recv_timeout(Duration::from_millis(100))
            .map_err(|error| format!("microphone stream stopped: {error}"))?;
        if process(&chunk) {
            break;
        }
    }
    close_input_stream(stream);
    save_wav(&audio)?;
    println!("Saved {} ({:.2} s)", recording_path().display(), audio.len() as f64 / TARGET_RATE as f64);
    Ok(())
}

fn close_input_stream(stream: cpal::Stream) {
    if let Err(error) = stream.pause() {
        eprintln!("Microphone stream pause failed before close: {error}");
    }
    drop(stream);
}

fn start_input(
    device: &cpal::Device,
    samples_tx: mpsc::SyncSender<Vec<f32>>,
) -> Result<(SupportedStreamConfig, cpal::Stream), String> {
    let input_config = device.default_input_config().map_err(|error| format!("input config: {error}"))?;
    let input_stream_config: StreamConfig = input_config.clone().into();
    let channels = input_config.channels() as usize;
    let stream = build_stream(device, &input_config, input_stream_config, channels, samples_tx)?;
    stream.play().map_err(|error| format!("start microphone: {error}"))?;
    Ok((input_config, stream))
}

fn play_beep(selection: &crate::audio_devices::DeviceSelection, input_name: &str) -> Result<(), String> {
    if let Err(error) = play_beep_on_device(&selection.device) {
        if selection.is_windows_default {
            return Err(error);
        }
        let host = cpal::default_host();
        let fallback = crate::audio_devices::fallback_output(&host, &selection.name)?;
        crate::audio_devices::log_device_names(input_name, &fallback.name);
        return play_beep_on_device(&fallback.device);
    }
    Ok(())
}

fn play_beep_on_device(device: &cpal::Device) -> Result<(), String> {
    let (stream, handle) = OutputStream::try_from_device(device).map_err(|error| format!("audio output: {error}"))?;
    let sink = Sink::try_new(&handle).map_err(|error| format!("audio sink: {error}"))?;
    sink.append(rodio::source::SineWave::new(880.0).take_duration(Duration::from_millis(120)).amplify(0.2));
    sink.sleep_until_end();
    drop(stream);
    Ok(())
}

fn build_stream(
    device: &cpal::Device,
    supported: &SupportedStreamConfig,
    config: StreamConfig,
    channels: usize,
    samples_tx: mpsc::SyncSender<Vec<f32>>,
) -> Result<cpal::Stream, String> {
    macro_rules! build {
        ($ty:ty) => {
            device.build_input_stream(
                &config,
                move |data: &[$ty], _| {
                    let samples = data.iter().map(|sample| sample.to_sample::<f32>()).collect::<Vec<_>>();
                    let _ = samples_tx.try_send(samples);
                },
                move |error| eprintln!("microphone stream error: {error}"),
                None,
            )
        };
    }
    let result = match supported.sample_format() {
        SampleFormat::I8 => build!(i8),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I32 => build!(i32),
        SampleFormat::I64 => build!(i64),
        SampleFormat::U8 => build!(u8),
        SampleFormat::U16 => build!(u16),
        SampleFormat::U32 => build!(u32),
        SampleFormat::U64 => build!(u64),
        SampleFormat::F32 => build!(f32),
        SampleFormat::F64 => build!(f64),
        format => return Err(format!("unsupported microphone sample format: {format:?}")),
    };
    let _ = channels;
    result.map_err(|error| format!("build microphone stream: {error}"))
}

fn mono_mix(samples: &[f32], channels: usize) -> Vec<f32> {
    samples.chunks(channels).map(|frame| frame.iter().copied().sum::<f32>() / frame.len() as f32).collect()
}

struct Resampler {
    input_rate: u32,
    output_rate: u32,
    carry: Vec<f32>,
}

impl Resampler {
    fn new(input_rate: u32, output_rate: u32) -> Self {
        Self { input_rate, output_rate, carry: Vec::new() }
    }

    fn push(&mut self, input: &[f32]) -> Vec<f32> {
        self.carry.extend_from_slice(input);
        if self.input_rate == self.output_rate {
            let output = self.carry.clone();
            self.carry.clear();
            return output;
        }
        let output_len = self.carry.len() * self.output_rate as usize / self.input_rate as usize;
        if output_len == 0 {
            return Vec::new();
        }
        let step = self.input_rate as f64 / self.output_rate as f64;
        let output = (0..output_len).map(|index| {
            let position = index as f64 * step;
            let left = position.floor() as usize;
            let right = (left + 1).min(self.carry.len() - 1);
            let fraction = (position - left as f64) as f32;
            self.carry[left] * (1.0 - fraction) + self.carry[right] * fraction
        }).collect();
        let consumed = (output_len as f64 * step).floor() as usize;
        self.carry.drain(..consumed.min(self.carry.len()));
        output
    }
}

fn float_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
}

fn save_wav(samples: &[i16]) -> Result<(), String> {
    let recording_dir = recording_dir();
    fs::create_dir_all(&recording_dir).map_err(|error| format!("create recordings: {error}"))?;
    let path = recording_dir.join("latest.wav");
    let mut file = File::create(&path).map_err(|error| format!("create WAV: {error}"))?;
    let data_size = (samples.len() * 2) as u32;
    file.write_all(b"RIFF").and_then(|_| file.write_all(&(36 + data_size).to_le_bytes()))
        .and_then(|_| file.write_all(b"WAVEfmt ")).and_then(|_| file.write_all(&16u32.to_le_bytes()))
        .and_then(|_| file.write_all(&1u16.to_le_bytes())).and_then(|_| file.write_all(&1u16.to_le_bytes()))
        .and_then(|_| file.write_all(&TARGET_RATE.to_le_bytes())).and_then(|_| file.write_all(&(TARGET_RATE * 2).to_le_bytes()))
        .and_then(|_| file.write_all(&2u16.to_le_bytes())).and_then(|_| file.write_all(&16u16.to_le_bytes()))
        .and_then(|_| file.write_all(b"data")).and_then(|_| file.write_all(&data_size.to_le_bytes()))
        .and_then(|_| samples.iter().try_for_each(|sample| file.write_all(&sample.to_le_bytes())))
        .map_err(|error| format!("write WAV: {error}"))
}
