use crate::{brain, settings, stt, tts};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const IDLE: u8 = 0;
const LISTENING: u8 = 1;
const TRANSCRIBING: u8 = 2;
const THINKING: u8 = 3;
const SPEAKING: u8 = 4;

#[derive(Clone, Debug, Default)]
struct SessionState {
    active: bool,
    started_at: Option<Instant>,
    empty_turns: u8,
    error_count: u8,
}

#[derive(Clone)]
pub struct Controller {
    state: Arc<AtomicU8>,
    cancel: Arc<AtomicBool>,
    session: Arc<Mutex<SessionState>>,
    trigger: Arc<Mutex<Option<mpsc::Sender<()>>>>,
    approval_handler: ApprovalSessionHandler,
    approval_resolver: ApprovalDecisionHandler,
    approval_trigger: Arc<Mutex<Option<mpsc::Sender<()>>>>,
    awaiting_approval: Arc<AtomicBool>,
    pub memory: brain::Memory,
}

impl Controller {
    pub fn new(approval_handler: ApprovalSessionHandler, approval_resolver: ApprovalDecisionHandler) -> Self {
        Self {
            state: Arc::new(AtomicU8::new(IDLE)),
            cancel: Arc::new(AtomicBool::new(false)),
            session: Arc::new(Mutex::new(SessionState::default())),
            trigger: Arc::new(Mutex::new(None)),
            approval_handler,
            approval_resolver,
            approval_trigger: Arc::new(Mutex::new(None)),
            awaiting_approval: Arc::new(AtomicBool::new(false)),
            memory: brain::Memory::default(),
        }
    }

    pub fn bind_trigger(&self, sender: mpsc::Sender<()>) {
        *self.trigger.lock().unwrap() = Some(sender);
    }

    pub fn bind_approval_trigger(&self, sender: mpsc::Sender<()>) {
        *self.approval_trigger.lock().unwrap() = Some(sender);
    }

    pub fn request_approval(&self, summary: String) -> Result<bool, String> {
        self.awaiting_approval.store(true, Ordering::Release);
        let trigger = self.approval_trigger.lock().unwrap().clone();
        let result = match trigger {
            Some(sender) => {
                let start_listening: ApprovalStartListening = Arc::new(move || {
                    sender.send(()).map_err(|_| "Voice approval listener is unavailable".to_string())
                });
                (self.approval_handler)(summary, start_listening)
            }
            None => Err("Voice approval is unavailable; the calendar action did not run".into()),
        };
        self.awaiting_approval.store(false, Ordering::Release);
        result
    }

    pub fn is_awaiting_approval(&self) -> bool {
        self.awaiting_approval.load(Ordering::Acquire)
    }

    pub fn resolve_voice_approval(&self, approved: bool) -> Result<(), String> {
        (self.approval_resolver)(approved)
    }

    pub fn state(&self) -> u8 { self.state.load(Ordering::Acquire) }

    pub fn interrupt(&self, events: &EventSink) {
        self.cancel.store(true, Ordering::Release);
        self.clear_session();
        self.state.store(IDLE, Ordering::Release);
        events(serde_json::json!({ "state": Self::event_name(IDLE) }));
    }

    pub fn can_record(&self) -> bool { matches!(self.state(), IDLE) }

    pub fn set_listening(&self) {
        self.cancel.store(false, Ordering::Release);
        self.state.store(LISTENING, Ordering::Release);
    }

    pub fn session_active(&self) -> bool {
        self.session.lock().unwrap().active
    }

    pub fn start_session(&self) {
        let mut session = self.session.lock().unwrap();
        session.active = true;
        session.started_at = Some(Instant::now());
        session.empty_turns = 0;
        session.error_count = 0;
        drop(session);
        self.cancel.store(false, Ordering::Release);
        self.state.store(LISTENING, Ordering::Release);
    }

    pub fn end_session(&self, events: &EventSink) {
        let mut session = self.session.lock().unwrap();
        session.active = false;
        session.started_at = None;
        session.empty_turns = 0;
        session.error_count = 0;
        drop(session);
        self.cancel.store(false, Ordering::Release);
        self.state.store(IDLE, Ordering::Release);
        events(serde_json::json!({ "state": Self::event_name(IDLE) }));
        events(serde_json::json!({ "type": "session_end", "message": "Conversation ended" }));
    }

    fn clear_session(&self) {
        let mut session = self.session.lock().unwrap();
        session.active = false;
        session.started_at = None;
        session.empty_turns = 0;
        session.error_count = 0;
    }

    pub fn session_expired(&self, settings: &settings::Settings) -> bool {
        let session = self.session.lock().unwrap();
        let Some(started_at) = session.started_at else { return false; };
        let max_ms = settings.session_max_length_ms.max(60_000);
        started_at.elapsed() >= Duration::from_millis(max_ms)
    }

    pub fn mark_empty_turn(&self) {
        let mut session = self.session.lock().unwrap();
        session.empty_turns = session.empty_turns.saturating_add(1);
    }

    pub fn reset_empty_turns(&self) {
        self.session.lock().unwrap().empty_turns = 0;
    }

    pub fn increment_error_count(&self) {
        let mut session = self.session.lock().unwrap();
        session.error_count = session.error_count.saturating_add(1);
    }

    pub fn should_end_session(&self, transcript: &str, settings: &settings::Settings) -> bool {
        let session = self.session.lock().unwrap();
        let active = session.active;
        drop(session);
        if !active { return false; }
        if detect_end_phrase(transcript, &settings.session_end_phrases) {
            return true;
        }
        if self.session.lock().unwrap().empty_turns >= 2 {
            return true;
        }
        false
    }

    pub fn schedule_next_listen(&self, cooldown_ms: u64) {
        if !self.session_active() {
            return;
        }
        let controller = self.clone();
        let sender = self.trigger.lock().unwrap().clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(cooldown_ms));
            if !controller.session_active() { return; }
            controller.set_listening();
            if let Some(sender) = sender {
                // The session loop must be able to request the next listen even while
                // the previous recording is still finishing; using the user-tap guard here
                // blocks the follow-up turn and leaves the app in a permanent Listening state.
                let _ = sender.send(());
            }
        });
    }

    fn set(&self, state: u8) {
        self.cancel.store(false, Ordering::Release);
        self.state.store(state, Ordering::Release);
    }

    fn event_name(state: u8) -> &'static str {
        match state { LISTENING => "Listening", TRANSCRIBING => "Transcribing", THINKING => "Thinking", SPEAKING => "Speaking", _ => "Idle" }
    }

    fn emit(&self, events: &EventSink, state: u8) {
        self.state.store(state, Ordering::Release);
        events(serde_json::json!({"state": Self::event_name(state)}));
    }
}

pub type EventSink = Arc<dyn Fn(serde_json::Value) + Send + Sync + 'static>;
pub type ApprovalHandler = Arc<dyn Fn(String) -> Result<bool, String> + Send + Sync + 'static>;
pub type ApprovalSessionHandler = Arc<dyn Fn(String, ApprovalStartListening) -> Result<bool, String> + Send + Sync + 'static>;
pub type ApprovalStartListening = Arc<dyn Fn() -> Result<(), String> + Send + Sync + 'static>;
pub type ApprovalDecisionHandler = Arc<dyn Fn(bool) -> Result<(), String> + Send + Sync + 'static>;

pub fn detect_end_phrase(transcript: &str, phrases: &[String]) -> bool {
    let Some(normalized) = normalize_session_text(transcript) else { return false; };
    let compact = normalized.replace(' ', "");
    phrases.iter().any(|phrase| {
        let Some(candidate) = normalize_session_text(phrase) else { return false; };
        let compact_candidate = candidate.replace(' ', "");
        normalized == candidate || normalized.contains(&candidate) || compact == compact_candidate || compact.contains(&compact_candidate)
    })
}

pub fn should_filter_hallucination(transcript: &str, duration_secs: f64) -> bool {
    let trimmed = transcript.trim();
    if trimmed.is_empty() || trimmed.len() <= 2 {
        return true;
    }
    let lowered = normalize_session_text(trimmed).unwrap_or_else(|| trimmed.to_ascii_lowercase());
    if lowered == "you" || lowered == "thank you" || lowered == "thankyou" || lowered == "thanks for watching" {
        return true;
    }
    duration_secs <= 0.75 && (lowered == "you" || lowered == "thank you" || lowered == "thankyou" || lowered == "thanks for watching")
}

fn normalize_session_text(value: &str) -> Option<String> {
    let text = value
        .to_ascii_lowercase()
        .replace(['?', '!', '.', ',', ';', ':', '"', '\'', '(', ')', '[', ']', '{', '}', '\n', '\r'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let cleaned = text.trim();
    if cleaned.is_empty() { None } else { Some(cleaned.to_string()) }
}

pub fn parse_approval_transcript(transcript: &str) -> Option<bool> {
    let normalized = normalize_session_text(transcript)?;
    let words = normalized.split_whitespace().collect::<Vec<_>>();
    if words.is_empty() {
        return None;
    }
    if words.iter().any(|word| matches!(*word, "deny" | "denied" | "cancel" | "cancelled" | "no" | "nope" | "nah" | "not" | "dont" | "never")) {
        return Some(false);
    }
    if words.iter().any(|word| matches!(*word, "approve" | "approved" | "confirm" | "confirmed" | "yes" | "yeah" | "yep" | "ok" | "okay" | "sure" | "alright" | "absolutely")) {
        return Some(true);
    }
    let phrase = words.join(" ");
    if ["go ahead", "go for it", "do it", "do that", "please do", "please proceed", "sounds good", "that works"].contains(&phrase.as_str()) {
        Some(true)
    } else if ["don't do it", "do not do it", "cancel it"].contains(&phrase.as_str()) {
        Some(false)
    } else {
        None
    }
}

pub fn process_recording(path: &Path, settings: settings::Store, controller: Controller, events: EventSink) {
    controller.emit(&events, TRANSCRIBING);
    let result = process(path, &settings, &controller, &events);
    if let Err(error) = result {
        if error != "cancelled" {
            eprintln!("[crowkey] voice loop failed: {error}");
            let message = friendly_error(&error);
            events(serde_json::json!({"type": "error", "message": message, "detail": error}));
            if let Ok(current) = settings.read().map(|value| value.clone()) {
                let _ = speak_short(&message, &current, &controller, &events);
            }
            controller.increment_error_count();
            if controller.session_active() {
                let should_end = controller.session.lock().unwrap().error_count >= 2;
                if should_end {
                    controller.end_session(&events);
                } else if let Ok(current) = settings.read().map(|value| value.clone()) {
                    controller.schedule_next_listen(current.session_cooldown_ms.max(400));
                } else {
                    controller.end_session(&events);
                }
            }
            controller.emit(&events, IDLE);
        }
    }
    if !controller.session_active() {
        controller.emit(&events, IDLE);
    }
}

fn process(path: &Path, settings: &settings::Store, controller: &Controller, events: &EventSink) -> Result<(), String> {
    let current = settings.read().map_err(|_| "settings unavailable".to_string())?.clone();
    let provider = current.stt_engine.to_ascii_lowercase();
    if provider != "groq" { return Err("speech-to-text engine is not configured".into()); }
    let stt = stt::GroqWhisper { key: crate::provider_key("groq")? };
    let transcript = stt::SpeechToText::transcribe(&stt, path, &current)?;
    let duration_secs = std::fs::metadata(path).map(|meta| meta.len() as f64 / 16000.0 / 2.0).unwrap_or(0.0);
    if !current.keep_recordings { let _ = std::fs::remove_file(path); }
    if detect_end_phrase(&transcript, &current.session_end_phrases) {
        controller.end_session(events);
        return Ok(());
    }
    if !transcript.trim().is_empty() {
        events(serde_json::json!({"type": "transcript", "user": transcript}));
    }
    if transcript.trim().is_empty() || should_filter_hallucination(&transcript, duration_secs) {
        controller.mark_empty_turn();
        if controller.should_end_session(&transcript, &current) || controller.session.lock().unwrap().empty_turns >= 2 {
            controller.end_session(events);
            return Ok(());
        }
        speak_short("I didn't catch that", &current, controller, events)?;
        if controller.session_active() {
            controller.schedule_next_listen(current.session_cooldown_ms.max(400));
            events(serde_json::json!({ "state": "Idle" }));
        }
        return Ok(());
    }
    if current.debug_voice { eprintln!("[crowkey] transcript length: {}", transcript.len()); }
    controller.reset_empty_turns();
    controller.emit(events, THINKING);
    let brain = brain::OpenAiBrain {
        memory: controller.memory.clone(),
        cancel: controller.cancel.clone(),
        confirm_action: {
            let controller = (*controller).clone();
            let settings = current.clone();
            let events = Arc::clone(events);
            Arc::new(move |summary| {
                let spoken_prompt = format!("{summary} Say yes to approve, or no to deny.");
                speak_short(&spoken_prompt, &settings, &controller, &events)?;
                controller.request_approval(summary)
            })
        },
    };
    let answer = brain.answer(&transcript, &current)?;
    events(serde_json::json!({"type": "assistant_response", "assistant": answer}));
    controller.emit(events, SPEAKING);
    let tts = tts::engine_for(&current.tts_engine)?;
    tts::reset_tts_underrun_count();
    match tts.speak(&answer, &current, &|| controller.cancel.load(Ordering::Acquire)) {
        Ok(()) => {
            let underruns = tts::get_tts_underrun_count();
            if underruns > 2 {
                events(serde_json::json!({ "type": "error", "message": "TTS playback warning: repeated audio underruns", "detail": format!("{} underruns were detected in the last response.", underruns) }));
            }
        }
        Err(error) => {
            controller.emit(events, IDLE);
            controller.clear_session();
            return Err(error);
        }
    }
    events(serde_json::json!({"type":"conversation","user":transcript,"assistant":answer}));
    if controller.session_active() {
        if controller.session_expired(&current) {
            controller.end_session(events);
            let _ = speak_short("Okay, let's wrap up here.", &current, controller, events);
            return Ok(());
        }
        controller.schedule_next_listen(current.session_cooldown_ms.max(400));
        if current.play_session_sounds {
            events(serde_json::json!({"type":"ready","message":"Listening"}));
        }
        events(serde_json::json!({ "state": "Idle" }));
    } else {
        controller.emit(events, IDLE);
    }
    Ok(())
}

fn speak_short(text: &str, settings: &settings::Settings, controller: &Controller, events: &EventSink) -> Result<(), String> {
    events(serde_json::json!({"type": "assistant_response", "assistant": text}));
    controller.emit(events, SPEAKING);
    tts::engine_for(&settings.tts_engine)?.speak(text, settings, &|| controller.cancel.load(Ordering::Acquire))
}

fn friendly_error(error: &str) -> String {
    if error.contains("calendar") && (error.contains("time") || error.contains("date")) {
        return "I couldn't read that date, can you say it again?".to_string();
    }
    if error.contains("Your model is no longer available") {
        error.to_string()
    } else if error.contains("model_not_found") || error.contains("AI model not found") || error.contains("does not exist or you do not have access") {
        "Your Gemini model is no longer available. Check the selected Gemini model.".into()
    } else if error.contains("speech-to-text engine is not configured") {
        "Please configure speech to text in settings".into()
    } else if error.contains("AI provider is not configured") {
        "Please configure an AI provider in settings".into()
    } else if error.contains("API key is not configured") {
        if error.contains("elevenlabs") {
            "Please configure ELEVENLABS_API_KEY in desktop/.env.local".into()
        } else if error.contains("groq") {
            "Please add your Groq API key in settings".into()
        } else {
            "Please add your AI API key in settings".into()
        }
    } else if error.contains("API key is invalid") {
        "The API key is invalid. Please check settings".into()
    } else if error.contains("AI request failed") {
        if error.contains(": ") {
            error.to_string()
        } else {
            "AI request failed. Please check the selected model and API key".into()
        }
    } else if error.contains("rate limit") {
        "Rate limit reached. Please try again shortly".into()
    } else if error.contains("internet") || error.contains("network") || error.contains("timed out") {
        "I couldn't reach the internet".into()
    } else if error.contains("empty response") {
        "The AI returned an empty response".into()
    } else if error.contains("speech-to-text") {
        "Speech-to-text request failed".into()
    } else {
        "I couldn't process that".into()
    }
}

#[allow(dead_code)]
pub fn memory_timeout(memory: &brain::Memory, last_activity: &mut Instant) {
    if last_activity.elapsed().as_secs() >= 600 { memory.clear(); *last_activity = Instant::now(); }
}

#[cfg(test)]
mod tests {
    use super::{detect_end_phrase, friendly_error, should_filter_hallucination, Controller, EventSink, IDLE, LISTENING};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn unavailable_gemini_model_never_falls_back_to_groq() {
        let message = friendly_error("AI model not found");
        assert!(message.contains("Gemini"));
        assert!(!message.contains("openai/gpt-oss"));
    }

    #[test]
    fn state_machine_transitions() {
        let controller = Controller::new(Arc::new(|_, _| Ok(false)), Arc::new(|_| Ok(())));
        assert_eq!(controller.state(), IDLE);
        controller.start_session();
        assert!(controller.session_active());
        assert_eq!(controller.state(), LISTENING);
        let sink: EventSink = Arc::new(|_: serde_json::Value| {});
        controller.end_session(&sink);
        assert!(!controller.session_active());
        assert_eq!(controller.state(), IDLE);
    }

    #[test]
    fn emitting_idle_state_does_not_end_active_session() {
        let controller = Controller::new(Arc::new(|_, _| Ok(false)), Arc::new(|_| Ok(())));
        let sink: EventSink = Arc::new(|_| {});
        controller.start_session();
        controller.emit(&sink, IDLE);
        assert_eq!(controller.state(), IDLE);
        assert!(controller.session_active());
    }

    #[test]
    fn end_phrase_detection_works() {
        let phrases = crate::settings::Settings::default().session_end_phrases;
        assert!(detect_end_phrase("thanks, that's all", &phrases));
        assert!(detect_end_phrase("stop listening", &phrases));
        assert!(detect_end_phrase("thankyou", &phrases));
        assert!(detect_end_phrase("go idle", &phrases));
        assert!(detect_end_phrase("go offline", &phrases));
        assert!(detect_end_phrase("idle", &phrases));
        assert!(!detect_end_phrase("what's the weather", &phrases));
    }

    #[test]
    fn hallucination_filter_rejects_noise() {
        assert!(should_filter_hallucination("you", 0.2));
        assert!(should_filter_hallucination("thanks for watching", 0.5));
        assert!(should_filter_hallucination("thankyou", 0.5));
        assert!(!should_filter_hallucination("go idle", 0.5));
        assert!(!should_filter_hallucination("go to idle", 0.5));
        assert!(!should_filter_hallucination("hello there", 0.5));
    }

    #[test]
    fn spoken_approval_requires_clear_yes_or_no_language() {
        assert_eq!(super::parse_approval_transcript("Yes, approve it."), Some(true));
        assert_eq!(super::parse_approval_transcript("Yes, do anything."), Some(true));
        assert_eq!(super::parse_approval_transcript("Okay, do it."), Some(true));
        assert_eq!(super::parse_approval_transcript("No, cancel it."), Some(false));
        assert_eq!(super::parse_approval_transcript("don't approve"), Some(false));
        assert_eq!(super::parse_approval_transcript("go ahead"), Some(true));
        assert_eq!(super::parse_approval_transcript("maybe later"), None);
    }

    #[test]
    fn session_timeout_is_detected() {
        let controller = Controller::new(Arc::new(|_, _| Ok(false)), Arc::new(|_| Ok(())));
        controller.start_session();
        {
            let mut session = controller.session.lock().unwrap();
            session.started_at = Some(Instant::now() - Duration::from_secs(61));
        }
        let mut settings = crate::settings::Settings::default();
        settings.session_max_length_ms = 60_000;
        assert!(controller.session_expired(&settings));
    }
}
