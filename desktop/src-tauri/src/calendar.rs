use crate::settings::Settings;
use chrono::{DateTime, Duration, Utc};
use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration as StdDuration;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CalendarAccessLevel {
    #[serde(rename = "read_only")]
    ReadOnly,
    #[serde(rename = "read_add")]
    ReadAndAdd,
    #[serde(rename = "full")]
    Full,
}

impl CalendarAccessLevel {
    pub fn from_settings(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "read_add" | "read_and_add" | "add" => Self::ReadAndAdd,
            "full" => Self::Full,
            _ => Self::ReadOnly,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReadAndAdd => "read_add",
            Self::Full => "full",
        }
    }

    pub fn allows(self, action: &str) -> bool {
        match action {
            "list_events" | "find_free_slot" => true,
            "add_event" => matches!(self, Self::ReadAndAdd | Self::Full),
            "move_event" | "rename_event" | "delete_event" => matches!(self, Self::Full),
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CalendarRule {
    Always,
    Ask,
    Block,
}

impl CalendarRule {
    pub fn from_settings(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "always" => Self::Always,
            "block" => Self::Block,
            _ => Self::Ask,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Ask => "ask",
            Self::Block => "block",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CalendarEvent {
    pub id: String,
    pub title: String,
    pub start: String,
    pub end: String,
    pub location: Option<String>,
}

fn rename_event_in_memory(
    events: &mut [CalendarEvent],
    event_id: &str,
    new_title: &str,
) -> Result<CalendarEvent, String> {
    let new_title = new_title.trim();
    if new_title.is_empty() {
        return Err("A new calendar title is required".into());
    }
    let event = events.iter_mut().find(|event| event.id == event_id)
        .ok_or_else(|| "Calendar event was not found".to_string())?;
    event.title = new_title.to_string();
    Ok(event.clone())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CalendarStatus {
    pub provider: String,
    pub google_status: String,
    pub google_email: Option<String>,
    pub access_level: String,
    pub setup_needed: bool,
    pub permissions: BTreeMap<String, String>,
}

pub fn parse_calendar_datetime(value: &str) -> Result<DateTime<Utc>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("A date and time is required, for example 2026-11-23T18:00:00+05:30".to_string());
    }
    if let Ok(parsed) = DateTime::parse_from_rfc3339(value) {
        return Ok(parsed.with_timezone(&Utc));
    }
    if let Ok(date) = NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        let local = Local
            .from_local_datetime(&date.and_hms_opt(0, 0, 0).ok_or_else(|| "Invalid calendar date".to_string())?)
            .earliest()
            .ok_or_else(|| "Invalid local calendar time".to_string())?;
        return Ok(local.with_timezone(&Utc));
    }
    if let Ok(local_naive) = NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S") {
        let local = Local
            .from_local_datetime(&local_naive)
            .earliest()
            .ok_or_else(|| "Invalid local calendar time".to_string())?;
        return Ok(local.with_timezone(&Utc));
    }
    if let Ok(local_naive) = NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M") {
        let local = Local
            .from_local_datetime(&local_naive)
            .earliest()
            .ok_or_else(|| "Invalid local calendar time".to_string())?;
        return Ok(local.with_timezone(&Utc));
    }
    if let Ok(local_naive) = NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M") {
        let local = Local
            .from_local_datetime(&local_naive)
            .earliest()
            .ok_or_else(|| "Invalid local calendar time".to_string())?;
        return Ok(local.with_timezone(&Utc));
    }
    Err(format!(
        "end must be an ISO date or time, for example 2026-11-23T18:00:00+05:30"
    ))
}

fn end_of_local_day(date: NaiveDate) -> Result<DateTime<Utc>, String> {
    let midnight = date
        .succ_opt()
        .ok_or_else(|| "Invalid calendar date".to_string())?
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| "Invalid local calendar time".to_string())?;
    let local = Local
        .from_local_datetime(&midnight)
        .earliest()
        .ok_or_else(|| "Invalid local calendar time".to_string())?;
    Ok(local.with_timezone(&Utc))
}

pub fn normalize_calendar_range(
    start_value: Option<&str>,
    end_value: Option<&str>,
    range_value: Option<&str>,
    default_end: CalendarRangeEnd,
) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
    let now_local = Local::now();
    let today = now_local.date_naive();

    let (start, mut end) = match range_value.unwrap_or("custom").trim().to_ascii_lowercase().as_str() {
        "today" => (
            parse_calendar_naive_date(today, 0, 0)?,
            end_of_local_day(today)?,
        ),
        "tomorrow" => {
            let date = today.succ_opt().ok_or_else(|| "Invalid calendar date".to_string())?;
            (parse_calendar_naive_date(date, 0, 0)?, end_of_local_day(date)?)
        }
        "this_week" => {
            let weekday = today.weekday().num_days_from_monday();
            let monday = today - chrono::Duration::days(weekday as i64);
            let sunday = monday + chrono::Duration::days(7);
            (parse_calendar_naive_date(monday, 0, 0)?, parse_calendar_naive_date(sunday, 0, 0)?)
        }
        "next_7_days" => (
            parse_calendar_naive_date(today, 0, 0)?,
            end_of_local_day(today + Duration::days(7))?,
        ),
        _ => {
            let start_text = start_value.ok_or_else(|| {
                "start is required, for example 2026-11-23T18:00:00+05:30".to_string()
            })?;
            let start = parse_calendar_datetime(start_text)?;
            let end = match end_value {
                Some(value) if !value.trim().is_empty() => parse_calendar_datetime(value)?,
                None | Some(_) => match default_end {
                    CalendarRangeEnd::EndOfStartDay => {
                        let local_start = start.with_timezone(&Local).date_naive();
                        end_of_local_day(local_start)?
                    }
                    CalendarRangeEnd::OneHourAfterStart => start + Duration::hours(1),
                },
            };
            (start, end)
        }
    };

    if end < start {
        match default_end {
            CalendarRangeEnd::EndOfStartDay => end = end_of_local_day(start.with_timezone(&Local).date_naive())?,
            CalendarRangeEnd::OneHourAfterStart => {
                return Err("end must not be before start".to_string());
            }
        }
    }
    Ok((start, end))
}

#[derive(Clone, Copy)]
pub enum CalendarRangeEnd {
    EndOfStartDay,
    OneHourAfterStart,
}

fn parse_calendar_naive_date(date: NaiveDate, hour: u32, minute: u32) -> Result<DateTime<Utc>, String> {
    let naive = date
        .and_hms_opt(hour, minute, 0)
        .ok_or_else(|| "Invalid local calendar time".to_string())?;
    let local = Local
        .from_local_datetime(&naive)
        .earliest()
        .ok_or_else(|| "Invalid local calendar time".to_string())?;
    Ok(local.with_timezone(&Utc))
}

pub trait CalendarProvider: Send + Sync {
    fn list_events(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<Vec<CalendarEvent>, String>;
    fn find_free_slot(&self, start: DateTime<Utc>, end: DateTime<Utc>, duration_minutes: i64) -> Result<Vec<CalendarEvent>, String>;
    fn add_event(&self, title: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<CalendarEvent, String>;
    fn move_event(&self, event_id: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<CalendarEvent, String>;
    fn rename_event(&self, event_id: &str, new_title: &str) -> Result<CalendarEvent, String>;
    fn delete_event(&self, event_id: &str) -> Result<(), String>;
}

fn app_data_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
        .join("Crowkey")
}

fn local_calendar_path() -> PathBuf {
    app_data_dir().join("calendar.json")
}

pub struct LocalCalendar;

impl LocalCalendar {
    fn load_or_create() -> Result<Vec<CalendarEvent>, String> {
        let path = local_calendar_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("create calendar directory: {error}"))?;
        }
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|error| format!("read local calendar: {error}")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let now = Utc::now();
                let events = vec![CalendarEvent {
                    id: "demo-1".to_string(),
                    title: "Crowkey demo event".to_string(),
                    start: (now + Duration::hours(1)).to_rfc3339(),
                    end: (now + Duration::hours(2)).to_rfc3339(),
                    location: None,
                }];
                fs::write(&path, serde_json::to_string_pretty(&events).map_err(|error| error.to_string())?)
                    .map_err(|error| format!("create local calendar: {error}"))?;
                Ok(events)
            }
            Err(error) => Err(format!("read local calendar: {error}")),
        }
    }

    fn save(events: &[CalendarEvent]) -> Result<(), String> {
        fs::write(local_calendar_path(), serde_json::to_string_pretty(events).map_err(|error| error.to_string())?)
            .map_err(|error| format!("save local calendar: {error}"))
    }
}

impl CalendarProvider for LocalCalendar {
    fn list_events(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<Vec<CalendarEvent>, String> {
        let events = Self::load_or_create()?;
        Ok(events.into_iter().filter(|event| {
            let Ok(event_start) = DateTime::parse_from_rfc3339(&event.start).map(|value| value.with_timezone(&Utc)) else { return false };
            event_start >= start && event_start <= end
        }).collect())
    }

    fn find_free_slot(&self, start: DateTime<Utc>, end: DateTime<Utc>, duration_minutes: i64) -> Result<Vec<CalendarEvent>, String> {
        let busy = self.list_events(start, end)?;
        let duration = Duration::minutes(duration_minutes.max(1));
        let mut cursor = start;
        let mut free = Vec::new();
        let mut busy_times = busy.iter().filter_map(|event| {
            let event_start = DateTime::parse_from_rfc3339(&event.start).ok()?.with_timezone(&Utc);
            let event_end = DateTime::parse_from_rfc3339(&event.end).ok()?.with_timezone(&Utc);
            Some((event_start, event_end))
        }).collect::<Vec<_>>();
        busy_times.sort_by_key(|value| value.0);
        for (busy_start, busy_end) in busy_times {
            if cursor + duration <= busy_start {
                free.push(CalendarEvent {
                    id: uuid::Uuid::new_v4().to_string(),
                    title: "Free time".to_string(),
                    start: cursor.to_rfc3339(),
                    end: (cursor + duration).to_rfc3339(),
                    location: None,
                });
            }
            cursor = cursor.max(busy_end);
            if cursor >= end { break; }
        }
        if cursor + duration <= end {
            free.push(CalendarEvent {
                id: uuid::Uuid::new_v4().to_string(),
                title: "Free time".to_string(),
                start: cursor.to_rfc3339(),
                end: (cursor + duration).to_rfc3339(),
                location: None,
            });
        }
        Ok(free)
    }

    fn add_event(&self, title: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<CalendarEvent, String> {
        let mut events = Self::load_or_create()?;
        let event = CalendarEvent {
            id: uuid::Uuid::new_v4().to_string(),
            title: title.trim().to_string(),
            start: start.to_rfc3339(),
            end: end.to_rfc3339(),
            location: None,
        };
        events.push(event.clone());
        Self::save(&events)?;
        Ok(event)
    }

    fn move_event(&self, event_id: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<CalendarEvent, String> {
        let mut events = Self::load_or_create()?;
        let event = events.iter_mut().find(|event| event.id == event_id).ok_or_else(|| "Calendar event was not found".to_string())?;
        event.start = start.to_rfc3339();
        event.end = end.to_rfc3339();
        let moved = event.clone();
        Self::save(&events)?;
        Ok(moved)
    }

    fn rename_event(&self, event_id: &str, new_title: &str) -> Result<CalendarEvent, String> {
        let mut events = Self::load_or_create()?;
        let renamed = rename_event_in_memory(&mut events, event_id, new_title)?;
        Self::save(&events)?;
        Ok(renamed)
    }

    fn delete_event(&self, event_id: &str) -> Result<(), String> {
        let mut events = Self::load_or_create()?;
        let before = events.len();
        events.retain(|event| event.id != event_id);
        if events.len() == before {
            return Err("Calendar event was not found".to_string());
        }
        Self::save(&events)
    }
}

pub struct GoogleCalendar;

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct GoogleTokens {
    access_token: String,
    refresh_token: Option<String>,
    scope: Option<String>,
}

impl Default for GoogleTokens {
    fn default() -> Self {
        Self { access_token: String::new(), refresh_token: None, scope: None }
    }
}

impl GoogleTokens {
    fn has_mutation_scope(&self) -> bool {
        self.scope.as_deref().is_some_and(|scope| scope.contains("calendar.events"))
    }
}

fn google_connection_error(status: Option<u16>) -> String {
    match status {
        Some(401) | Some(403) => "Calendar needs to be reconnected".to_string(),
        _ => "Could not reach Google Calendar".to_string(),
    }
}

fn google_http_error(status: u16) -> String {
    if matches!(status, 401 | 403) {
        "Calendar needs to be reconnected".to_string()
    } else {
        "Google Calendar request failed".to_string()
    }
}

fn google_access_token() -> Result<String, String> {
    let entry = keyring::Entry::new("crowkey", "google_calendar")
        .map_err(|_| "Calendar needs to be reconnected".to_string())?;
    let stored = entry.get_password().map_err(|_| "Calendar needs to be reconnected".to_string())?;
    let tokens: GoogleTokens = serde_json::from_str(&stored)
        .map_err(|_| "Calendar needs to be reconnected".to_string())?;
    let probe = reqwest::blocking::Client::new()
        .get("https://www.googleapis.com/calendar/v3/calendars/primary/events")
        .query(&[("maxResults", "1")])
        .bearer_auth(&tokens.access_token)
        .send();
    if let Ok(response) = probe {
        if response.status().is_success() {
            return Ok(tokens.access_token);
        }
        if !matches!(response.status().as_u16(), 401 | 403) {
            return Ok(tokens.access_token);
        }
    }
    let Some(refresh_token) = tokens.refresh_token.as_deref() else {
        return Err("Calendar needs to be reconnected".to_string());
    };
    let client_id = std::env::var("GOOGLE_CLIENT_ID").unwrap_or_default();
    if client_id.trim().is_empty() {
        return Err("Calendar needs to be reconnected".to_string());
    }
    let client_secret = std::env::var("GOOGLE_CLIENT_SECRET").ok()
        .filter(|value| !value.trim().is_empty());
    let mut refresh_params = vec![
        ("client_id", client_id.as_str()),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token"),
    ];
    if let Some(secret) = client_secret.as_deref() {
        refresh_params.push(("client_secret", secret));
    }
    let response = reqwest::blocking::Client::new()
        .post("https://oauth2.googleapis.com/token")
        .form(&refresh_params)
        .send()
        .map_err(|_| "Calendar needs to be reconnected".to_string())?;
    if !response.status().is_success() {
        return Err("Calendar needs to be reconnected".to_string());
    }
    let value: serde_json::Value = response.json().map_err(|_| "Calendar needs to be reconnected".to_string())?;
    let access_token = value.get("access_token").and_then(|item| item.as_str())
        .ok_or_else(|| "Calendar needs to be reconnected".to_string())?;
    let refreshed_scope = value.get("scope").and_then(|item| item.as_str()).map(str::to_string);
    let updated = GoogleTokens {
        access_token: access_token.to_string(),
        refresh_token: Some(refresh_token.to_string()),
        scope: refreshed_scope.or_else(|| tokens.scope.clone()),
    };
    save_google_tokens(&updated)?;
    Ok(updated.access_token)
}

fn google_mutation_token() -> Result<String, String> {
    let entry = keyring::Entry::new("crowkey", "google_calendar")
        .map_err(|_| "Calendar needs to be reconnected".to_string())?;
    let stored = entry.get_password().map_err(|_| "Calendar needs to be reconnected".to_string())?;
    let tokens: GoogleTokens = serde_json::from_str(&stored)
        .map_err(|_| "Calendar needs to be reconnected".to_string())?;
    if !tokens.has_mutation_scope() {
        return Err("Calendar needs to be reconnected".to_string());
    }
    google_access_token()
}

fn google_event_from_response(response: reqwest::blocking::Response) -> Result<CalendarEvent, String> {
    let item: serde_json::Value = response.json().map_err(|error| format!("Read Google Calendar event: {error}"))?;
    let id = item.get("id").and_then(|value| value.as_str()).unwrap_or("").to_string();
    let title = item.get("summary").and_then(|value| value.as_str()).unwrap_or("Untitled event").to_string();
    let start = item.pointer("/start/dateTime").and_then(|value| value.as_str())
        .or_else(|| item.pointer("/start/date").and_then(|value| value.as_str()))
        .unwrap_or("").to_string();
    let end = item.pointer("/end/dateTime").and_then(|value| value.as_str())
        .or_else(|| item.pointer("/end/date").and_then(|value| value.as_str()))
        .unwrap_or("").to_string();
    Ok(CalendarEvent { id, title, start, end, location: item.get("location").and_then(|value| value.as_str()).map(str::to_string) })
}

fn save_google_tokens(tokens: &GoogleTokens) -> Result<(), String> {
    let json = serde_json::to_string(tokens).map_err(|error| format!("Prepare calendar sign-in: {error}"))?;
    let entry = keyring::Entry::new("crowkey", "google_calendar")
        .map_err(|error| format!("Save calendar sign-in: {error}"))?;
    entry.set_password(&json).map_err(|error| format!("Save calendar sign-in: {error}"))
}

fn delete_google_tokens() -> Result<(), String> {
    let entry = keyring::Entry::new("crowkey", "google_calendar")
        .map_err(|error| format!("Remove calendar sign-in: {error}"))?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(format!("Remove calendar sign-in: {error}")),
    }
}

fn pkce_verifier() -> String {
    URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes())
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn google_calendar_oauth_scope() -> &'static str {
    "openid email https://www.googleapis.com/auth/calendar.events"
}

pub struct GoogleOAuthCode {
    pub code: String,
    pub redirect_uri: String,
    pub verifier: String,
}

enum OAuthCallback {
    Pending,
    Code(String),
    Denied(String),
    StateMismatch,
}

fn write_oauth_response(stream: &mut std::net::TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(response.as_bytes());
}

fn handle_oauth_request(
    stream: &mut std::net::TcpStream,
    request: &str,
    expected_state: &str,
    success_page: &str,
) -> OAuthCallback {
    let target = request.lines().next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("");
    let Some(url) = url::Url::parse(&format!("http://127.0.0.1{target}")).ok() else {
        write_oauth_response(stream, "404 Not Found", "Not found");
        return OAuthCallback::Pending;
    };
    let pairs = url.query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect::<Vec<_>>();
    let returned_state = pairs.iter().find(|(key, _)| key == "state").map(|(_, value)| value.as_str());
    let code = pairs.iter().find(|(key, _)| key == "code").map(|(_, value)| value.clone());
    let error = pairs.iter().find(|(key, _)| key == "error").map(|(_, value)| value.clone());

    if code.is_none() && error.is_none() {
        write_oauth_response(stream, "404 Not Found", "Not found");
        return OAuthCallback::Pending;
    }
    if returned_state != Some(expected_state) {
        write_oauth_response(stream, "400 Bad Request", "Google sign-in could not be verified.");
        return OAuthCallback::StateMismatch;
    }
    if let Some(error) = error {
        write_oauth_response(stream, "200 OK", "Google sign-in was denied. You can close this tab.");
        return OAuthCallback::Denied(error);
    }
    if let Some(code) = code {
        write_oauth_response(stream, "200 OK", success_page);
        return OAuthCallback::Code(code);
    }
    write_oauth_response(stream, "404 Not Found", "Not found");
    OAuthCallback::Pending
}

fn wait_for_oauth_callback_with<C, N, S>(
    listener: &TcpListener,
    expected_state: &str,
    deadline: StdDuration,
    cancelled: C,
    mut now: N,
    mut sleep: S,
    success_page: &str,
) -> Result<String, String>
where
    C: Fn() -> bool,
    N: FnMut() -> std::time::Instant,
    S: FnMut(StdDuration),
{
    let deadline = now() + deadline;
    loop {
        if cancelled() {
            return Err("Sign-in cancelled.".to_string());
        }
        if now() >= deadline {
            return Err("Timed out waiting for sign-in.".to_string());
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_read_timeout(Some(StdDuration::from_secs(5))).ok();
                let mut buffer = [0u8; 8192];
                let count = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..count]);
                match handle_oauth_request(&mut stream, &request, expected_state, success_page) {
                    OAuthCallback::Pending => {}
                    OAuthCallback::Code(code) => return Ok(code),
                    OAuthCallback::Denied(error) => {
                        let error = safe_oauth_error_code(&error);
                        return Err(format!("{error}: Google sign-in was denied."));
                    }
                    OAuthCallback::StateMismatch => {
                        return Err("state_mismatch: Google sign-in could not be verified.".to_string());
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => sleep(StdDuration::from_millis(100)),
            Err(_) => return Err("listener_error: The sign-in listener stopped unexpectedly.".to_string()),
        }
    }
}

fn safe_oauth_error_code(error: &str) -> String {
    match error {
        "access_denied" | "unauthorized_client" | "invalid_request"
        | "unsupported_response_type" | "server_error" | "temporarily_unavailable" => error.to_string(),
        _ => "google_error".to_string(),
    }
}

pub fn google_oauth_authorize(
    client_id: &str,
    scopes: &str,
    include_granted_scopes: bool,
    timeout: StdDuration,
    cancelled: impl Fn() -> bool,
    success_page: &str,
) -> Result<GoogleOAuthCode, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|_| "listener_error: Could not start local listener.".to_string())?;
    listener.set_nonblocking(true)
        .map_err(|_| "listener_error: Could not configure local listener.".to_string())?;
    let port = listener.local_addr()
        .map_err(|_| "listener_error: Could not read local listener port.".to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}");
    let verifier = pkce_verifier();
    let challenge = pkce_challenge(&verifier);
    let state = uuid::Uuid::new_v4().simple().to_string();
    let mut auth_url = url::Url::parse("https://accounts.google.com/o/oauth2/v2/auth")
        .map_err(|_| "url_error: Could not prepare Google sign-in.".to_string())?;
    {
        let mut query = auth_url.query_pairs_mut();
        query
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", scopes)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent");
        if include_granted_scopes {
            query.append_pair("include_granted_scopes", "true");
        }
    }
    open::that(auth_url.as_str())
        .map_err(|_| "browser_error: Could not open browser for sign-in.".to_string())?;
    let code = wait_for_oauth_callback_with(
        &listener,
        &state,
        timeout,
        cancelled,
        std::time::Instant::now,
        thread::sleep,
        success_page,
    )?;
    Ok(GoogleOAuthCode { code, redirect_uri, verifier })
}

pub fn connect_google() -> Result<String, String> {
    let client_id = std::env::var("GOOGLE_CLIENT_ID")
        .ok().filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "Setup needed: add GOOGLE_CLIENT_ID to desktop/.env.local".to_string())?;
    if !client_id.ends_with(".apps.googleusercontent.com") {
        return Err("Setup needed: GOOGLE_CLIENT_ID must be from a Google OAuth Desktop app".to_string());
    }
    let scope = google_calendar_oauth_scope().to_string();
    let authorization = google_oauth_authorize(
        &client_id,
        &scope,
        false,
        StdDuration::from_secs(180),
        || false,
        "Crowkey calendar is connected. You can close this window.",
    ).map_err(|error| {
        if error.starts_with("state_mismatch:") {
            "Calendar sign-in failed: state mismatch".to_string()
        } else if error.starts_with("access_denied:") || error.starts_with("google_error:") {
            "Calendar sign-in was denied".to_string()
        } else if error.starts_with("Timed out waiting for sign-in.") {
            "Calendar sign-in timed out or was cancelled".to_string()
        } else {
            error
        }
    })?;
    let code = authorization.code;
    let redirect_uri = authorization.redirect_uri;
    let verifier = authorization.verifier;
    let client_secret = std::env::var("GOOGLE_CLIENT_SECRET").ok()
        .filter(|value| !value.trim().is_empty());
    let mut token_params = vec![
            ("code", code.as_str()),
            ("client_id", client_id.as_str()),
            ("code_verifier", verifier.as_str()),
            ("grant_type", "authorization_code"),
            ("redirect_uri", redirect_uri.as_str()),
        ];
    if let Some(secret) = client_secret.as_deref() {
        token_params.push(("client_secret", secret));
    }
    let token_response = reqwest::blocking::Client::new()
        .post("https://oauth2.googleapis.com/token")
        .form(&token_params)
        .send()
        .map_err(|error| format!("Exchange calendar sign-in: {error}"))?;
    if !token_response.status().is_success() {
        return Err("Google Calendar sign-in failed".to_string());
    }
    let value: serde_json::Value = token_response.json()
        .map_err(|error| format!("Read calendar sign-in: {error}"))?;
    let access_token = value.get("access_token").and_then(|item| item.as_str()).ok_or_else(|| "Google Calendar sign-in returned no access token".to_string())?;
    let refresh_token = value.get("refresh_token").and_then(|item| item.as_str()).map(str::to_string);
    let granted_scope = value.get("scope").and_then(|item| item.as_str()).map(str::to_string)
        .or_else(|| Some(scope.clone()));
    save_google_tokens(&GoogleTokens { access_token: access_token.to_string(), refresh_token, scope: granted_scope })?;
    let email = reqwest::blocking::Client::new()
        .get("https://openidconnect.googleapis.com/v1/userinfo")
        .bearer_auth(access_token)
        .send()
        .ok()
        .and_then(|response| response.json::<serde_json::Value>().ok())
        .and_then(|value| value.get("email").and_then(|email| email.as_str()).map(str::to_string));
    Ok(email.unwrap_or_else(|| "Google account".to_string()))
}

pub fn disconnect_google() -> Result<(), String> {
    let entry = keyring::Entry::new("crowkey", "google_calendar")
        .map_err(|_| "Calendar sign-in is already removed".to_string());
    if let Ok(entry) = entry {
        if let Ok(stored) = entry.get_password() {
            if let Ok(tokens) = serde_json::from_str::<GoogleTokens>(&stored) {
                let token_to_revoke = tokens.refresh_token.as_deref().unwrap_or(&tokens.access_token);
                let _ = reqwest::blocking::Client::new()
                    .post("https://oauth2.googleapis.com/revoke")
                    .form(&[("token", token_to_revoke)])
                    .send();
            }
        }
    }
    delete_google_tokens()
}
impl CalendarProvider for GoogleCalendar {
    fn list_events(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<Vec<CalendarEvent>, String> {
        let access_token = google_access_token()?;
        let response = reqwest::blocking::Client::new()
            .get("https://www.googleapis.com/calendar/v3/calendars/primary/events")
            .bearer_auth(access_token)
            .query(&[("timeMin", start.to_rfc3339()), ("timeMax", end.to_rfc3339()), ("singleEvents", "true".to_string()), ("orderBy", "startTime".to_string())])
            .send()
            .map_err(|error| google_connection_error(error.status().map(|status| status.as_u16())))?;
        if !response.status().is_success() {
            return Err(google_http_error(response.status().as_u16()));
        }
        let value: serde_json::Value = response.json().map_err(|error| format!("Read Google Calendar: {error}"))?;
        let events = value.get("items").and_then(|items| items.as_array()).unwrap_or(&Vec::new())
            .iter().filter_map(|item| {
                let id = item.get("id").and_then(|value| value.as_str())?;
                let title = item.get("summary").and_then(|value| value.as_str()).unwrap_or("Untitled event");
                let start = item.pointer("/start/dateTime").and_then(|value| value.as_str())
                    .or_else(|| item.pointer("/start/date").and_then(|value| value.as_str()))?;
                let end = item.pointer("/end/dateTime").and_then(|value| value.as_str())
                    .or_else(|| item.pointer("/end/date").and_then(|value| value.as_str()))?;
                Some(CalendarEvent { id: id.to_string(), title: title.to_string(), start: start.to_string(), end: end.to_string(), location: item.get("location").and_then(|value| value.as_str()).map(str::to_string) })
            }).collect();
        Ok(events)
    }
    fn find_free_slot(&self, start: DateTime<Utc>, end: DateTime<Utc>, duration_minutes: i64) -> Result<Vec<CalendarEvent>, String> {
        let busy = self.list_events(start, end)?;
        let duration = Duration::minutes(duration_minutes.max(1));
        let mut cursor = start;
        let mut free = Vec::new();
        let mut busy_times = busy.iter().filter_map(|event| {
            let event_start = DateTime::parse_from_rfc3339(&event.start).ok()?.with_timezone(&Utc);
            let event_end = DateTime::parse_from_rfc3339(&event.end).ok()?.with_timezone(&Utc);
            Some((event_start, event_end))
        }).collect::<Vec<_>>();
        busy_times.sort_by_key(|value| value.0);
        for (busy_start, busy_end) in busy_times {
            if cursor + duration <= busy_start {
                free.push(CalendarEvent { id: uuid::Uuid::new_v4().to_string(), title: "Free time".to_string(), start: cursor.to_rfc3339(), end: (cursor + duration).to_rfc3339(), location: None });
            }
            cursor = cursor.max(busy_end);
        }
        if cursor + duration <= end {
            free.push(CalendarEvent { id: uuid::Uuid::new_v4().to_string(), title: "Free time".to_string(), start: cursor.to_rfc3339(), end: (cursor + duration).to_rfc3339(), location: None });
        }
        Ok(free)
    }
    fn add_event(&self, title: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<CalendarEvent, String> {
        let access_token = google_mutation_token()?;
        let body = serde_json::json!({
            "summary": title,
            "start": {"dateTime": start.to_rfc3339()},
            "end": {"dateTime": end.to_rfc3339()}
        });
        let response = reqwest::blocking::Client::new()
            .post("https://www.googleapis.com/calendar/v3/calendars/primary/events")
            .bearer_auth(access_token).json(&body).send()
            .map_err(|error| google_connection_error(error.status().map(|status| status.as_u16())))?;
        if !response.status().is_success() { return Err(google_http_error(response.status().as_u16())); }
        google_event_from_response(response)
    }
    fn move_event(&self, event_id: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<CalendarEvent, String> {
        let access_token = google_mutation_token()?;
        let body = serde_json::json!({
            "start": {"dateTime": start.to_rfc3339()},
            "end": {"dateTime": end.to_rfc3339()}
        });
        let response = reqwest::blocking::Client::new()
            .patch(format!("https://www.googleapis.com/calendar/v3/calendars/primary/events/{event_id}"))
            .bearer_auth(access_token).json(&body).send()
            .map_err(|error| google_connection_error(error.status().map(|status| status.as_u16())))?;
        if !response.status().is_success() { return Err(google_http_error(response.status().as_u16())); }
        google_event_from_response(response)
    }
    fn rename_event(&self, event_id: &str, new_title: &str) -> Result<CalendarEvent, String> {
        let new_title = new_title.trim();
        if new_title.is_empty() {
            return Err("A new calendar title is required".into());
        }
        let access_token = google_mutation_token()?;
        let response = reqwest::blocking::Client::new()
            .patch(format!("https://www.googleapis.com/calendar/v3/calendars/primary/events/{event_id}"))
            .bearer_auth(access_token)
            .json(&serde_json::json!({ "summary": new_title }))
            .send()
            .map_err(|error| google_connection_error(error.status().map(|status| status.as_u16())))?;
        if !response.status().is_success() { return Err(google_http_error(response.status().as_u16())); }
        google_event_from_response(response)
    }
    fn delete_event(&self, event_id: &str) -> Result<(), String> {
        let access_token = google_mutation_token()?;
        let response = reqwest::blocking::Client::new()
            .delete(format!("https://www.googleapis.com/calendar/v3/calendars/primary/events/{event_id}"))
            .bearer_auth(access_token).send()
            .map_err(|error| google_connection_error(error.status().map(|status| status.as_u16())))?;
        if response.status().is_success() || response.status().as_u16() == 204 { Ok(()) } else { Err(google_http_error(response.status().as_u16())) }
    }
}

fn calendar_rule_for_action(settings: &Settings, action: &str) -> Result<CalendarRule, String> {
    if !CalendarAccessLevel::from_settings(&settings.calendar_access_level).allows(action) {
        log_calendar_action(action, "denied", "Calendar access level does not allow this action");
        return Err("Calendar access level does not allow changing calendar events".to_string());
    }
    let rule = CalendarRule::from_settings(settings.calendar_action_rules.get(action).map(String::as_str).unwrap_or("ask"));
    if matches!(action, "move_event" | "delete_event") && rule == CalendarRule::Always {
        log_calendar_action(action, "denied", "Move and delete actions cannot always allow");
        return Err("Moving or deleting calendar events must ask every time".to_string());
    }
    Ok(rule)
}

pub fn calendar_action_requires_confirmation(settings: &Settings, action: &str) -> Result<bool, String> {
    Ok(calendar_rule_for_action(settings, action)? == CalendarRule::Ask)
}

pub fn permission_for_action(settings: &Settings, action: &str, user_confirmed: Option<bool>) -> Result<(), String> {
    let rule = calendar_rule_for_action(settings, action)?;
    match rule {
        CalendarRule::Block => {
            log_calendar_action(action, "denied", "Blocked by the calendar action rule");
            Err("Calendar action is blocked".to_string())
        }
        CalendarRule::Ask => {
            if !user_confirmed.unwrap_or(false) {
                log_calendar_action(action, "denied", "Confirmation was denied or timed out");
                return Err("Permission check timed out or was denied. The calendar action did not run".to_string());
            }
            log_calendar_action(action, "allowed", "User confirmed");
            Ok(())
        }
        CalendarRule::Always => {
            log_calendar_action(action, "allowed", "Always allow rule");
            Ok(())
        }
    }
}

pub fn log_calendar_action(action: &str, result: &str, detail: &str) {
    eprintln!("[crowkey] activity log: calendar action={} result={} detail={}", action, result, detail);
}

pub fn calendar_status(settings: &Settings) -> CalendarStatus {
    let setup_needed = std::env::var("GOOGLE_CLIENT_ID")
        .ok()
        .filter(|value| value.trim().ends_with(".apps.googleusercontent.com"))
        .is_none();
    let google_status = if setup_needed {
        "Setup needed"
    } else if settings.calendar_provider.eq_ignore_ascii_case("google") {
        let scope_missing_for_wider_access = matches!(
            CalendarAccessLevel::from_settings(&settings.calendar_access_level),
            CalendarAccessLevel::ReadAndAdd | CalendarAccessLevel::Full
        ) && match keyring::Entry::new("crowkey", "google_calendar").and_then(|entry| entry.get_password()) {
            Ok(stored) => match serde_json::from_str::<GoogleTokens>(&stored) {
                Ok(tokens) => tokens.scope.as_deref().map(|scope| !scope.contains("calendar.events")).unwrap_or(true),
                Err(_) => true,
            },
            Err(_) => true,
        };
        if scope_missing_for_wider_access {
            "Needs reconnect"
        } else if settings.google_calendar_connected {
            "Connected"
        } else {
            match keyring::Entry::new("crowkey", "google_calendar").and_then(|entry| entry.get_password()) {
                Ok(value) if !value.trim().is_empty() => "Connected",
                _ => "Needs reconnect",
            }
        }
    } else {
        "Not connected"
    };
    let permissions = settings.calendar_action_rules.iter().map(|(action, rule)| (action.clone(), rule.clone())).collect();
    CalendarStatus {
        provider: settings.calendar_provider.clone(),
        google_status: google_status.to_string(),
        google_email: settings.google_calendar_email.clone(),
        access_level: settings.calendar_access_level.clone(),
        setup_needed,
        permissions,
    }
}

pub fn selected_provider(settings: &Settings) -> Arc<dyn CalendarProvider> {
    if settings.calendar_provider.eq_ignore_ascii_case("google") {
        Arc::new(GoogleCalendar)
    } else {
        Arc::new(LocalCalendar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpStream};

    #[test]
    fn oauth_listener_remains_open_after_simulated_sixty_seconds() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = std::time::Instant::now();
        let elapsed = Cell::new(StdDuration::ZERO);
        let started_at = base;
        let result = wait_for_oauth_callback_with(
            &listener,
            "expected-state",
            StdDuration::from_secs(300),
            || false,
            || started_at + elapsed.get(),
            |duration| {
                elapsed.set(elapsed.get() + StdDuration::from_secs(61).max(duration));
                let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                write!(
                    client,
                    "GET /?state=expected-state&code=approved-code HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
                ).unwrap();
            },
            "Crowkey is connected. You can close this tab.",
        );
        assert_eq!(result.unwrap(), "approved-code");
        assert!(elapsed.get() >= StdDuration::from_secs(60));
    }

    #[test]
    fn unrelated_request_does_not_end_oauth_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let client_thread = thread::spawn(move || {
            let mut responses = Vec::new();
            for target in [
                "/favicon.ico",
                "/?state=expected-state&code=approved-code",
            ] {
                let mut client = TcpStream::connect(address).unwrap();
                write!(client, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
                client.shutdown(Shutdown::Write).unwrap();
                let mut response = String::new();
                client.read_to_string(&mut response).unwrap();
                responses.push(response);
            }
            responses
        });
        let result = wait_for_oauth_callback_with(
            &listener,
            "expected-state",
            StdDuration::from_secs(5),
            || false,
            std::time::Instant::now,
            thread::sleep,
            "Crowkey is connected. You can close this tab.",
        );
        assert_eq!(result.unwrap(), "approved-code");
        let responses = client_thread.join().unwrap();
        assert!(responses[0].starts_with("HTTP/1.1 404"));
        assert!(responses[0].contains("Content-Type: text/plain"));
        assert!(responses[1].contains("Crowkey is connected. You can close this tab."));
    }

    #[test]
    fn access_denied_callback_returns_a_safe_reason() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let client_thread = thread::spawn(move || {
            let mut client = TcpStream::connect(address).unwrap();
            write!(
                client,
                "GET /?state=expected-state&error=access_denied HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
            ).unwrap();
            client.shutdown(Shutdown::Write).unwrap();
            let mut response = String::new();
            client.read_to_string(&mut response).unwrap();
            response
        });
        let result = wait_for_oauth_callback_with(
            &listener,
            "expected-state",
            StdDuration::from_secs(5),
            || false,
            std::time::Instant::now,
            thread::sleep,
            "Crowkey is connected. You can close this tab.",
        );
        assert_eq!(
            result.unwrap_err(),
            "access_denied: Google sign-in was denied."
        );
        assert!(client_thread.join().unwrap().contains("Google sign-in was denied."));
    }

    #[test]
    fn oauth_error_reason_does_not_expose_unrecognized_callback_values() {
        assert_eq!(safe_oauth_error_code("access_denied"), "access_denied");
        assert_eq!(safe_oauth_error_code("secret-token-value"), "google_error");
    }

    #[test]
    fn google_mutation_scope_is_required_for_write_operations() {
        let read_only = GoogleTokens {
            access_token: "test".to_string(),
            refresh_token: None,
            scope: Some("openid email https://www.googleapis.com/auth/calendar.readonly".to_string()),
        };
        assert!(!read_only.has_mutation_scope());

        let full = GoogleTokens {
            scope: Some("openid email https://www.googleapis.com/auth/calendar.events".to_string()),
            ..Default::default()
        };
        assert!(full.has_mutation_scope());
    }

    #[test]
    fn google_oauth_requests_calendar_event_scope_up_front() {
        assert_eq!(
            google_calendar_oauth_scope(),
            "openid email https://www.googleapis.com/auth/calendar.events"
        );
    }

    use chrono::Timelike;

    #[test]
    fn parses_rfc3339_offset() {
        let parsed = parse_calendar_datetime("2026-11-23T18:00:00+05:30").unwrap();
        assert_eq!(parsed.to_rfc3339(), "2026-11-23T12:30:00+00:00");
    }

    #[test]
    fn parses_date_only() {
        let parsed = parse_calendar_datetime("2026-11-23").unwrap();
        assert_eq!(parsed.with_timezone(&chrono::FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap()).format("%Y-%m-%d").to_string(), "2026-11-23");
    }

    #[test]
    fn missing_end_defaults_to_one_hour_for_add_event() {
        let (start, end) = normalize_calendar_range(
            Some("2026-11-23T18:00:00+05:30"),
            None,
            None,
            CalendarRangeEnd::OneHourAfterStart,
        ).unwrap();
        assert_eq!(end - start, Duration::hours(1));
    }

    #[test]
    fn missing_end_defaults_to_end_of_start_day_for_list() {
        let (start, end) = normalize_calendar_range(
            Some("2026-11-23"),
            None,
            None,
            CalendarRangeEnd::EndOfStartDay,
        ).unwrap();
        assert!(end > start);
        assert_eq!(end.with_timezone(&Local).hour(), 0);
    }

    #[test]
    fn end_before_start_is_rejected_for_add_event() {
        let error = normalize_calendar_range(
            Some("2026-11-23T18:00:00+05:30"),
            Some("2026-11-23T17:00:00+05:30"),
            None,
            CalendarRangeEnd::OneHourAfterStart,
        ).unwrap_err();
        assert!(error.contains("before"));
    }

    #[test]
    fn end_before_start_is_swapped_for_list_events() {
        let (start, end) = normalize_calendar_range(
            Some("2026-11-23T18:00:00+05:30"),
            Some("2026-11-23T17:00:00+05:30"),
            None,
            CalendarRangeEnd::EndOfStartDay,
        ).unwrap();
        assert_eq!(start.to_rfc3339(), "2026-11-23T12:30:00+00:00");
        assert!(end > start);
    }

    #[test]
    fn india_offset_is_stable_without_daylight_saving() {
        let parsed = parse_calendar_datetime("2026-11-23T18:00:00+05:30").unwrap();
        assert_eq!(parsed.with_timezone(&chrono::FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap()).format("%H:%M").to_string(), "18:00");
    }

    #[test]
    fn access_levels_control_mutations() {
        assert!(CalendarAccessLevel::ReadOnly.allows("list_events"));
        assert!(!CalendarAccessLevel::ReadOnly.allows("add_event"));
        assert!(CalendarAccessLevel::ReadAndAdd.allows("add_event"));
        assert!(!CalendarAccessLevel::ReadAndAdd.allows("move_event"));
        assert!(!CalendarAccessLevel::ReadAndAdd.allows("rename_event"));
        assert!(CalendarAccessLevel::Full.allows("move_event"));
        assert!(CalendarAccessLevel::Full.allows("rename_event"));
    }

    #[test]
    fn renaming_an_event_changes_its_title_without_moving_it() {
        let original = CalendarEvent {
            id: "event-1".into(),
            title: "Old title".into(),
            start: "2026-11-30T07:30:00Z".into(),
            end: "2026-11-30T08:30:00Z".into(),
            location: Some("Office".into()),
        };
        let mut events = vec![original.clone()];
        let renamed = rename_event_in_memory(&mut events, "event-1", " New title ").unwrap();
        assert_eq!(renamed.title, "New title");
        assert_eq!(renamed.start, original.start);
        assert_eq!(renamed.end, original.end);
        assert_eq!(renamed.location, original.location);
        assert!(rename_event_in_memory(&mut events, "event-1", " ").is_err());
    }

    #[test]
    fn blocked_and_always_allow_rules() {
        let mut settings = Settings::default();
        settings.calendar_action_rules.insert("list_events".to_string(), "block".to_string());
        assert!(permission_for_action(&settings, "list_events", None).is_err());
        settings.calendar_action_rules.insert("list_events".to_string(), "always".to_string());
        assert!(permission_for_action(&settings, "list_events", None).is_ok());
    }

    #[test]
    fn move_and_delete_cannot_always_allow() {
        let mut settings = Settings::default();
        settings.calendar_action_rules.insert("move_event".to_string(), "always".to_string());
        assert!(permission_for_action(&settings, "move_event", None).is_err());
    }

    #[test]
    fn rename_event_requires_full_access_and_confirmation_by_default() {
        let mut settings = Settings::default();
        settings.calendar_access_level = "full".to_string();
        assert!(permission_for_action(&settings, "rename_event", None).is_err());
        assert!(permission_for_action(&settings, "rename_event", Some(true)).is_ok());
    }

    #[test]
    fn ask_rule_requires_confirmation() {
        let mut settings = Settings::default();
        settings.calendar_access_level = "read_and_add".to_string();
        settings.calendar_action_rules.insert("add_event".to_string(), "ask".to_string());
        assert!(permission_for_action(&settings, "add_event", None).is_err());
        assert!(permission_for_action(&settings, "add_event", Some(true)).is_ok());
    }
}
