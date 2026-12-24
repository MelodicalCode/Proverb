use crate::model::{ChatMessage, ModelState};
use futures::StreamExt;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::Emitter;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: usize,
    pub token_count: usize,
    pub compressed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMessage {
    pub role: String,
    pub content: String,
    pub timestamp: String,
}

pub struct SessionState {
    db: Mutex<Connection>,
}

impl SessionState {
    pub fn new() -> Result<Self, String> {
        let dir = dirs::data_dir()
            .ok_or("No data dir")?
            .join("proverb");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let conn = Connection::open(dir.join("sessions.db")).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                compressed INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                timestamp TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id);",
        )
        .map_err(|e| e.to_string())?;
        Ok(Self {
            db: Mutex::new(conn),
        })
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[tauri::command]
pub async fn create_session(state: tauri::State<'_, SessionState>, title: String) -> Result<Session, String> {
    let id = uuid::Uuid::new_v4().to_string();
    let ts = now();
    let db = state.db.lock().unwrap();
    db.execute(
        "INSERT INTO sessions (id, title, created_at, updated_at, compressed) VALUES (?1, ?2, ?3, ?4, 0)",
        rusqlite::params![id, title, ts, ts],
    )
    .map_err(|e| e.to_string())?;
    Ok(Session {
        id,
        title,
        created_at: ts.clone(),
        updated_at: ts,
        message_count: 0,
        token_count: 0,
        compressed: false,
    })
}

#[tauri::command]
pub async fn list_sessions(state: tauri::State<'_, SessionState>) -> Result<Vec<Session>, String> {
    let db = state.db.lock().unwrap();
    let mut stmt = db
        .prepare(
            "SELECT s.id, s.title, s.created_at, s.updated_at, s.compressed,
                    (SELECT COUNT(*) FROM messages m WHERE m.session_id = s.id)
             FROM sessions s ORDER BY s.updated_at DESC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(Session {
                id: row.get(0)?,
                title: row.get(1)?,
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
                message_count: row.get(5)?,
                token_count: 0,
                compressed: row.get::<_, i32>(4)? != 0,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = vec![];
    for r in rows {
        out.push(r.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

#[tauri::command]
pub async fn get_session_messages(
    state: tauri::State<'_, SessionState>,
    session_id: String,
) -> Result<Vec<StoredMessage>, String> {
    let db = state.db.lock().unwrap();
    let mut stmt = db
        .prepare("SELECT role, content, timestamp FROM messages WHERE session_id = ?1 ORDER BY id")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![session_id], |row| {
            Ok(StoredMessage {
                role: row.get(0)?,
                content: row.get(1)?,
                timestamp: row.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = vec![];
    for r in rows {
        out.push(r.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

fn store_message(db: &Connection, session_id: &str, role: &str, content: &str) -> Result<(), String> {
    db.execute(
        "INSERT INTO messages (session_id, role, content, timestamp) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![session_id, role, content, now()],
    )
    .map_err(|e| e.to_string())?;
    db.execute(
        "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
        rusqlite::params![now(), session_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Rough token estimate: ~4 chars per token. Good enough for context management.
fn estimate_tokens(text: &str) -> usize {
    text.len() / 4
}

#[tauri::command]
pub async fn send_message(
    app: tauri::AppHandle,
    state: tauri::State<'_, SessionState>,
    model_state: tauri::State<'_, ModelState>,
    session_id: String,
    content: String,
) -> Result<String, String> {
    // Persist user message
    {
        let db = state.db.lock().unwrap();
        store_message(&db, &session_id, "user", &content)?;
    }

    // Resolve active model
    let config = {
        let active = model_state.active.lock().unwrap();
        active.clone()
    };
    let config = config.ok_or("No active model. Select one first.")?;

    // Build conversation history from DB
    let history = {
        let db = state.db.lock().unwrap();
        let mut stmt = db
            .prepare("SELECT role, content FROM messages WHERE session_id = ?1 ORDER BY id")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params![session_id], |row| {
                Ok(ChatMessage {
                    role: row.get(0)?,
                    content: row.get(1)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = vec![];
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        out
    };

    // Inject a system message with current date/time context
    let now = chrono::Local::now();
    let system_msg = ChatMessage {
        role: "system".to_string(),
        content: format!(
            "You are a helpful AI assistant running in Proverb, a desktop AI agent app. \
             Current date and time: {}. \
             You have tools available: you can be given web page content or search results \
             by the user. When the user shares a URL or asks you to search, use the provided \
             content to answer accurately. Format responses in Markdown.",
            now.format("%A, %B %d, %Y at %I:%M %p %Z")
        ),
    };
    let mut messages_with_system = vec![system_msg];
    messages_with_system.extend(history);

    let client = reqwest::Client::new();
    let url = format!("{}/v1/chat/completions", config.base_url.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": config.model_id,
        "messages": messages_with_system,
        "stream": true,
    });

    let resp = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Request failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("Model error {status}: {text}"));
    }

    // Stream SSE chunks, emit deltas to frontend, accumulate full response
    let mut full_response = String::new();
    let mut stream = resp.bytes_stream();
    let mut buffer = String::new();
    let start = std::time::Instant::now();
    let mut last_stats_emit = std::time::Instant::now();

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Stream error: {e}"))?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));

        // Process complete SSE lines
        while let Some(pos) = buffer.find('\n') {
            let line = buffer[..pos].trim().to_string();
            buffer.drain(..=pos);

            let Some(data) = line.strip_prefix("data: ") else { continue };
            if data == "[DONE]" {
                break;
            }
            let Ok(parsed) = serde_json::from_str::<serde_json::Value>(data) else { continue };
            if let Some(delta) = parsed["choices"][0]["delta"]["content"].as_str() {
                if !delta.is_empty() {
                    full_response.push_str(delta);
                    let _ = app.emit(
                        &format!("chat://delta/{session_id}"),
                        serde_json::json!({ "content": delta }),
                    );
                }
            }
        }

        // Emit live stats (tokens/sec) at most every 250ms
        if last_stats_emit.elapsed().as_millis() >= 250 {
            last_stats_emit = std::time::Instant::now();
            let elapsed = start.elapsed().as_secs_f64().max(0.001);
            let tokens = estimate_tokens(&full_response);
            let _ = app.emit(
                &format!("chat://stats/{session_id}"),
                serde_json::json!({
                    "tokens": tokens,
                    "tokens_per_sec": (tokens as f64 / elapsed),
                    "elapsed_secs": elapsed,
                }),
            );
        }
    }

    // Persist assistant message
    {
        let db = state.db.lock().unwrap();
        store_message(&db, &session_id, "assistant", &full_response)?;
    }
    let elapsed = start.elapsed().as_secs_f64().max(0.001);
    let tokens = estimate_tokens(&full_response);
    let _ = app.emit(
        &format!("chat://done/{session_id}"),
        serde_json::json!({
            "tokens": tokens,
            "tokens_per_sec": (tokens as f64 / elapsed),
            "elapsed_secs": elapsed,
        }),
    );

    Ok(full_response)
}

#[tauri::command]
pub async fn compress_session(
    state: tauri::State<'_, SessionState>,
    session_id: String,
) -> Result<Session, String> {
    // TODO: summarize old messages with the model and replace history
    let db = state.db.lock().unwrap();
    db.execute(
        "UPDATE sessions SET compressed = 1 WHERE id = ?1",
        rusqlite::params![session_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(Session {
        id: session_id,
        title: String::new(),
        created_at: String::new(),
        updated_at: now(),
        message_count: 0,
        token_count: 0,
        compressed: true,
    })
}
