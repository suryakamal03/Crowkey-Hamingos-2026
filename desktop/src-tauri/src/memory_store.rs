use rusqlite::{params, Connection, OptionalExtension, Result as SqlResult};
use serde::{Deserialize, Serialize};
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Weekday};
use std::fs;
use std::path::{Path, PathBuf};
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Emitter};

static DEFAULT_MEMORY_DB_PATH: OnceLock<PathBuf> = OnceLock::new();
static MEMORY_ACTIVITY_APP: OnceLock<AppHandle> = OnceLock::new();
static ANNOUNCED_REMINDERS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

pub fn set_default_db_path(path: PathBuf) -> Result<(), String> {
    DEFAULT_MEMORY_DB_PATH.set(path).map_err(|_| "memory database path was already configured".to_string())
}

pub fn default_store() -> Result<SQLiteMemoryStore, String> {
    let path = DEFAULT_MEMORY_DB_PATH.get().ok_or_else(|| "memory database path is unavailable".to_string())?;
    Ok(SQLiteMemoryStore::new(path.clone()))
}

pub fn begin_reminder_session() {
    if let Some(announced) = ANNOUNCED_REMINDERS.get() {
        if let Ok(mut announced) = announced.lock() {
            announced.clear();
        }
    } else {
        let _ = ANNOUNCED_REMINDERS.set(Mutex::new(HashSet::new()));
    }
}

pub fn mark_reminder_announced(id: &str) -> bool {
    let announced = ANNOUNCED_REMINDERS.get_or_init(|| Mutex::new(HashSet::new()));
    announced.lock().map(|mut announced| announced.insert(id.to_string())).unwrap_or(false)
}

pub fn init_activity_sink(app: AppHandle) {
    let _ = MEMORY_ACTIVITY_APP.set(app);
}

pub fn memory_activity_event(action: &str, time: &str, result: &str) -> serde_json::Value {
    serde_json::json!({
        "action": action,
        "time": time,
        "result": result,
    })
}

pub fn log_memory_activity(action: &str, result: &str) {
    let event = memory_activity_event(action, &Local::now().to_rfc3339(), result);
    if let Some(app) = MEMORY_ACTIVITY_APP.get() {
        let _ = app.emit("memory-activity", event.clone());
    }
    eprintln!(
        "[crowkey] activity log: memory action={} time={} result={}",
        event["action"].as_str().unwrap_or("unknown"),
        event["time"].as_str().unwrap_or(""),
        event["result"].as_str().unwrap_or("failed"),
    );
}

pub fn bill_activity_event(action: &str, bill_id: Option<&str>, time: &str, result: &str) -> serde_json::Value {
    serde_json::json!({
        "action": action,
        "bill_id": bill_id,
        "time": time,
        "result": result,
    })
}

pub fn log_bill_activity(action: &str, bill_id: Option<&str>, result: &str) {
    let event = bill_activity_event(action, bill_id, &Local::now().to_rfc3339(), result);
    if let Some(app) = MEMORY_ACTIVITY_APP.get() {
        let _ = app.emit("bill-activity", event.clone());
    }
    eprintln!(
        "[crowkey] activity log: bills action={} time={} result={} bill_id={}",
        event["action"].as_str().unwrap_or("unknown"),
        event["time"].as_str().unwrap_or(""),
        event["result"].as_str().unwrap_or("failed"),
        event["bill_id"].as_str().unwrap_or(""),
    );
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryFact {
    pub id: String,
    pub text: String,
    pub category: String,
    pub created_at: String,
    pub updated_at: String,
    pub pinned: bool,
    pub source_conversation_id: Option<String>,
    pub source: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reminder {
    pub id: String,
    pub text: String,
    pub created_at: String,
    pub due_at: String,
    pub status: String,
    pub delivered_at: Option<String>,
    pub repeat: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationSummary {
    pub id: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bill {
    pub id: String,
    pub payee: String,
    pub amount: i64,
    pub currency: String,
    pub due_date: String,
    pub status: String,
    pub created_at: String,
    pub paid_at: Option<String>,
    pub source: String,
    pub simulated_receipt_id: Option<String>,
}

pub trait MemoryStore: Send + Sync {
    fn add_fact(&self, text: &str, category: &str, conversation_id: Option<&str>) -> SqlResult<String>;
    fn find_similar_fact(&self, text: &str) -> SqlResult<Option<MemoryFact>>;
    fn list_facts(&self, limit: usize) -> SqlResult<Vec<MemoryFact>>;
    fn search_facts(&self, query: &str, limit: usize) -> SqlResult<Vec<MemoryFact>>;
    fn toggle_pin(&self, id: &str, pinned: bool) -> SqlResult<()>;
    fn delete_fact(&self, id: &str) -> SqlResult<()>;
    fn delete_matching_fact(&self, text: &str) -> SqlResult<bool>;
    fn matching_facts(&self, text: &str) -> SqlResult<Vec<MemoryFact>>;
    fn add_reminder(&self, text: &str, due_at: &str) -> SqlResult<String>;
    fn list_reminders(&self, range: &str) -> SqlResult<Vec<Reminder>>;
    fn reminder_by_id(&self, id: &str) -> SqlResult<Option<Reminder>>;
    fn claim_due_reminders(&self, now: &str) -> SqlResult<Vec<Reminder>>;
    fn complete_reminder(&self, id: &str) -> SqlResult<()>;
    fn snooze_reminder(&self, id: &str, due_at: &str) -> SqlResult<()>;
    fn matching_reminders(&self, text: &str) -> SqlResult<Vec<Reminder>>;
    fn cancel_reminder(&self, id: &str) -> SqlResult<()>;
    fn forget_everything(&self) -> SqlResult<()>;
    fn save_conversation_summary(&self, summary: &str) -> SqlResult<String>;
    fn recent_conversations(&self, limit: usize) -> SqlResult<Vec<ConversationSummary>>;
    fn top_retrieval(&self, query: &str, limit: usize) -> SqlResult<Vec<MemoryFact>>;
    fn export_json(&self) -> SqlResult<String>;
}

pub trait MemoryRetriever: Send + Sync {
    fn retrieve(&self, facts: &[MemoryFact], query: &str, limit: usize) -> Vec<MemoryFact>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct KeywordMemoryRetriever;

impl MemoryRetriever for KeywordMemoryRetriever {
    fn retrieve(&self, facts: &[MemoryFact], query: &str, limit: usize) -> Vec<MemoryFact> {
        let query_tokens = normalize_memory_text(query)
            .split_whitespace()
            .map(str::to_string)
            .collect::<std::collections::HashSet<_>>();
        let mut ranked = facts.iter().cloned().filter_map(|fact| {
            let fact_tokens = normalize_memory_text(&fact.text)
                .split_whitespace()
                .map(str::to_string)
                .collect::<std::collections::HashSet<_>>();
            let overlap = query_tokens.intersection(&fact_tokens).count();
            if !query_tokens.is_empty() && overlap == 0 {
                return None;
            }
            let recency = DateTime::parse_from_rfc3339(&fact.updated_at)
                .map(|timestamp| timestamp.timestamp())
                .unwrap_or_default();
            let score = overlap as i64 * 1_000_000_000 + recency;
            Some((fact, score))
        }).collect::<Vec<_>>();
        ranked.sort_by(|left, right| right.1.cmp(&left.1));
        ranked.into_iter().take(limit).map(|(fact, _)| fact).collect()
    }
}

pub fn normalize_memory_text(value: &str) -> String {
    let mut out = value
        .to_lowercase()
        .chars()
        .filter(|ch| ch.is_alphanumeric() || ch.is_whitespace())
        .collect::<String>();
    while out.contains("  ") { out = out.replace("  ", " "); }
    out.trim().to_string()
}

fn similarity_tokens(left: &str, right: &str) -> bool {
    let left = normalize_memory_text(left);
    let right = normalize_memory_text(right);
    if left.is_empty() || right.is_empty() {
        return false;
    }
    if left == right || left.contains(&right) || right.contains(&left) {
        return true;
    }
    let left_tokens = left.split_whitespace().collect::<std::collections::HashSet<_>>();
    let right_tokens = right.split_whitespace().collect::<std::collections::HashSet<_>>();
    if left_tokens.is_empty() || right_tokens.is_empty() {
        return false;
    }
    let overlap = left_tokens.intersection(&right_tokens).count();
    let union = left_tokens.union(&right_tokens).count();
    if union == 0 {
        return false;
    }
    (overlap as f32 / union as f32) >= 0.5
}

fn forget_target(value: &str) -> String {
    let cleaned = value
        .to_ascii_lowercase()
        .replace("forget about ", "")
        .replace("forget that ", "")
        .replace("forget ", "")
        .replace("delete ", "")
        .replace("remove ", "")
        .trim()
        .to_string();
    normalize_memory_text(&cleaned)
}

fn reminder_in_range(reminder: &Reminder, range: &str, now: DateTime<Local>) -> bool {
    if range == "all" || range.trim().is_empty() {
        return true;
    }
    let due = match DateTime::parse_from_rfc3339(&reminder.due_at) {
        Ok(due) => due.with_timezone(&Local),
        Err(_) => return false,
    };
    match range {
        "today" => due.date_naive() == now.date_naive(),
        "tomorrow" => due.date_naive() == now.date_naive() + Duration::days(1),
        "this_week" => {
            let monday = now.date_naive() - Duration::days(now.weekday().num_days_from_monday() as i64);
            due.date_naive() >= monday && due.date_naive() < monday + Duration::days(7)
        }
        "next_7_days" => due >= now && due < now + Duration::days(7),
        _ => false,
    }
}

pub fn fact_is_sensitive(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let banned = [
        "password", "api key", "api token", "secret key", "private key", "credential",
        "bearer token", "access token", "refresh token",
        "credit card", "debit card", "card number", "bank account", "bank number", "routing number",
        "social security", "ssn", "aadhaar", "aadhar", "pan number", "pan card", "pan is", "pan:",
        "passport", "drivers license",
        "driver's license", "driving licence", "national id", "tax id", "tax identification",
        "identity number", "insurance id", "account number", "financial account", "pin code",
        "security code", "verification code", "one-time password", "one time password", "otp",
        "cvv", "cvc", "health", "medical", "medication", "diagnosis", "hospital",
        "id number", "identification number",
    ];
    let words = lower.split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    let has_pan_number = words.windows(2).any(|pair| {
        pair[0] == "pan"
            && pair[1].len() == 10
            && pair[1].matches(char::is_numeric).count() == 4
            && pair[1].matches(char::is_alphabetic).count() == 6
    });
    let has_sensitive = has_pan_number || banned.iter().any(|needle| lower.contains(needle));
    if has_sensitive {
        return true;
    }
    let digits = lower.matches(char::is_numeric).count();
    let letters = lower.matches(char::is_alphabetic).count();
    if digits > 12 && letters < 12 {
        return true;
    }
    if digits >= 4 && letters < 5 {
        return true;
    }
    false
}

fn open_connection(path: &Path) -> SqlResult<Connection> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| rusqlite::Error::InvalidParameterName(format!("create memory directory: {error}")))?;
    }
    let conn = Connection::open(path)?;
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS facts (
            id TEXT PRIMARY KEY,
            text TEXT NOT NULL,
            category TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            pinned INTEGER NOT NULL DEFAULT 0,
            source_conversation_id TEXT,
            source TEXT NOT NULL DEFAULT 'explicit',
            status TEXT NOT NULL DEFAULT 'active'
        );

        CREATE TABLE IF NOT EXISTS reminders (
            id TEXT PRIMARY KEY,
            text TEXT NOT NULL,
            created_at TEXT NOT NULL,
            due_at TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            delivered_at TEXT,
            repeat TEXT NOT NULL DEFAULT 'none'
        );

        CREATE TABLE IF NOT EXISTS conversations (
            id TEXT PRIMARY KEY,
            started_at TEXT NOT NULL,
            ended_at TEXT,
            summary TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS turns (
            id TEXT PRIMARY KEY,
            conversation_id TEXT NOT NULL,
            role TEXT NOT NULL,
            text TEXT NOT NULL,
            ts TEXT NOT NULL,
            FOREIGN KEY(conversation_id) REFERENCES conversations(id)
        );

        CREATE TABLE IF NOT EXISTS bills (
            id TEXT PRIMARY KEY,
            payee TEXT NOT NULL,
            amount INTEGER NOT NULL CHECK(amount BETWEEN 1 AND 100000),
            currency TEXT NOT NULL DEFAULT 'INR' CHECK(currency = 'INR'),
            due_date TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'due' CHECK(status IN ('due', 'paid', 'cancelled')),
            created_at TEXT NOT NULL,
            paid_at TEXT,
            source TEXT NOT NULL CHECK(source IN ('sample', 'user', 'email')),
            simulated_receipt_id TEXT
        );

        CREATE TABLE IF NOT EXISTS bill_approval_attempts (
            bill_id TEXT PRIMARY KEY,
            last_approval_at TEXT NOT NULL,
            FOREIGN KEY(bill_id) REFERENCES bills(id)
        );

        CREATE TABLE IF NOT EXISTS bill_due_reminders (
            bill_id TEXT PRIMARY KEY,
            reminder_id TEXT NOT NULL UNIQUE,
            FOREIGN KEY(bill_id) REFERENCES bills(id)
        );

        CREATE VIRTUAL TABLE IF NOT EXISTS facts_fts USING fts5(fact_id UNINDEXED, text, category);
        CREATE VIRTUAL TABLE IF NOT EXISTS conversations_fts USING fts5(conversation_id UNINDEXED, summary);
        "#,
    )?;
    ensure_fact_column(&conn, "source", "TEXT NOT NULL DEFAULT 'explicit'")?;
    ensure_fact_column(&conn, "status", "TEXT NOT NULL DEFAULT 'active'")?;
    seed_sample_bills(&conn)?;
    Ok(conn)
}

fn seed_sample_bills(conn: &Connection) -> SqlResult<()> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM bills", [], |row| row.get(0))?;
    if count == 0 {
        restore_sample_bills(conn)?;
    }
    sync_bill_due_reminders(conn)
}

fn restore_sample_bills(conn: &Connection) -> SqlResult<()> {
    let today = Local::now().date_naive();
    let samples = [
        ("sample-electricity", "Electricity", 1800, today + Duration::days(3)),
        ("sample-water", "Water", 450, today + Duration::days(6)),
        ("sample-internet", "Internet", 999, today - Duration::days(1)),
        ("sample-phone-recharge", "Phone recharge", 299, today + Duration::days(10)),
    ];
    let now = timestamp_now();
    for (id, payee, amount, due_date) in samples {
        conn.execute(
            "INSERT OR REPLACE INTO bills (id, payee, amount, currency, due_date, status, created_at, paid_at, source, simulated_receipt_id)
             VALUES (?1, ?2, ?3, 'INR', ?4, 'due', ?5, NULL, 'sample', NULL)",
            params![id, payee, amount, due_date.format("%Y-%m-%d").to_string(), now],
        )?;
    }
    sync_bill_due_reminders(conn)
}

fn sync_bill_due_reminders(conn: &Connection) -> SqlResult<()> {
    let active = {
        let mut statement = conn.prepare("SELECT id, payee, due_date FROM bills WHERE status = 'due'")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.collect::<SqlResult<Vec<_>>>()?
    };
    for (bill_id, payee, due_date) in active {
        let mapped = conn.query_row(
            "SELECT reminder_id FROM bill_due_reminders WHERE bill_id = ?",
            [&bill_id],
            |row| row.get::<_, String>(0),
        ).optional()?;
        if let Some(reminder_id) = mapped {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM reminders WHERE id = ?)",
                [&reminder_id],
                |row| row.get(0),
            )?;
            if exists {
                continue;
            }
            conn.execute("DELETE FROM bill_due_reminders WHERE bill_id = ?", [&bill_id])?;
        }
        let due_date = NaiveDate::parse_from_str(&due_date, "%Y-%m-%d")
            .map_err(|error| rusqlite::Error::InvalidParameterName(format!("invalid bill due date: {error}")))?;
        let reminder_date = due_date - Duration::days(1);
        let Some(reminder_at) = Local.from_local_datetime(
            &reminder_date.and_hms_opt(9, 0, 0).ok_or_else(|| {
                rusqlite::Error::InvalidParameterName("invalid bill reminder time".into())
            })?,
        ).single() else {
            continue;
        };
        if reminder_at <= Local::now() {
            continue;
        }
        let reminder_id = format!("reminder-{}", uuid::Uuid::new_v4());
        conn.execute(
            "INSERT INTO reminders (id, text, created_at, due_at, status, repeat) VALUES (?1, ?2, ?3, ?4, 'pending', 'none')",
            params![
                reminder_id,
                format!("Simulated bill due: {payee}"),
                timestamp_now(),
                reminder_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
            ],
        )?;
        conn.execute(
            "INSERT INTO bill_due_reminders (bill_id, reminder_id) VALUES (?1, ?2)",
            params![bill_id, reminder_id],
        )?;
    }
    let stale = {
        let mut statement = conn.prepare(
            "SELECT mapping.bill_id, mapping.reminder_id
             FROM bill_due_reminders mapping
             LEFT JOIN bills ON bills.id = mapping.bill_id
             WHERE bills.id IS NULL OR bills.status != 'due'",
        )?;
        let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        rows.collect::<SqlResult<Vec<_>>>()?
    };
    for (bill_id, reminder_id) in stale {
        conn.execute(
            "UPDATE reminders SET status = 'cancelled' WHERE id = ? AND status IN ('pending', 'delivered', 'snoozed')",
            [&reminder_id],
        )?;
        conn.execute("DELETE FROM bill_due_reminders WHERE bill_id = ?", [&bill_id])?;
    }
    Ok(())
}

fn cancel_bill_due_reminder(conn: &Connection, bill_id: &str) -> SqlResult<()> {
    if let Some(reminder_id) = conn.query_row(
        "SELECT reminder_id FROM bill_due_reminders WHERE bill_id = ?",
        [bill_id],
        |row| row.get::<_, String>(0),
    ).optional()? {
        conn.execute(
            "UPDATE reminders SET status = 'cancelled' WHERE id = ? AND status IN ('pending', 'delivered', 'snoozed')",
            [&reminder_id],
        )?;
        conn.execute("DELETE FROM bill_due_reminders WHERE bill_id = ?", [bill_id])?;
    }
    Ok(())
}

fn ensure_fact_column(conn: &Connection, column: &str, definition: &str) -> SqlResult<()> {
    let mut statement = conn.prepare("PRAGMA table_info(facts)")?;
    let columns = statement.query_map([], |row| row.get::<_, String>(1))?;
    for existing in columns {
        if existing? == column {
            return Ok(());
        }
    }
    conn.execute_batch(&format!("ALTER TABLE facts ADD COLUMN {column} {definition}"))?;
    Ok(())
}

fn timestamp_now() -> String {
    Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

pub fn parse_reminder_datetime(input: &str, now: DateTime<Local>) -> Result<DateTime<Local>, String> {
    let value = input.trim();
    if let Ok(parsed) = DateTime::parse_from_rfc3339(value) {
        let local = parsed.with_timezone(&Local);
        return if local < now { Err("past date".into()) } else { Ok(local) };
    }
    for format in ["%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(value, format) {
            let local = match Local.from_local_datetime(&naive) {
                chrono::LocalResult::Single(value) => value,
                chrono::LocalResult::Ambiguous(_, _) => return Err("ambiguous local time".into()),
                chrono::LocalResult::None => return Err("invalid local time".into()),
            };
            return if local < now { Err("past date".into()) } else { Ok(local) };
        }
    }

    let lower = value.to_ascii_lowercase();
    let (date_text, time_text) = if let Some((date, time)) = lower.split_once(" at ") {
        (date.trim(), Some(time.trim()))
    } else {
        (lower.as_str(), None)
    };
    let time = match time_text {
        Some(value) => parse_time_of_day(value)?,
        None => NaiveTime::from_hms_opt(9, 0, 0).expect("valid default reminder time"),
    };
    let date_text = date_text.trim().trim_end_matches(',').trim();
    let date = if date_text == "today" {
        now.date_naive()
    } else if date_text == "tomorrow" {
        now.date_naive() + Duration::days(1)
    } else if let Some(rest) = date_text.strip_prefix("in ") {
        let words = rest.split_whitespace().collect::<Vec<_>>();
        if words.len() != 2 {
            return Err("ambiguous date".into());
        }
        let count = parse_count(words[0]).ok_or_else(|| "ambiguous date".to_string())?;
        match words[1].trim_end_matches('s') {
            "day" => now.date_naive() + Duration::days(count),
            "week" => now.date_naive() + Duration::weeks(count),
            _ => return Err("ambiguous date".into()),
        }
    } else if let Some(day) = parse_weekday(date_text) {
        let days_until = (day.num_days_from_monday() as i64
            - now.weekday().num_days_from_monday() as i64)
            .rem_euclid(7);
        now.date_naive() + Duration::days(if days_until == 0 { 7 } else { days_until })
    } else if let Ok(date) = NaiveDate::parse_from_str(date_text, "%Y-%m-%d") {
        date
    } else {
        parse_month_day(date_text, now.year())?
    };

    let naive = NaiveDateTime::new(date, time);
    let resolved = match Local.from_local_datetime(&naive) {
        chrono::LocalResult::Single(value) => value,
        chrono::LocalResult::Ambiguous(_, _) => return Err("ambiguous local time".into()),
        chrono::LocalResult::None => return Err("invalid local time".into()),
    };
    if resolved < now {
        return Err("past date".into());
    }
    Ok(resolved)
}

fn parse_count(value: &str) -> Option<i64> {
    match value {
        "a" | "one" => Some(1),
        "two" => Some(2),
        "three" => Some(3),
        "four" => Some(4),
        "five" => Some(5),
        "six" => Some(6),
        "seven" => Some(7),
        "eight" => Some(8),
        "nine" => Some(9),
        "ten" => Some(10),
        _ => value.parse().ok(),
    }
}

fn parse_weekday(value: &str) -> Option<Weekday> {
    let weekday = value.strip_prefix("next ")?;
    match weekday {
        "monday" => Some(Weekday::Mon),
        "tuesday" => Some(Weekday::Tue),
        "wednesday" => Some(Weekday::Wed),
        "thursday" => Some(Weekday::Thu),
        "friday" => Some(Weekday::Fri),
        "saturday" => Some(Weekday::Sat),
        "sunday" => Some(Weekday::Sun),
        _ => None,
    }
}

fn parse_month_day(value: &str, year: i32) -> Result<NaiveDate, String> {
    let cleaned = value
        .trim_start_matches("on ")
        .trim_start_matches("the ")
        .replace(',', " ");
    let parts = cleaned.split_whitespace().collect::<Vec<_>>();
    if parts.len() != 2 {
        return Err("ambiguous date".into());
    }
    let (day, month) = if let Some(day) = parse_day(parts[0]) {
        (day, parts[1])
    } else if let Some(day) = parse_day(parts[1]) {
        (day, parts[0])
    } else {
        return Err("ambiguous date".into());
    };
    let month = match month.trim_end_matches('.') {
        "january" | "jan" => 1,
        "february" | "feb" => 2,
        "march" | "mar" => 3,
        "april" | "apr" => 4,
        "may" => 5,
        "june" | "jun" => 6,
        "july" | "jul" => 7,
        "august" | "aug" => 8,
        "september" | "sep" | "sept" => 9,
        "october" | "oct" => 10,
        "november" | "nov" => 11,
        "december" | "dec" => 12,
        _ => return Err("ambiguous date".into()),
    };
    NaiveDate::from_ymd_opt(year, month, day).ok_or_else(|| "invalid date".into())
}

fn parse_day(value: &str) -> Option<u32> {
    let digits = value.trim_end_matches(|character: char| character.is_ascii_alphabetic());
    digits.parse().ok().filter(|day| (1..=31).contains(day))
}

fn parse_time_of_day(value: &str) -> Result<NaiveTime, String> {
    let normalized = value
        .replace(" in the morning", " am")
        .replace(" in morning", " am")
        .replace(" in the afternoon", " pm")
        .replace(" in afternoon", " pm")
        .replace(" in the evening", " pm")
        .replace(" in evening", " pm")
        .replace(" in the night", " pm")
        .replace(" in night", " pm");
    let lower = normalized.trim().to_ascii_lowercase();
    let is_pm = lower.contains("pm");
    let is_am = lower.contains("am");
    let time_part = lower
        .replace("am", "")
        .replace("pm", "")
        .trim()
        .to_string();
    let mut parts = time_part.split(':');
    let hour = parts.next().and_then(|part| part.trim().parse::<u32>().ok())
        .ok_or_else(|| "ambiguous time".to_string())?;
    let minute = parts.next().map(|part| part.trim().parse::<u32>())
        .transpose().map_err(|_| "ambiguous time".to_string())?.unwrap_or(0);
    if parts.next().is_some() || (!is_am && !is_pm && !value.contains(':')) {
        return Err("ambiguous time".into());
    }
    let hour = if is_pm && hour < 12 { hour + 12 } else if is_am && hour == 12 { 0 } else { hour };
    NaiveTime::from_hms_opt(hour, minute, 0).ok_or_else(|| "invalid time".into())
}

#[derive(Clone, Debug)]
pub struct SQLiteMemoryStore {
    pub db_path: PathBuf,
}

impl SQLiteMemoryStore {
    pub fn new(db_path: PathBuf) -> Self {
        Self { db_path }
    }

    fn maybe_open(&self) -> SqlResult<Connection> {
        open_connection(&self.db_path)
    }

    fn bill_row_to_model(row: &rusqlite::Row<'_>) -> rusqlite::Result<Bill> {
        Ok(Bill {
            id: row.get("id")?,
            payee: row.get("payee")?,
            amount: row.get("amount")?,
            currency: row.get("currency")?,
            due_date: row.get("due_date")?,
            status: row.get("status")?,
            created_at: row.get("created_at")?,
            paid_at: row.get("paid_at")?,
            source: row.get("source")?,
            simulated_receipt_id: row.get("simulated_receipt_id")?,
        })
    }

    pub fn list_bills(&self, filter: &str, limit: usize) -> SqlResult<Vec<Bill>> {
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        let due_soon = (Local::now().date_naive() + Duration::days(7)).format("%Y-%m-%d").to_string();
        let conn = self.maybe_open()?;
        let sql = match filter {
            "all" => "SELECT * FROM bills ORDER BY due_date ASC, created_at DESC LIMIT ?1",
            "due_soon" => "SELECT * FROM bills WHERE status = 'due' AND due_date >= ?1 AND due_date <= ?2 ORDER BY due_date ASC LIMIT ?3",
            "overdue" => "SELECT * FROM bills WHERE status = 'due' AND due_date < ?1 ORDER BY due_date ASC LIMIT ?2",
            _ => return Err(rusqlite::Error::InvalidParameterName("invalid bill filter".into())),
        };
        let limit = limit.clamp(1, 10) as i64;
        let mut statement = conn.prepare(sql)?;
        let rows = match filter {
            "all" => statement.query_map([limit], Self::bill_row_to_model)?,
            "due_soon" => statement.query_map(params![today, due_soon, limit], Self::bill_row_to_model)?,
            "overdue" => statement.query_map(params![today, limit], Self::bill_row_to_model)?,
            _ => unreachable!(),
        };
        rows.collect()
    }

    pub fn bill_by_id(&self, id: &str) -> SqlResult<Option<Bill>> {
        let conn = self.maybe_open()?;
        conn.query_row("SELECT * FROM bills WHERE id = ?", [id], Self::bill_row_to_model).optional()
    }

    pub fn add_bill(&self, payee: &str, amount: i64, due_date: &str, source: &str) -> SqlResult<String> {
        let payee = payee.trim();
        if payee.is_empty() || payee.chars().count() > 120 {
            return Err(rusqlite::Error::InvalidParameterName("invalid bill payee".into()));
        }
        if !(1..=100_000).contains(&amount) {
            return Err(rusqlite::Error::InvalidParameterName("bill amount must be between 1 and 100000".into()));
        }
        let due = NaiveDate::parse_from_str(due_date.trim(), "%Y-%m-%d")
            .map_err(|_| rusqlite::Error::InvalidParameterName("invalid bill due date".into()))?;
        if !matches!(source, "sample" | "user" | "email") {
            return Err(rusqlite::Error::InvalidParameterName("invalid bill source".into()));
        }
        let id = format!("bill-{}", uuid::Uuid::new_v4());
        let conn = self.maybe_open()?;
        conn.execute(
            "INSERT INTO bills (id, payee, amount, currency, due_date, status, created_at, source)
             VALUES (?1, ?2, ?3, 'INR', ?4, 'due', ?5, ?6)",
            params![id, payee, amount, due.format("%Y-%m-%d").to_string(), timestamp_now(), source],
        )?;
        sync_bill_due_reminders(&conn)?;
        Ok(id)
    }

    pub fn reset_sample_bills(&self) -> SqlResult<()> {
        let mut conn = self.maybe_open()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE reminders SET status = 'cancelled'
             WHERE id IN (SELECT mapping.reminder_id FROM bill_due_reminders mapping
                          JOIN bills ON bills.id = mapping.bill_id WHERE bills.source = 'sample')
               AND status IN ('pending', 'delivered', 'snoozed')",
            [],
        )?;
        tx.execute(
            "DELETE FROM bill_approval_attempts WHERE bill_id IN (SELECT id FROM bills WHERE source = 'sample')",
            [],
        )?;
        tx.execute(
            "DELETE FROM bill_due_reminders WHERE bill_id IN (SELECT id FROM bills WHERE source = 'sample')",
            [],
        )?;
        tx.execute("DELETE FROM bills WHERE source = 'sample'", [])?;
        restore_sample_bills(&tx)?;
        tx.commit()
    }

    pub fn daily_bill_usage(&self) -> SqlResult<i64> {
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        let conn = self.maybe_open()?;
        conn.query_row(
            "SELECT COALESCE(SUM(amount), 0) FROM bills WHERE status = 'paid' AND substr(paid_at, 1, 10) = ?",
            [today],
            |row| row.get(0),
        )
    }

    pub fn begin_bill_approval(&self, id: &str) -> Result<i64, String> {
        let mut conn = self.maybe_open().map_err(|_| "Bills are unavailable.".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "Bills are unavailable.".to_string())?;
        let bill = tx.query_row("SELECT amount, status FROM bills WHERE id = ?", [id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        }).optional().map_err(|_| "Bills are unavailable.".to_string())?
            .ok_or_else(|| "I couldn't find that bill.".to_string())?;
        if bill.1 != "due" {
            return Err("That bill is not due and cannot be paid.".into());
        }
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        let used: i64 = tx.query_row(
            "SELECT COALESCE(SUM(amount), 0) FROM bills WHERE status = 'paid' AND substr(paid_at, 1, 10) = ?",
            [&today],
            |row| row.get(0),
        ).map_err(|_| "Bills are unavailable.".to_string())?;
        if used.saturating_add(bill.0) > 5000 {
            return Err("The simulated daily limit has been reached.".into());
        }
        let now = Local::now();
        let now_text = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        let previous = tx.query_row(
            "SELECT last_approval_at FROM bill_approval_attempts WHERE bill_id = ?",
            [id],
            |row| row.get::<_, String>(0),
        ).optional().map_err(|_| "Bills are unavailable.".to_string())?;
        if let Some(previous) = previous {
            let previous = DateTime::parse_from_rfc3339(&previous)
                .map_err(|_| "Bills are unavailable.".to_string())?;
            if now.timestamp() - previous.timestamp() < 30 {
                return Err("Please wait before requesting approval for this bill again.".into());
            }
        }
        tx.execute(
            "INSERT INTO bill_approval_attempts (bill_id, last_approval_at) VALUES (?1, ?2)
             ON CONFLICT(bill_id) DO UPDATE SET last_approval_at = excluded.last_approval_at",
            params![id, now_text],
        ).map_err(|_| "Bills are unavailable.".to_string())?;
        tx.commit().map_err(|_| "Bills are unavailable.".to_string())?;
        Ok(used)
    }

    pub fn record_simulated_payment(&self, id: &str) -> Result<String, String> {
        let mut conn = self.maybe_open().map_err(|_| "Bills are unavailable.".to_string())?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "Bills are unavailable.".to_string())?;
        let amount = tx.query_row(
            "SELECT amount FROM bills WHERE id = ? AND status = 'due'",
            [id],
            |row| row.get::<_, i64>(0),
        ).optional().map_err(|_| "Bills are unavailable.".to_string())?
            .ok_or_else(|| "That bill is not due and cannot be paid.".to_string())?;
        let approval_at = tx.query_row(
            "SELECT last_approval_at FROM bill_approval_attempts WHERE bill_id = ?",
            [id],
            |row| row.get::<_, String>(0),
        ).optional().map_err(|_| "Bills are unavailable.".to_string())?
            .ok_or_else(|| "Payment approval is required.".to_string())?;
        let approval_at = DateTime::parse_from_rfc3339(&approval_at)
            .map_err(|_| "Bills are unavailable.".to_string())?;
        let now_local = Local::now();
        if now_local.timestamp() < approval_at.timestamp()
            || now_local.timestamp() - approval_at.timestamp() > 60
        {
            return Err("Payment approval expired; ask again.".into());
        }
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        let used: i64 = tx.query_row(
            "SELECT COALESCE(SUM(amount), 0) FROM bills WHERE status = 'paid' AND substr(paid_at, 1, 10) = ?",
            [&today],
            |row| row.get(0),
        ).map_err(|_| "Bills are unavailable.".to_string())?;
        if used.saturating_add(amount) > 5000 {
            return Err("The simulated daily limit has been reached.".into());
        }
        let now = timestamp_now();
        let receipt_id = format!("SIM-{}", &uuid::Uuid::new_v4().simple().to_string()[..6].to_ascii_uppercase());
        let changed = tx.execute(
            "UPDATE bills SET status = 'paid', paid_at = ?1, simulated_receipt_id = ?2 WHERE id = ?3 AND status = 'due'",
            params![now, receipt_id, id],
        ).map_err(|_| "Bills are unavailable.".to_string())?;
        if changed != 1 {
            return Err("That bill is not due and cannot be paid.".into());
        }
        cancel_bill_due_reminder(&tx, id).map_err(|_| "Bills are unavailable.".to_string())?;
        tx.commit().map_err(|_| "Bills are unavailable.".to_string())?;
        Ok(receipt_id)
    }

    pub fn cancel_bill(&self, id: &str) -> SqlResult<bool> {
        let mut conn = self.maybe_open()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changed = tx.execute("UPDATE bills SET status = 'cancelled' WHERE id = ? AND status = 'due'", [id])?;
        if changed == 1 {
            cancel_bill_due_reminder(&tx, id)?;
        }
        tx.commit()?;
        Ok(changed == 1)
    }

    fn fact_row_to_model(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryFact> {
        Ok(MemoryFact {
            id: row.get("id")?,
            text: row.get("text")?,
            category: row.get("category")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
            pinned: row.get::<_, i64>("pinned")? != 0,
            source_conversation_id: row.get("source_conversation_id")?,
            source: row.get("source")?,
            status: row.get("status")?,
        })
    }

    fn reminder_row_to_model(row: &rusqlite::Row<'_>) -> rusqlite::Result<Reminder> {
        Ok(Reminder {
            id: row.get("id")?,
            text: row.get("text")?,
            created_at: row.get("created_at")?,
            due_at: row.get("due_at")?,
            status: row.get("status")?,
            delivered_at: row.get("delivered_at")?,
            repeat: row.get("repeat")?,
        })
    }

    fn conversation_row_to_model(row: &rusqlite::Row<'_>) -> rusqlite::Result<ConversationSummary> {
        Ok(ConversationSummary {
            id: row.get("id")?,
            started_at: row.get("started_at")?,
            ended_at: row.get("ended_at")?,
            summary: row.get("summary")?,
        })
    }
}

impl MemoryStore for SQLiteMemoryStore {
    fn add_fact(&self, text: &str, category: &str, conversation_id: Option<&str>) -> SqlResult<String> {
        let clean = text.trim();
        if clean.is_empty() {
            return Err(rusqlite::Error::InvalidParameterName("empty-memory".to_string()));
        }
        if clean.chars().count() > 500 {
            return Err(rusqlite::Error::InvalidParameterName("invalid-memory-length".to_string()));
        }
        if fact_is_sensitive(clean) {
            return Err(rusqlite::Error::InvalidParameterName("sensitive-memory".to_string()));
        }
        if !matches!(category, "preference" | "person" | "habit" | "fact") {
            return Err(rusqlite::Error::InvalidParameterName("invalid-memory-category".to_string()));
        }
        let mut conn = self.maybe_open()?;
        if let Some(existing) = self.find_similar_fact(clean)? {
            conn.execute(
                "UPDATE facts SET updated_at = ?, category = ?, source = 'explicit', status = 'active', source_conversation_id = COALESCE(?, source_conversation_id) WHERE id = ?",
                params![timestamp_now(), category, conversation_id, existing.id],
            )?;
            return Ok(existing.id);
        }
        let id = format!("fact-{}", uuid::Uuid::new_v4());
        let now = timestamp_now();
        conn.execute(
            "INSERT INTO facts (id, text, category, created_at, updated_at, pinned, source_conversation_id, source, status) VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, 'explicit', 'active')",
            params![id, clean, category, now, now, conversation_id],
        )?;
        conn.execute(
            "INSERT INTO facts_fts (fact_id, text, category) VALUES (?1, ?2, ?3)",
            params![id, clean, category],
        )?;
        Ok(id)
    }

    fn find_similar_fact(&self, text: &str) -> SqlResult<Option<MemoryFact>> {
        let conn = self.maybe_open()?;
        let query = normalize_memory_text(text);
        let mut stmt = conn.prepare("SELECT id, text, category, created_at, updated_at, pinned, source_conversation_id, source, status FROM facts WHERE status = 'active' ORDER BY created_at DESC")?;
        let rows = stmt.query_map([], Self::fact_row_to_model)?;
        for row in rows {
            let fact = row?;
            let candidate = normalize_memory_text(&fact.text);
            if similarity_tokens(&candidate, &query) {
                return Ok(Some(fact));
            }
        }
        Ok(None)
    }

    fn list_facts(&self, limit: usize) -> SqlResult<Vec<MemoryFact>> {
        let conn = self.maybe_open()?;
        let mut stmt = conn.prepare("SELECT id, text, category, created_at, updated_at, pinned, source_conversation_id, source, status FROM facts WHERE status = 'active' ORDER BY pinned DESC, updated_at DESC LIMIT ?")?;
        let rows = stmt.query_map([limit as i64], Self::fact_row_to_model)?;
        rows.collect::<SqlResult<Vec<_>>>()
    }

    fn search_facts(&self, query: &str, limit: usize) -> SqlResult<Vec<MemoryFact>> {
        let facts = self.list_facts(500)?;
        let retriever = KeywordMemoryRetriever;
        Ok(retriever.retrieve(&facts, query, limit))
    }

    fn toggle_pin(&self, id: &str, pinned: bool) -> SqlResult<()> {
        let conn = self.maybe_open()?;
        conn.execute("UPDATE facts SET pinned = ?, updated_at = ? WHERE id = ?", params![if pinned { 1 } else { 0 }, timestamp_now(), id])?;
        Ok(())
    }

    fn delete_fact(&self, id: &str) -> SqlResult<()> {
        let conn = self.maybe_open()?;
        conn.execute("UPDATE facts SET status = 'deleted', updated_at = ? WHERE id = ?", params![timestamp_now(), id])?;
        conn.execute("DELETE FROM facts_fts WHERE fact_id = ?", [id])?;
        Ok(())
    }

    fn delete_matching_fact(&self, text: &str) -> SqlResult<bool> {
        let facts = self.matching_facts(text)?;
        if let Some(fact) = facts.first() {
            self.delete_fact(&fact.id)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn matching_facts(&self, text: &str) -> SqlResult<Vec<MemoryFact>> {
        if let Some(fact) = self.list_facts(500)?.into_iter().find(|fact| fact.id == text.trim()) {
            return Ok(vec![fact]);
        }
        let target = forget_target(text);
        if target.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self.list_facts(500)?.into_iter().filter(|fact| {
            let normalized = normalize_memory_text(&fact.text);
            similarity_tokens(&normalized, &target)
                || normalized.contains(&target)
                || target.contains(&normalized)
        }).collect())
    }

    fn add_reminder(&self, text: &str, due_at: &str) -> SqlResult<String> {
        let clean = text.trim();
        if clean.is_empty() {
            return Err(rusqlite::Error::InvalidParameterName("empty-memory".to_string()));
        }
        if clean.chars().count() > 500 {
            return Err(rusqlite::Error::InvalidParameterName("invalid-memory-length".to_string()));
        }
        if fact_is_sensitive(clean) {
            return Err(rusqlite::Error::InvalidParameterName("sensitive-memory".to_string()));
        }
        let due = DateTime::parse_from_rfc3339(due_at)
            .map_err(|error| rusqlite::Error::InvalidParameterName(format!("invalid reminder date: {error}")))?;
        let id = format!("reminder-{}", uuid::Uuid::new_v4());
        let conn = self.maybe_open()?;
        conn.execute(
            "INSERT INTO reminders (id, text, created_at, due_at, status, repeat) VALUES (?1, ?2, ?3, ?4, 'pending', 'none')",
            params![id, clean, timestamp_now(), due.with_timezone(&Local).to_rfc3339_opts(chrono::SecondsFormat::Secs, false)],
        )?;
        Ok(id)
    }

    fn list_reminders(&self, range: &str) -> SqlResult<Vec<Reminder>> {
        let conn = self.maybe_open()?;
        let mut statement = conn.prepare(
            "SELECT id, text, created_at, due_at, status, delivered_at, repeat
             FROM reminders
             WHERE status IN ('pending', 'delivered', 'snoozed')
             ORDER BY due_at ASC LIMIT 100",
        )?;
        let rows = statement.query_map([], Self::reminder_row_to_model)?;
        let mut all = rows.collect::<SqlResult<Vec<_>>>()?;
        all.sort_by_key(|reminder| DateTime::parse_from_rfc3339(&reminder.due_at)
            .map(|date| date.timestamp())
            .unwrap_or_default());
        let now = Local::now();
        Ok(all.into_iter().filter(|reminder| reminder_in_range(reminder, range, now)).collect())
    }

    fn reminder_by_id(&self, id: &str) -> SqlResult<Option<Reminder>> {
        let conn = self.maybe_open()?;
        conn.query_row(
            "SELECT id, text, created_at, due_at, status, delivered_at, repeat FROM reminders WHERE id = ?",
            [id],
            Self::reminder_row_to_model,
        ).optional()
    }

    fn claim_due_reminders(&self, now: &str) -> SqlResult<Vec<Reminder>> {
        let now_dt = DateTime::parse_from_rfc3339(now)
            .map_err(|error| rusqlite::Error::InvalidParameterName(format!("invalid current time: {error}")))?;
        let now_local = now_dt.with_timezone(&Local).to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        let mut conn = self.maybe_open()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut statement = tx.prepare("SELECT id, due_at FROM reminders WHERE status IN ('pending', 'snoozed')")?;
        let candidates = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
            .collect::<SqlResult<Vec<_>>>()?;
        drop(statement);
        let mut due = Vec::new();
        let mut due_ids = candidates.into_iter().filter_map(|(id, due_at)| {
            DateTime::parse_from_rfc3339(&due_at).ok()
                .filter(|due| due.timestamp() <= now_dt.timestamp())
                .map(|_| id)
        }).collect::<Vec<_>>();
        due_ids.sort();
        for id in due_ids {
            tx.execute(
                "UPDATE reminders SET status = 'delivered', delivered_at = ? WHERE id = ? AND status IN ('pending', 'snoozed')",
                params![now_local, id],
            )?;
            if let Some(reminder) = tx.query_row(
                "SELECT id, text, created_at, due_at, status, delivered_at, repeat FROM reminders WHERE id = ?",
                [&id],
                Self::reminder_row_to_model,
            ).optional()? {
                due.push(reminder);
            }
        }
        tx.commit()?;
        Ok(due)
    }

    fn complete_reminder(&self, id: &str) -> SqlResult<()> {
        let conn = self.maybe_open()?;
        conn.execute("UPDATE reminders SET status = 'done' WHERE id = ? AND status != 'cancelled'", [id])?;
        Ok(())
    }

    fn snooze_reminder(&self, id: &str, due_at: &str) -> SqlResult<()> {
        let due = DateTime::parse_from_rfc3339(due_at)
            .map_err(|error| rusqlite::Error::InvalidParameterName(format!("invalid reminder date: {error}")))?;
        let conn = self.maybe_open()?;
        conn.execute(
            "UPDATE reminders SET due_at = ?, status = 'snoozed', delivered_at = NULL WHERE id = ? AND status IN ('pending', 'delivered', 'snoozed')",
            params![due.with_timezone(&Local).to_rfc3339_opts(chrono::SecondsFormat::Secs, false), id],
        )?;
        Ok(())
    }

    fn matching_reminders(&self, text: &str) -> SqlResult<Vec<Reminder>> {
        let target = forget_target(text);
        if target.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self.list_reminders("all")?.into_iter().filter(|reminder| {
            let normalized = normalize_memory_text(&reminder.text);
            similarity_tokens(&normalized, &target)
                || normalized.contains(&target)
                || target.contains(&normalized)
                || reminder.id == text.trim()
        }).collect())
    }

    fn cancel_reminder(&self, id: &str) -> SqlResult<()> {
        let conn = self.maybe_open()?;
        conn.execute("UPDATE reminders SET status = 'cancelled' WHERE id = ? AND status IN ('pending', 'delivered', 'snoozed')", [id])?;
        Ok(())
    }

    fn forget_everything(&self) -> SqlResult<()> {
        let conn = self.maybe_open()?;
        conn.execute("DELETE FROM facts", [])?;
        conn.execute("DELETE FROM reminders", [])?;
        conn.execute("DELETE FROM conversations", [])?;
        conn.execute("DELETE FROM turns", [])?;
        conn.execute("DELETE FROM facts_fts", [])?;
        conn.execute("DELETE FROM conversations_fts", [])?;
        Ok(())
    }

    fn save_conversation_summary(&self, summary: &str) -> SqlResult<String> {
        let text = summary.trim();
        if text.is_empty() || fact_is_sensitive(text) {
            return Err(rusqlite::Error::InvalidParameterName("empty summary".to_string()));
        }
        let id = format!("conv-{}", uuid::Uuid::new_v4());
        let ts = timestamp_now();
        let conn = self.maybe_open()?;
        conn.execute(
            "INSERT INTO conversations (id, started_at, ended_at, summary) VALUES (?1, ?2, ?3, ?4)",
            params![id, ts, ts, text],
        )?;
        conn.execute(
            "INSERT INTO conversations_fts (conversation_id, summary) VALUES (?1, ?2)",
            params![id, text],
        )?;
        Ok(id)
    }

    fn recent_conversations(&self, limit: usize) -> SqlResult<Vec<ConversationSummary>> {
        let conn = self.maybe_open()?;
        let mut stmt = conn.prepare("SELECT id, started_at, ended_at, summary FROM conversations ORDER BY ended_at DESC LIMIT ?")?;
        let rows = stmt.query_map([limit as i64], Self::conversation_row_to_model)?;
        rows.collect::<SqlResult<Vec<_>>>()
    }

    fn top_retrieval(&self, query: &str, limit: usize) -> SqlResult<Vec<MemoryFact>> {
        let facts = self.list_facts(500)?;
        let retriever = KeywordMemoryRetriever;
        let mut results = retriever.retrieve(&facts, query, limit);
        for fact in facts.into_iter().filter(|fact| fact.pinned) {
            if !results.iter().any(|result| result.id == fact.id) {
                results.insert(0, fact);
                results.truncate(limit);
            }
        }
        Ok(results)
    }

    fn export_json(&self) -> SqlResult<String> {
        let facts = self.list_facts(500)?;
        let reminders = self.list_reminders("all")?;
        let conversations = self.recent_conversations(500)?;
        let payload = serde_json::json!({ "facts": facts, "reminders": reminders, "conversations": conversations });
        serde_json::to_string_pretty(&payload)
            .map_err(|error| rusqlite::Error::InvalidParameterName(format!("memory export: {error}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dedupe_is_case_insensitive() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-memory-test-{}.db", uuid::Uuid::new_v4())));
        let first = db.add_fact("I like hiking", "preference", None).unwrap();
        let second = db.add_fact("I love hiking", "preference", None).unwrap();
        assert_eq!(first, second);
        let fact = db.list_facts(10).unwrap().pop().unwrap();
        assert_eq!(fact.source, "explicit");
        assert_eq!(fact.status, "active");
    }

    #[test]
    fn test_sensitive_filter_rejects_secrets() {
        assert!(fact_is_sensitive("My password is hunter2"));
        assert!(fact_is_sensitive("My credit card is 4111 1111 1111 1111"));
        assert!(fact_is_sensitive("The OTP is 123456"));
        assert!(fact_is_sensitive("My Aadhaar number is 123456789012"));
        assert!(fact_is_sensitive("PAN ABCDE1234F"));
        assert!(fact_is_sensitive("123456"));
        assert!(fact_is_sensitive("My health issue is diabetes"));
        assert!(!fact_is_sensitive("I like coffee in the morning"));
    }

    #[test]
    fn test_forget_voice_matching() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-memory-test-{}.db", uuid::Uuid::new_v4())));
        db.add_fact("I live in Berlin", "fact", None).unwrap();
        assert!(db.delete_matching_fact("forget about Berlin").unwrap());
        assert!(db.list_facts(10).unwrap().is_empty());
    }

    #[test]
    fn test_retrieval_size_caps() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-memory-test-{}.db", uuid::Uuid::new_v4())));
        for i in 0..20 {
            db.add_fact(&format!("Fact {} about my preferences and hobbies", i), "fact", None).unwrap();
        }
        let result = db.top_retrieval("preferences", 5).unwrap();
        assert!(result.len() <= 5);
        let total_chars = result.iter().map(|fact| fact.text.len()).sum::<usize>();
        assert!(total_chars <= 4000);
    }

    #[test]
    fn reminder_dates_parse_natural_language_and_reject_past_or_ambiguous_dates() {
        let now = Local.with_ymd_and_hms(2026, 12, 2, 8, 0, 0).single().unwrap();
        let dec_tenth = parse_reminder_datetime("10th December", now).unwrap();
        assert_eq!(dec_tenth.date_naive(), NaiveDate::from_ymd_opt(2026, 12, 10).unwrap());
        assert_eq!(dec_tenth.time(), NaiveTime::from_hms_opt(9, 0, 0).unwrap());
        assert_eq!(
            parse_reminder_datetime("tomorrow", now).unwrap().date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 3).unwrap()
        );
        assert_eq!(
            parse_reminder_datetime("next Friday", now).unwrap().date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 4).unwrap()
        );
        assert_eq!(parse_reminder_datetime("1st December", now), Err("past date".into()));
        assert_eq!(parse_reminder_datetime("the 10th", now), Err("ambiguous date".into()));
    }

    #[test]
    fn overdue_reminder_is_delivered_once_after_restart() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-memory-test-{}.db", uuid::Uuid::new_v4())));
        let due = (Local::now() - Duration::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        db.add_reminder("Check the Chennai trip", &due).unwrap();
        let now = Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        let delivered = db.claim_due_reminders(&now).unwrap();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].status, "delivered");
        assert!(delivered[0].delivered_at.is_some());
        assert!(db.claim_due_reminders(&now).unwrap().is_empty());
    }

    #[test]
    fn snoozing_moves_reminder_back_to_schedulable_state() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-memory-test-{}.db", uuid::Uuid::new_v4())));
        let now = Local::now();
        let due = (now + Duration::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        let id = db.add_reminder("Call the dentist", &due).unwrap();
        let snoozed_until = (now + Duration::hours(2)).to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        db.snooze_reminder(&id, &snoozed_until).unwrap();
        let reminder = db.reminder_by_id(&id).unwrap().unwrap();
        assert_eq!(reminder.status, "snoozed");
        assert_eq!(DateTime::parse_from_rfc3339(&reminder.due_at).unwrap().timestamp(),
            DateTime::parse_from_rfc3339(&snoozed_until).unwrap().timestamp());
    }

    #[test]
    fn secret_filter_blocks_persistence_and_deletion_removes_active_fact() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-memory-test-{}.db", uuid::Uuid::new_v4())));
        assert!(db.add_fact("My OTP is 123456", "fact", None).is_err());
        let id = db.add_fact("I prefer quiet cafes", "preference", None).unwrap();
        db.delete_fact(&id).unwrap();
        assert!(db.list_facts(10).unwrap().is_empty());
    }

    #[test]
    fn memory_activity_event_contains_metadata_only() {
        let event = memory_activity_event("remember", "2026-12-02T12:00:00+05:30", "completed");
        assert_eq!(event["action"], "remember");
        assert_eq!(event["result"], "completed");
        assert!(event.get("text").is_none());
        assert!(event.get("reminder").is_none());
    }

    #[test]
    fn delete_all_physically_removes_saved_memory_and_user_reminders() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-memory-test-{}.db", uuid::Uuid::new_v4())));
        db.add_fact("I like quiet parks", "preference", None).unwrap();
        let due = (Local::now() + Duration::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        db.add_reminder("Visit the park", &due).unwrap();
        db.forget_everything().unwrap();
        assert!(db.list_facts(10).unwrap().is_empty());
        assert!(db.list_reminders("all").unwrap().iter().all(|reminder| !reminder.text.contains("Visit the park")));
        assert!(db.recent_conversations(10).unwrap().is_empty());
    }

    #[test]
    fn due_bill_reminder_is_scheduled_one_day_before_and_removed_when_paid() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-bills-{}.db", uuid::Uuid::new_v4())));
        let bill = db.list_bills("all", 10).unwrap().into_iter()
            .find(|bill| bill.payee == "Electricity").unwrap();
        let reminders = db.list_reminders("all").unwrap();
        let reminder = reminders.iter().find(|reminder| reminder.text == "Simulated bill due: Electricity").unwrap();
        let reminder_date = DateTime::parse_from_rfc3339(&reminder.due_at).unwrap().with_timezone(&Local).date_naive();
        let due_date = NaiveDate::parse_from_str(&bill.due_date, "%Y-%m-%d").unwrap();
        assert_eq!(reminder_date, due_date - Duration::days(1));
        db.begin_bill_approval(&bill.id).unwrap();
        db.record_simulated_payment(&bill.id).unwrap();
        let reminders = db.list_reminders("all").unwrap();
        assert!(reminders.iter().all(|reminder| reminder.text != "Simulated bill due: Electricity"));
    }

    #[test]
    fn reminder_announcement_is_once_per_session() {
        begin_reminder_session();
        assert!(mark_reminder_announced("reminder-1"));
        assert!(!mark_reminder_announced("reminder-1"));
        begin_reminder_session();
        assert!(mark_reminder_announced("reminder-1"));
    }

    #[test]
    fn first_bill_read_seeds_four_relative_sample_bills() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-bills-{}.db", uuid::Uuid::new_v4())));
        let bills = db.list_bills("all", 10).unwrap();
        let today = Local::now().date_naive();
        assert_eq!(bills.len(), 4);
        assert_eq!(bills.iter().find(|bill| bill.payee == "Electricity").unwrap().amount, 1800);
        assert_eq!(
            NaiveDate::parse_from_str(&bills.iter().find(|bill| bill.payee == "Electricity").unwrap().due_date, "%Y-%m-%d").unwrap(),
            today + Duration::days(3)
        );
        assert_eq!(bills.iter().find(|bill| bill.payee == "Water").unwrap().amount, 450);
        assert_eq!(bills.iter().find(|bill| bill.payee == "Internet").unwrap().amount, 999);
        assert_eq!(
            NaiveDate::parse_from_str(&bills.iter().find(|bill| bill.payee == "Internet").unwrap().due_date, "%Y-%m-%d").unwrap(),
            today - Duration::days(1)
        );
        assert_eq!(bills.iter().find(|bill| bill.payee == "Phone recharge").unwrap().amount, 299);
        assert!(bills.iter().all(|bill| bill.currency == "INR" && bill.status == "due" && bill.source == "sample"));
    }

    #[test]
    fn bill_amount_cap_rejects_nonpositive_and_over_limit_values() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-bills-{}.db", uuid::Uuid::new_v4())));
        assert!(db.add_bill("Test", 0, "2026-12-10", "user").is_err());
        assert!(db.add_bill("Test", -1, "2026-12-10", "user").is_err());
        assert!(db.add_bill("Test", 100_001, "2026-12-10", "user").is_err());
        assert!(db.add_bill("Test", 100_000, "2026-12-10", "user").is_ok());
    }

    #[test]
    fn bill_payment_requires_approval_and_never_repeats() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-bills-{}.db", uuid::Uuid::new_v4())));
        let bill = db.list_bills("all", 10).unwrap().into_iter().find(|bill| bill.payee == "Water").unwrap();
        assert!(db.record_simulated_payment(&bill.id).is_err());
        db.begin_bill_approval(&bill.id).unwrap();
        let receipt = db.record_simulated_payment(&bill.id).unwrap();
        assert!(receipt.starts_with("SIM-"));
        let paid = db.bill_by_id(&bill.id).unwrap().unwrap();
        assert_eq!(paid.status, "paid");
        assert!(paid.paid_at.is_some());
        assert_eq!(paid.simulated_receipt_id.as_deref(), Some(receipt.as_str()));
        assert!(db.begin_bill_approval(&bill.id).is_err());
        assert!(db.record_simulated_payment(&bill.id).is_err());
    }

    #[test]
    fn bill_approval_cooldown_and_daily_limit_are_enforced() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-bills-{}.db", uuid::Uuid::new_v4())));
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        let first = db.add_bill("First", 3000, &today, "user").unwrap();
        let second = db.add_bill("Second", 2000, &today, "user").unwrap();
        let third = db.add_bill("Third", 1, &today, "user").unwrap();
        let first_used = db.begin_bill_approval(&first).unwrap();
        assert_eq!(first_used, 0);
        assert!(db.begin_bill_approval(&first).unwrap_err().contains("wait"));
        db.record_simulated_payment(&first).unwrap();
        assert_eq!(db.begin_bill_approval(&second).unwrap(), 3000);
        db.record_simulated_payment(&second).unwrap();
        assert_eq!(db.daily_bill_usage().unwrap(), 5000);
        assert!(db.begin_bill_approval(&third).unwrap_err().contains("limit"));
    }

    #[test]
    fn resetting_demo_bills_preserves_user_bills() {
        let db = SQLiteMemoryStore::new(std::env::temp_dir().join(format!("crowkey-bills-{}.db", uuid::Uuid::new_v4())));
        let user_bill = db.add_bill("User bill", 123, "2026-12-20", "user").unwrap();
        let sample_id = db.list_bills("all", 10).unwrap().into_iter().find(|bill| bill.payee == "Electricity").unwrap().id;
        db.begin_bill_approval(&sample_id).unwrap();
        db.record_simulated_payment(&sample_id).unwrap();
        db.reset_sample_bills().unwrap();
        let bills = db.list_bills("all", 10).unwrap();
        assert!(bills.iter().any(|bill| bill.id == user_bill && bill.source == "user"));
        assert!(bills.iter().any(|bill| bill.payee == "Electricity" && bill.status == "due"));
    }

    #[test]
    fn bill_activity_event_contains_only_metadata() {
        let event = bill_activity_event("pay_bill", Some("bill-123"), "2026-12-02T12:00:00+05:30", "completed");
        let serialized = event.to_string();
        assert_eq!(event["action"], "pay_bill");
        assert_eq!(event["bill_id"], "bill-123");
        assert_eq!(event["result"], "completed");
        assert!(!serialized.contains("Electricity"));
        assert!(!serialized.contains("1800"));
        assert!(event.get("payee").is_none());
        assert!(event.get("amount").is_none());
        assert!(event.get("note").is_none());
    }
}
