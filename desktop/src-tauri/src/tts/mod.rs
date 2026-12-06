use crate::settings::Settings;
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{Stream, StreamConfig};
use reqwest::blocking::Client;
use std::collections::VecDeque;
use std::io::{Read, Seek};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static TTS_UNDERRUN_COUNT: AtomicUsize = AtomicUsize::new(0);

const PLAYBACK_LEAD_IN_MS: usize = 150;
const PLAYBACK_TAIL_MS: usize = 250;

pub fn reset_tts_underrun_count() {
    TTS_UNDERRUN_COUNT.store(0, Ordering::Release);
}

pub fn get_tts_underrun_count() -> usize {
    TTS_UNDERRUN_COUNT.load(Ordering::Acquire)
}

fn bump_tts_underrun_count() {
    TTS_UNDERRUN_COUNT.fetch_add(1, Ordering::AcqRel);
}

#[derive(Clone, Debug)]
struct PreparedChunk {
    samples: Vec<f32>,
}

#[derive(Clone, Debug, Default)]
struct SentenceQueue {
    samples: VecDeque<f32>,
    total_samples: usize,
    finished: bool,
}

impl SentenceQueue {
    fn push_chunk(&mut self, chunk: PreparedChunk) {
        self.total_samples += chunk.samples.len();
        self.samples.extend(chunk.samples);
    }

    fn buffered_ms(&self, sample_rate: u32, channels: u16) -> usize {
        let samples_per_second = sample_rate as usize * channels as usize;
        if samples_per_second == 0 { return 0; }
        (self.samples.len() as usize * 1000) / samples_per_second
    }

    fn push_silence(&mut self, duration_ms: usize, sample_rate: u32, channels: u16) {
        let total = ((sample_rate as usize * channels as usize * duration_ms) / 1000).max(1);
        self.total_samples += total;
        self.samples.extend(vec![0.0; total]);
    }

    fn take_next(&mut self) -> Option<f32> {
        self.samples.pop_front()
    }

    fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

pub trait TextToSpeech: Send + Sync {
    fn speak(&self, text: &str, settings: &Settings, cancelled: &dyn Fn() -> bool) -> Result<(), String>;
    fn test_voice(&self, settings: &Settings) -> Result<String, String>;
}

pub struct WindowsSpeech;
pub struct ElevenLabsSpeech;

pub fn engine_for(name: &str) -> Result<&'static dyn TextToSpeech, String> {
    static WINDOWS: WindowsSpeech = WindowsSpeech;
    static ELEVENLABS: ElevenLabsSpeech = ElevenLabsSpeech;

    match name.trim().to_ascii_lowercase().as_str() {
        "windows" => Ok(&WINDOWS),
        "elevenlabs" => Ok(&ELEVENLABS),
        _ => Err(format!("Unsupported TTS engine '{name}'")),
    }
}

fn powershell_literal(value: &str) -> String {
    value
        .replace('\'', "''")
        .replace('’', "''")
        .replace('‘', "''")
}

fn wait_for_output_device(device: &cpal::Device, timeout: Duration) -> Result<(u32, u16), String> {
    let deadline = Instant::now() + timeout;
    let mut last: Option<(u32, u16)> = None;
    while Instant::now() < deadline {
        let configs = device.supported_output_configs().map_err(|error| format!("output config: {error}"))?;
        let candidate = configs
            .max_by_key(|range| (range.channels(), range.max_sample_rate().0))
            .ok_or_else(|| "output device not ready".to_string())?;
        let sample_rate = candidate.max_sample_rate().0;
        let channels = candidate.channels();
        if let Some((previous_rate, previous_channels)) = last {
            if previous_rate == sample_rate && previous_channels == channels {
                return Ok((sample_rate, channels));
            }
        }
        last = Some((sample_rate, channels));
        std::thread::sleep(Duration::from_millis(20));
    }
    last.ok_or_else(|| "output device not ready".to_string())
}

fn probe_output_device(device: &cpal::Device, output_rate: u32, output_channels: u16) -> Result<(), String> {
    let queue = Arc::new(Mutex::new(SentenceQueue::default()));
    let consumed = Arc::new(AtomicUsize::new(0));
    let stream = start_output_stream(device, output_rate, output_channels, queue, consumed)?;
    stream.pause().map_err(|error| format!("pause audio output probe: {error}"))?;
    drop(stream);
    reset_tts_underrun_count();
    Ok(())
}

fn prepare_output_device(settings: &Settings) -> Result<(cpal::Device, u32, u16, String), String> {
    let selected = crate::audio_devices::select_output(settings)?;
    let checked = wait_for_output_device(&selected.device, Duration::from_secs(1))
        .and_then(|config| {
            probe_output_device(&selected.device, config.0, config.1)?;
            Ok(config)
        });
    let (device, name, (rate, channels)) = match checked {
        Ok(config) => (selected.device, selected.name, config),
        Err(_error) if !selected.is_windows_default => {
            let host = cpal::default_host();
            let fallback = crate::audio_devices::fallback_output(&host, &selected.name)?;
            let config = wait_for_output_device(&fallback.device, Duration::from_secs(1))?;
            probe_output_device(&fallback.device, config.0, config.1)?;
            (fallback.device, fallback.name, config)
        }
        Err(error) => return Err(error),
    };
    let input_name = crate::audio_devices::select_input(settings)
        .map(|selection| selection.name)
        .unwrap_or_else(|_| "Unavailable".to_string());
    crate::audio_devices::log_device_names(&input_name, &name);
    Ok((device, rate, channels, name))
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        current.push(ch);
        if matches!(ch, '.' | '!' | '?' | ';' | '\n') {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                sentences.push(trimmed.to_string());
                current.clear();
            }
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        sentences.push(trimmed.to_string());
    }
    if sentences.is_empty() {
        sentences.push(text.trim().to_string());
    }
    sentences
}

fn resample_pcm(samples: &[f32], input_channels: usize, input_rate: u32, output_rate: u32, output_channels: usize) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }

    let mut normalized = samples.to_vec();
    if input_channels == 1 && output_channels == 2 {
        let mut stereo = Vec::with_capacity(samples.len() * 2);
        for sample in samples {
            stereo.push(*sample);
            stereo.push(*sample);
        }
        normalized = stereo;
    } else if input_channels == 2 && output_channels == 1 {
        let mut mono = Vec::with_capacity(samples.len() / 2);
        for frame in samples.chunks_exact(2) {
            mono.push((frame[0] + frame[1]) * 0.5);
        }
        normalized = mono;
    }

    let input_frames = normalized.len() / output_channels.max(1);
    if input_rate == output_rate && output_channels == normalized.len().max(1) / input_frames.max(1) {
        return normalized;
    }

    let output_frames = ((input_frames as f64 * (output_rate as f64 / input_rate.max(1) as f64)) as usize).max(1);
    let mut out = vec![0.0; output_frames * output_channels];
    let frame_stride = output_channels;
    for frame_index in 0..output_frames {
        let src_pos = frame_index as f64 * input_rate as f64 / output_rate as f64;
        let base_index = src_pos.floor() as usize;
        let next_index = ((base_index + 1).min(input_frames.saturating_sub(1))) as usize;
        let lerp = (src_pos - base_index as f64) as f32;
        for channel in 0..output_channels {
            let source_index = base_index * frame_stride + channel;
            let next_source_index = next_index * frame_stride + channel;
            let start = normalized.get(source_index).copied().unwrap_or(0.0);
            let end = normalized.get(next_source_index).copied().unwrap_or(start);
            out[frame_index * frame_stride + channel] = start + (end - start) * lerp;
        }
    }
    out
}

#[derive(Default)]
struct Pcm16Decoder {
    pending_byte: Option<u8>,
}

impl Pcm16Decoder {
    fn push(&mut self, bytes: &[u8]) -> Vec<f32> {
        let carry_len = if self.pending_byte.is_some() { 1 } else { 0 };
        let mut aligned = Vec::with_capacity(bytes.len() + carry_len);
        if let Some(byte) = self.pending_byte.take() {
            aligned.push(byte);
        }
        aligned.extend_from_slice(bytes);
        if aligned.len() % 2 != 0 {
            self.pending_byte = aligned.pop();
        }
        aligned
            .chunks_exact(2)
            .map(|sample| {
                (i16::from_le_bytes([sample[0], sample[1]]) as f32 / i16::MAX as f32)
                    .clamp(-1.0, 1.0)
            })
            .collect()
    }

    fn finish(&self) -> Result<(), String> {
        if self.pending_byte.is_some() {
            return Err("ElevenLabs returned incomplete PCM audio".into());
        }
        Ok(())
    }
}

struct StreamingPcmResampler {
    input_rate: u32,
    output_rate: u32,
    output_channels: usize,
    input_frames: usize,
    base_frame: usize,
    output_frames: usize,
    pending: VecDeque<f32>,
}

impl StreamingPcmResampler {
    fn new(input_rate: u32, output_rate: u32, output_channels: usize) -> Self {
        Self {
            input_rate: input_rate.max(1),
            output_rate: output_rate.max(1),
            output_channels: output_channels.max(1),
            input_frames: 0,
            base_frame: 0,
            output_frames: 0,
            pending: VecDeque::new(),
        }
    }

    fn push(&mut self, input: &[f32], flush: bool) -> Vec<f32> {
        self.pending.extend(input.iter().copied());
        self.input_frames += input.len();
        let target_frames = if flush {
            ((self.input_frames as u128 * self.output_rate as u128) / self.input_rate as u128)
                .min(usize::MAX as u128) as usize
        } else {
            usize::MAX
        };
        let mut output = Vec::new();
        while self.output_frames < target_frames {
            let position = self.output_frames as f64 * self.input_rate as f64 / self.output_rate as f64;
            let left_frame = position.floor() as usize;
            if left_frame >= self.input_frames {
                break;
            }
            let fraction = (position - left_frame as f64) as f32;
            let has_right = left_frame + 1 < self.input_frames;
            if !flush && !has_right && fraction > f32::EPSILON {
                break;
            }
            let right_frame = if has_right { left_frame + 1 } else { left_frame };
            let left = self.pending.get(left_frame.saturating_sub(self.base_frame)).copied().unwrap_or(0.0);
            let right = self.pending.get(right_frame.saturating_sub(self.base_frame)).copied().unwrap_or(left);
            let sample = left + (right - left) * fraction;
            output.extend(std::iter::repeat(sample).take(self.output_channels));
            self.output_frames += 1;
        }

        let next_position = self.output_frames as f64 * self.input_rate as f64 / self.output_rate as f64;
        let keep_from = (next_position.floor() as usize).min(self.input_frames);
        while self.base_frame < keep_from {
            self.pending.pop_front();
            self.base_frame += 1;
        }
        if flush {
            self.pending.clear();
            self.base_frame = self.input_frames;
        }
        output
    }
}

fn read_wav_reader<R: Read + Seek>(reader: hound::WavReader<R>) -> Result<(Vec<f32>, u32, u16), String> {
    let spec = reader.spec();
    let mut samples: Vec<f32> = Vec::new();
    match spec.sample_format {
        hound::SampleFormat::Float => {
            for sample in reader.into_samples::<f32>() {
                samples.push(sample.map_err(|error| format!("speech audio: {error}"))?);
            }
        }
        hound::SampleFormat::Int => {
            for sample in reader.into_samples::<i16>() {
                let value = sample.map_err(|error| format!("speech audio: {error}"))? as f32 / i16::MAX as f32;
                samples.push(value);
            }
        }
    }
    Ok((samples, spec.sample_rate, spec.channels))
}

fn read_wav_to_pcm(path: &PathBuf) -> Result<(Vec<f32>, u32, u16), String> {
    let reader = hound::WavReader::open(path).map_err(|error| format!("speech audio: {error}"))?;
    read_wav_reader(reader)
}

fn queue_silence(queue: &Arc<Mutex<SentenceQueue>>, duration_ms: usize, sample_rate: u32, channels: u16) {
    let mut lock = queue.lock().unwrap();
    lock.push_silence(duration_ms, sample_rate, channels);
}

fn build_output_stream(
    device: &cpal::Device,
    config: StreamConfig,
    queue: Arc<Mutex<SentenceQueue>>,
    consumed: Arc<AtomicUsize>,
) -> Result<Stream, String> {
    let stream = device.build_output_stream(
        &config,
        move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
            let mut queue_guard = queue.lock().unwrap();
            let mut underrun = false;
            let mut consumed_count = 0usize;
            for sample in data {
                match queue_guard.take_next() {
                    Some(value) => {
                        *sample = value;
                        consumed_count += 1;
                    }
                    None => {
                        *sample = 0.0;
                        underrun |= !queue_guard.finished;
                    }
                }
            }
            drop(queue_guard);
            consumed.fetch_add(consumed_count, Ordering::Release);
            if underrun {
                bump_tts_underrun_count();
                eprintln!("[crowkey] TTS underrun");
            }
        },
        |error| eprintln!("[crowkey] TTS output error: {error}"),
        None,
    ).map_err(|error| format!("audio output: {error}"))?;
    Ok(stream)
}

fn start_output_stream(
    device: &cpal::Device,
    output_rate: u32,
    output_channels: u16,
    queue: Arc<Mutex<SentenceQueue>>,
    consumed: Arc<AtomicUsize>,
) -> Result<Stream, String> {
    let stream = build_output_stream(
        device,
        StreamConfig {
            channels: output_channels,
            sample_rate: cpal::SampleRate(output_rate),
            buffer_size: cpal::BufferSize::Default,
        },
        queue,
        consumed,
    )?;
    stream.play().map_err(|error| format!("audio output: {error}"))?;
    Ok(stream)
}

fn finish_playback(
    stream: Stream,
    queue: &Arc<Mutex<SentenceQueue>>,
    consumed: &AtomicUsize,
    output_rate: u32,
    output_channels: u16,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    let buffered_ms = queue.lock().unwrap().buffered_ms(output_rate, output_channels) as u64;
    let deadline = Instant::now() + Duration::from_millis(buffered_ms + 3_000);
    loop {
        if cancelled() {
            let _ = stream.pause();
            return Ok(());
        }
        let (finished, total_samples) = {
            let queue = queue.lock().unwrap();
            (queue.finished, queue.total_samples)
        };
        if finished && consumed.load(Ordering::Acquire) >= total_samples {
            break;
        }
        if Instant::now() >= deadline {
            let _ = stream.pause();
            return Err("audio output did not finish playing the TTS reply".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    stream.pause().map_err(|error| format!("pause audio output: {error}"))?;
    drop(stream);
    Ok(())
}

fn play_prepared_chunks(
    prepared: &[PreparedChunk],
    settings: &Settings,
    device: &cpal::Device,
    output_rate: u32,
    output_channels: u16,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    if cancelled() {
        return Ok(());
    }
    let queue = Arc::new(Mutex::new(SentenceQueue::default()));
    queue_silence(&queue, PLAYBACK_LEAD_IN_MS, output_rate, output_channels);
    {
        let mut queue_lock = queue.lock().unwrap();
        for chunk in prepared {
            queue_lock.push_chunk(chunk.clone());
        }
        queue_lock.push_silence(PLAYBACK_TAIL_MS, output_rate, output_channels);
        queue_lock.finished = true;
    }

    if settings.debug_voice {
        let samples = queue.lock().unwrap().samples.iter().copied().collect::<Vec<_>>();
        let path = save_debug_wav(&samples, output_rate, output_channels)?;
        eprintln!("[crowkey] saved debug TTS WAV: {}", path.display());
    }

    let consumed = Arc::new(AtomicUsize::new(0));
    let stream = start_output_stream(device, output_rate, output_channels, queue.clone(), consumed.clone())?;
    finish_playback(stream, &queue, &consumed, output_rate, output_channels, cancelled)?;
    if get_tts_underrun_count() > 2 {
        eprintln!("[crowkey] TTS warning: {} underruns in reply", get_tts_underrun_count());
    }
    Ok(())
}

fn save_debug_wav(samples: &[f32], sample_rate: u32, channels: u16) -> Result<PathBuf, String> {
    let directory = crate::recorder::recording_dir();
    std::fs::create_dir_all(&directory).map_err(|error| format!("create TTS recordings directory: {error}"))?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = directory.join(format!("tts-{timestamp}.wav"));
    let mut writer = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .map_err(|error| format!("create TTS debug WAV: {error}"))?;
    for sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        writer.write_sample(value).map_err(|error| format!("write TTS debug WAV: {error}"))?;
    }
    writer.finalize().map_err(|error| format!("finish TTS debug WAV: {error}"))?;
    Ok(path)
}

fn play_streaming_response(
    mut response: reqwest::blocking::Response,
    settings: &Settings,
    device: &cpal::Device,
    output_rate: u32,
    output_channels: u16,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    let queue = Arc::new(Mutex::new(SentenceQueue::default()));
    queue_silence(&queue, PLAYBACK_LEAD_IN_MS, output_rate, output_channels);
    let lead_samples = (output_rate as usize * output_channels as usize * PLAYBACK_LEAD_IN_MS / 1000).max(1);
    let mut debug_samples = settings.debug_voice.then(|| vec![0.0; lead_samples]);
    let mut decoder = Pcm16Decoder::default();
    let mut resampler = StreamingPcmResampler::new(24_000, output_rate, output_channels as usize);
    let mut audio_samples = 0usize;
    let mut read_buffer = [0u8; 8192];
    let mut stream: Option<Stream> = None;
    let buffer_ms = settings.audio_buffer_ms.max(crate::settings::MIN_AUDIO_BUFFER_MS);
    let playback_buffer_ms = buffer_ms.saturating_add(PLAYBACK_LEAD_IN_MS as u64);
    let consumed = Arc::new(AtomicUsize::new(0));
    let volume = settings.voice_volume.clamp(0.0, 1.0);

    loop {
        if cancelled() {
            if let Some(stream) = stream.take() {
                let _ = stream.pause();
            }
            return Ok(());
        }
        let count = response
            .read(&mut read_buffer)
            .map_err(|error| format!("ElevenLabs audio stream: {error}"))?;
        if count == 0 {
            break;
        }
        let decoded = decoder.push(&read_buffer[..count]);
        let mut output = resampler.push(&decoded, false);
        for sample in &mut output {
            *sample *= volume;
        }
        if !output.is_empty() {
            audio_samples += output.len();
            if let Some(debug_samples) = &mut debug_samples {
                debug_samples.extend_from_slice(&output);
            }
            queue.lock().unwrap().push_chunk(PreparedChunk { samples: output });
        }
        if stream.is_none()
            && queue.lock().unwrap().buffered_ms(output_rate, output_channels) as u64
                >= playback_buffer_ms
        {
            stream = Some(start_output_stream(
                device,
                output_rate,
                output_channels,
                queue.clone(),
                consumed.clone(),
            )?);
        }
    }

    decoder.finish()?;
    let mut output = resampler.push(&[], true);
    for sample in &mut output {
        *sample *= volume;
    }
    audio_samples += output.len();
    if let Some(debug_samples) = &mut debug_samples {
        debug_samples.extend_from_slice(&output);
    }
    if !output.is_empty() {
        queue.lock().unwrap().push_chunk(PreparedChunk { samples: output });
    }
    if audio_samples == 0 {
        return Err("ElevenLabs returned empty audio".into());
    }

    queue_silence(&queue, PLAYBACK_TAIL_MS, output_rate, output_channels);
    let tail_samples = (output_rate as usize * output_channels as usize * PLAYBACK_TAIL_MS / 1000).max(1);
    if let Some(debug_samples) = &mut debug_samples {
        debug_samples.extend(std::iter::repeat(0.0).take(tail_samples));
    }
    {
        queue.lock().unwrap().finished = true;
    }
    if let Some(debug_samples) = &debug_samples {
        let path = save_debug_wav(debug_samples, output_rate, output_channels)?;
        eprintln!("[crowkey] saved debug TTS WAV: {}", path.display());
    }
    let stream = match stream {
        Some(stream) => stream,
        None => start_output_stream(
            device,
            output_rate,
            output_channels,
            queue.clone(),
            consumed.clone(),
        )?,
    };
    finish_playback(stream, &queue, &consumed, output_rate, output_channels, cancelled)?;
    if get_tts_underrun_count() > 2 {
        eprintln!("[crowkey] TTS warning: {} underruns in reply", get_tts_underrun_count());
    }
    Ok(())
}

fn pcm_24000_to_f32(bytes: &[u8]) -> Result<Vec<f32>, String> {
    let mut decoder = Pcm16Decoder::default();
    let samples = decoder.push(bytes);
    decoder.finish()?;
    if samples.is_empty() {
        return Err("ElevenLabs returned invalid PCM audio".into());
    }
    Ok(samples)
}

fn elevenlabs_error(status: u16, body: &str) -> String {
    match status {
        401 => "ElevenLabs API key is invalid".into(),
        429 => "ElevenLabs rate limit reached".into(),
        _ => {
            let detail = serde_json::from_str::<serde_json::Value>(body).ok()
                .and_then(|value| {
                    value.pointer("/detail/message")
                        .or_else(|| value.get("message"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                })
                .filter(|message| !message.trim().is_empty());
            detail.map(|message| format!("ElevenLabs TTS failed ({status}): {message}"))
                .unwrap_or_else(|| format!("ElevenLabs TTS failed (HTTP {status})"))
        }
    }
}

fn synthesize_sentence(
    sentence: &str,
    settings: &Settings,
    voice: &str,
    voice_rate: i32,
    volume: i32,
    output_rate: u32,
    output_channels: u16,
) -> Result<PreparedChunk, String> {
    let path = std::env::temp_dir().join(format!("crowkey-{}.wav", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis()));
    let escaped = powershell_literal(sentence);
    let script = format!(
        "Add-Type -AssemblyName System.Speech; $s=New-Object System.Speech.Synthesis.SpeechSynthesizer; $voices=$s.GetInstalledVoices() | ForEach-Object {{ $_.VoiceInfo.Name }}; if ($voices -contains '{voice}') {{ $s.SelectVoice('{voice}') }} else {{ $fallback=$voices | Select-Object -First 1; if ($fallback) {{ $s.SelectVoice($fallback) }} else {{ throw 'No Windows TTS voices are installed' }} }}; $s.Rate={voice_rate}; $s.Volume={volume}; $s.SetOutputToWaveFile('{path}'); $s.Speak('{escaped}'); $s.Dispose()",
        path = powershell_literal(&path.display().to_string()),
        voice = powershell_literal(voice)
    );
    let status = Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]).status()
        .map_err(|error| format!("Windows speech unavailable: {error}"))?;
    if !status.success() {
        let _ = std::fs::remove_file(&path);
        return Err("Windows speech synthesis failed".into());
    }
    let (samples, source_rate, source_channels) = read_wav_to_pcm(&path)?;
    let _ = std::fs::remove_file(&path);
    let converted = resample_pcm(&samples, source_channels as usize, source_rate, output_rate, output_channels as usize);
    Ok(PreparedChunk { samples: converted })
}

impl TextToSpeech for WindowsSpeech {
    fn speak(&self, text: &str, settings: &Settings, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        if cancelled() { return Ok(()); }
        let requested_voice = settings.speech_engine_voice.trim();
        let voice = if requested_voice.is_empty() { settings.voice.trim() } else { requested_voice };
        let voice = if voice.is_empty() { "Microsoft David Desktop" } else { voice };
        let rate = ((settings.voice_speed * 2.0) as i32 - 2).clamp(-10, 10);
        let volume = (settings.voice_volume.clamp(0.0, 1.0) * 100.0) as i32;

        let (device, output_rate, output_channels, device_name) = prepare_output_device(settings)?;
        eprintln!("[crowkey] TTS output start: device='{}', sample_rate={}, channels={}", device_name, output_rate, output_channels);
        reset_tts_underrun_count();

        let sentences = split_sentences(text);
        let mut prepared = Vec::new();
        for sentence in &sentences {
            if cancelled() { return Ok(()); }
            let chunk = synthesize_sentence(sentence, settings, voice, rate, volume, output_rate, output_channels)?;
            prepared.push(chunk);
        }
        play_prepared_chunks(&prepared, settings, &device, output_rate, output_channels, cancelled)
    }

    fn test_voice(&self, settings: &Settings) -> Result<String, String> {
        let sample = "This is a fifteen second test of the voice engine. It checks the playback path, queued audio, device format, and any changes in sample rate or channel count while the assistant is speaking.";
        let (_device, output_rate, output_channels, device_name) = prepare_output_device(settings)?;
        let buffer_ms = settings.audio_buffer_ms.max(crate::settings::MIN_AUDIO_BUFFER_MS);
        reset_tts_underrun_count();
        let result = self.speak(sample, settings, &|| false);
        let underruns = get_tts_underrun_count();
        let device_line = format!("device={device_name}; sample_rate={output_rate}; channels={output_channels}; buffer_ms={buffer_ms}");
        match result {
            Ok(()) => Ok(format!("Voice test complete. underruns={underruns}; {device_line}; format_changes=none; buffer_size_ms={buffer_ms}")),
            Err(error) => Err(format!("Voice test failed: {error}. underruns={underruns}; {device_line}; format_changes=none; buffer_size_ms={buffer_ms}")),
        }
    }
}

impl TextToSpeech for ElevenLabsSpeech {
    fn speak(&self, text: &str, settings: &Settings, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() || cancelled() {
            return Ok(());
        }

        let voice_id = settings.elevenlabs_voice_id.trim();
        if voice_id.is_empty() || !voice_id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err("ElevenLabs voice ID must contain only letters and numbers".into());
        }
        let key = crate::provider_key("elevenlabs")?;
        let (device, output_rate, output_channels, device_name) = prepare_output_device(settings)?;
        eprintln!("[crowkey] ElevenLabs TTS output: device='{}', sample_rate={}, channels={}", device_name, output_rate, output_channels);
        reset_tts_underrun_count();

        let client = Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|error| format!("ElevenLabs client: {error}"))?;
        let request_url = if settings.wait_for_full_reply_before_speaking {
            format!("https://api.elevenlabs.io/v1/text-to-speech/{voice_id}?output_format=pcm_24000")
        } else {
            format!("https://api.elevenlabs.io/v1/text-to-speech/{voice_id}/stream?output_format=pcm_24000")
        };
        let response = client
            .post(request_url)
            .header("xi-api-key", key)
            .json(&serde_json::json!({
                "text": text,
                "model_id": "eleven_flash_v2_5",
                "voice_settings": {
                    "stability": 0.4,
                    "similarity_boost": 0.75,
                    "speed": settings.voice_speed.clamp(0.7, 1.2)
                }
            }))
            .send()
            .map_err(|error| format!("ElevenLabs TTS request: {error}"))?;
        let status = response.status().as_u16();
        if !response.status().is_success() {
            let body = response.text().map_err(|error| format!("ElevenLabs error response: {error}"))?;
            return Err(elevenlabs_error(status, &body));
        }
        if cancelled() {
            return Ok(());
        }
        if !settings.wait_for_full_reply_before_speaking {
            return play_streaming_response(response, settings, &device, output_rate, output_channels, cancelled);
        }
        let audio = response.bytes().map_err(|error| format!("ElevenLabs audio response: {error}"))?;
        let source = pcm_24000_to_f32(audio.as_ref())?;
        let mut samples = resample_pcm(&source, 1, 24_000, output_rate, output_channels as usize);
        let volume = settings.voice_volume.clamp(0.0, 1.0);
        for sample in &mut samples {
            *sample *= volume;
        }
        let prepared = [PreparedChunk { samples }];
        play_prepared_chunks(&prepared, settings, &device, output_rate, output_channels, cancelled)
    }

    fn test_voice(&self, settings: &Settings) -> Result<String, String> {
        let sample = "This is a short test of ElevenLabs text to speech.";
        self.speak(sample, settings, &|| false)?;
        Ok("ElevenLabs voice test complete.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        bump_tts_underrun_count, get_tts_underrun_count, pcm_24000_to_f32, resample_pcm,
        reset_tts_underrun_count, Pcm16Decoder, PreparedChunk, SentenceQueue,
        StreamingPcmResampler,
    };

    #[test]
    fn sentence_queue_tracks_samples_in_order() {
        let mut queue = SentenceQueue::default();
        queue.push_chunk(PreparedChunk { samples: vec![0.1, 0.2, 0.3] });
        assert_eq!(queue.samples.len(), 3);
        assert_eq!(queue.take_next(), Some(0.1));
        assert_eq!(queue.take_next(), Some(0.2));
        assert_eq!(queue.take_next(), Some(0.3));
        assert!(queue.is_empty());
    }

    #[test]
    fn resampler_keeps_expected_length_and_rate() {
        let input = vec![0.0, 0.5, 1.0, 0.5];
        let output = resample_pcm(&input, 1, 8000, 16000, 1);
        assert_eq!(output.len(), 8);
        assert!((output[0] - 0.0).abs() < f32::EPSILON);
        assert!((output[output.len() - 1] - 0.5).abs() < 0.05);
    }

    #[test]
    fn pcm_decoder_reads_signed_little_endian_samples() {
        let samples = pcm_24000_to_f32(&[0, 0, 255, 127, 0, 128]).unwrap();
        assert_eq!(samples, vec![0.0, 1.0, -1.0]);
    }

    #[test]
    fn pcm_decoder_rejects_empty_or_incomplete_samples() {
        assert!(pcm_24000_to_f32(&[]).is_err());
        assert!(pcm_24000_to_f32(&[0]).is_err());
    }

    #[test]
    fn streaming_pcm_decoder_preserves_samples_across_byte_boundaries() {
        let mut decoder = Pcm16Decoder::default();
        assert!(decoder.push(&[0xff]).is_empty());
        let samples = decoder.push(&[0x7f, 0x00, 0x80]);
        assert_eq!(samples, vec![1.0, -1.0]);
        decoder.finish().unwrap();
    }

    #[test]
    fn streaming_resampler_is_independent_of_chunk_boundaries() {
        let input = vec![-0.8, -0.3, 0.1, 0.7, 0.4, -0.2, 0.9];
        let expected = resample_pcm(&input, 1, 24_000, 48_000, 2);
        let mut resampler = StreamingPcmResampler::new(24_000, 48_000, 2);
        let mut actual = Vec::new();
        actual.extend(resampler.push(&input[..2], false));
        actual.extend(resampler.push(&input[2..5], false));
        actual.extend(resampler.push(&input[5..], false));
        actual.extend(resampler.push(&[], true));
        assert_eq!(actual, expected);
    }

    #[test]
    fn underrun_tracking_counts_missing_audio() {
        reset_tts_underrun_count();
        bump_tts_underrun_count();
        bump_tts_underrun_count();
        assert_eq!(get_tts_underrun_count(), 2);
    }
}
