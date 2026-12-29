use crate::model::ChatMessage;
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
    /// Repository this chat targets: { name, path } or null
    pub repo: Option<SessionRepo>,
    /// AI server this chat points at (e.g. "Basalt", "Ollama", "Custom") or null
    pub server: Option<String>,
    /// Flow this chat routes messages through (flow id) or null for direct AI calls
    pub flow: Option<String>,
    /// Tool names this chat has disabled via its toolbar selector
    /// (empty = all tools allowed, subject to global settings)
    pub disabled_tools: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRepo {
    pub name: String,
    pub path: String,
    /// Branch this chat targets (per-tab context)
    pub branch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMessage {
    pub role: String,
    pub content: String,
    pub timestamp: String,
}

pub struct SessionState {
    pub(crate) db: Mutex<Connection>,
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
        // Migration: add repo targeting columns (idempotent)
        for col in ["repo_name TEXT", "repo_path TEXT", "repo_branch TEXT", "open INTEGER NOT NULL DEFAULT 1", "server TEXT", "flow TEXT", "disabled_tools TEXT"] {
            let sql = format!("ALTER TABLE sessions ADD COLUMN {}", col);
            let _ = conn.execute_batch(&sql); // ignore if column already exists
        }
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
        "INSERT INTO sessions (id, title, created_at, updated_at, compressed, open) VALUES (?1, ?2, ?3, ?4, 0, 1)",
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
        repo: None,
        server: None,
        flow: None,
        disabled_tools: Vec::new(),
    })
}

/// Rename a session (chat tab title).
#[tauri::command]
pub async fn rename_session(
    state: tauri::State<'_, SessionState>,
    session_id: String,
    title: String,
) -> Result<(), String> {
    let db = state.db.lock().unwrap();
    db.execute(
        "UPDATE sessions SET title = ?2, updated_at = ?3 WHERE id = ?1",
        rusqlite::params![session_id, title, now()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Set (or clear, with None) the repository a session targets.
#[tauri::command]
pub async fn set_session_repo(
    state: tauri::State<'_, SessionState>,
    session_id: String,
    repo_name: Option<String>,
    repo_path: Option<String>,
    repo_branch: Option<String>,
) -> Result<(), String> {
    let db = state.db.lock().unwrap();
    db.execute(
        "UPDATE sessions SET repo_name = ?2, repo_path = ?3, repo_branch = ?4, updated_at = ?5 WHERE id = ?1",
        rusqlite::params![session_id, repo_name, repo_path, repo_branch, now()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Set (or clear, with None) the AI server a session points at.
#[tauri::command]
pub async fn set_session_server(
    state: tauri::State<'_, SessionState>,
    session_id: String,
    server: Option<String>,
) -> Result<(), String> {
    let db = state.db.lock().unwrap();
    db.execute(
        "UPDATE sessions SET server = ?2 WHERE id = ?1",
        rusqlite::params![session_id, server],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Set (or clear, with None) the flow a session routes messages through.
#[tauri::command]
pub async fn set_session_flow(
    state: tauri::State<'_, SessionState>,
    session_id: String,
    flow_id: Option<String>,
) -> Result<(), String> {
    let db = state.db.lock().unwrap();
    db.execute(
        "UPDATE sessions SET flow = ?2 WHERE id = ?1",
        rusqlite::params![session_id, flow_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Persist the per-chat tool filter (toolbar 🧰 selector) so it survives tab
/// switches and app restarts. An empty list clears it.
#[tauri::command]
pub async fn set_session_disabled_tools(
    state: tauri::State<'_, SessionState>,
    session_id: String,
    disabled: Vec<String>,
) -> Result<(), String> {
    let json = serde_json::to_string(&disabled).map_err(|e| e.to_string())?;
    let db = state.db.lock().unwrap();
    db.execute(
        "UPDATE sessions SET disabled_tools = ?2 WHERE id = ?1",
        rusqlite::params![session_id, json],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Read the flow a session routes messages through (None = direct AI calls).
#[tauri::command]
pub async fn get_session_flow(
    state: tauri::State<'_, SessionState>,
    session_id: String,
) -> Result<Option<String>, String> {
    let db = state.db.lock().unwrap();
    let flow: Option<String> = db
        .query_row(
            "SELECT flow FROM sessions WHERE id = ?1",
            rusqlite::params![session_id],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    Ok(flow)
}

/// Close a session (tab) so it isn't restored on the next launch.
#[tauri::command]
pub async fn close_session(
    state: tauri::State<'_, SessionState>,
    session_id: String,
) -> Result<(), String> {
    {
        let db = state.db.lock().unwrap();
        db.execute(
            "UPDATE sessions SET open = 0 WHERE id = ?1",
            rusqlite::params![session_id],
        )
        .map_err(|e| e.to_string())?;
    }
    // Stop any in-flight run for this session FIRST and let it unwind: a
    // still-running flow would otherwise keep taking screenshots and
    // recreate the directory right after cleanup. stop_chat wakes approval /
    // tool-limit / plan-question pauses so the run can actually reach its
    // cancel check; the wait covers canvas runs too (bounded, best effort).
    crate::flow_runner::stop_chat(session_id.clone()).await.ok();
    crate::flow_runner::stop_all_runs_and_wait(std::time::Duration::from_secs(2)).await;
    // Remove the session's screenshot folder so captures don't outlive the
    // chat that took them.
    crate::tools::screenshot::cleanup_session_screenshots(&session_id);
    Ok(())
}

#[tauri::command]
pub async fn list_sessions(state: tauri::State<'_, SessionState>) -> Result<Vec<Session>, String> {
    let db = state.db.lock().unwrap();
    let mut stmt = db
        .prepare(
            "SELECT s.id, s.title, s.created_at, s.updated_at, s.compressed,
                    (SELECT COUNT(*) FROM messages m WHERE m.session_id = s.id),
                    s.repo_name, s.repo_path, s.repo_branch, s.server, s.flow, s.disabled_tools
             FROM sessions s WHERE s.open = 1 ORDER BY s.updated_at DESC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            let repo_name: Option<String> = row.get(6)?;
            let repo_path: Option<String> = row.get(7)?;
            let repo_branch: Option<String> = row.get(8)?;
            let server: Option<String> = row.get(9)?;
            let flow: Option<String> = row.get(10)?;
            let disabled_tools: Option<String> = row.get(11)?;
            Ok(Session {
                id: row.get(0)?,
                title: row.get(1)?,
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
                message_count: row.get(5)?,
                token_count: 0,
                compressed: row.get::<_, i32>(4)? != 0,
                repo: match (repo_name, repo_path) {
                    (Some(name), Some(path)) => Some(SessionRepo { name, path, branch: repo_branch }),
                    _ => None,
                },
                server,
                flow,
                disabled_tools: disabled_tools
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default(),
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

/// Context-window usage for a session: estimated tokens used vs. the model's
/// window size. Used by the chat's context ring indicator.
#[tauri::command]
pub async fn get_session_context_usage(
    state: tauri::State<'_, SessionState>,
    session_id: String,
    server: Option<String>,
) -> Result<serde_json::Value, String> {
    // Estimated tokens currently stored for this session.
    let used = {
        let db = state.db.lock().unwrap();
        let mut stmt = db
            .prepare("SELECT content FROM messages WHERE session_id = ?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params![session_id], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.filter_map(|r| r.ok())
            .map(|c| estimate_tokens(&c))
            .sum::<usize>()
    };
    // Resolve the model's context window (0 = unknown).
    let target = match server.as_deref().filter(|s| !s.is_empty()) {
        Some(name) => name.to_string(),
        None => crate::server::load_default_server_name().unwrap_or_default(),
    };
    let window = if target.is_empty() {
        0
    } else {
        crate::server::resolve_chat_server(target)
            .await
            .ok()
            .and_then(|r| r["context_window"].as_u64())
            .unwrap_or(0) as usize
    };
    Ok(serde_json::json!({
        "used_tokens": used,
        "context_window": window,
        "fraction": if window > 0 { (used as f64 / window as f64).min(1.0) } else { 0.0 },
    }))
}

/// Delete a persisted message by session + timestamp (used by the chat's
/// delete-prompt button).
#[tauri::command]
pub async fn delete_message(
    state: tauri::State<'_, SessionState>,
    session_id: String,
    timestamp: String,
) -> Result<(), String> {
    let db = state.db.lock().unwrap();
    db.execute(
        "DELETE FROM messages WHERE session_id = ?1 AND timestamp = ?2",
        rusqlite::params![session_id, timestamp],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn store_message(db: &Connection, session_id: &str, role: &str, content: &str) -> Result<(), String> {
    // Dedupe guard: skip if the most recent message in the session is the
    // same role+content. Prevents duplicate rows when a send is dispatched
    // twice (e.g. a double Enter racing past the frontend's async guard).
    {
        let last: Option<(String, String)> = db
            .query_row(
                "SELECT role, content FROM messages WHERE session_id = ?1 ORDER BY id DESC LIMIT 1",
                rusqlite::params![session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();
        if let Some((r, c)) = last {
            if r == role && c == content {
                return Ok(());
            }
        }
    }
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

/// Compact a session's history when it approaches the model's context
/// window. If the estimated tokens exceed 85% of the window, the older half
/// of the conversation is summarized by the model and replaced with a single
/// summary message; the recent half is kept verbatim. The summary is
/// persisted to the DB so it survives restarts. Returns the (possibly
/// compacted) history to send.
async fn maybe_compact_history(
    state: &SessionState,
    session_id: &str,
    history: Vec<ChatMessage>,
    context_window: usize,
) -> Vec<ChatMessage> {
    // No known window size — nothing to compact against.
    if context_window == 0 {
        return history;
    }
    // The fill percentage at which compaction kicks in is user-adjustable.
    let threshold_pct = crate::server::load_settings().context_compact_threshold;
    let total: usize = history.iter().map(|m| estimate_tokens(&m.content)).sum();
    let threshold = (context_window as f64 * (threshold_pct as f64 / 100.0)) as usize;
    if total < threshold {
        return history;
    }
    // Split: keep the most recent messages that fit in ~50% of the window,
    // summarize everything before them.
    let mut keep_from = history.len();
    let mut kept_tokens = 0usize;
    let keep_budget = (context_window as f64 * 0.5) as usize;
    for (i, m) in history.iter().enumerate().rev() {
        let t = estimate_tokens(&m.content);
        if kept_tokens + t > keep_budget && i < history.len() - 1 {
            keep_from = i + 1;
            break;
        }
        kept_tokens += t;
        keep_from = i;
    }
    if keep_from == 0 || keep_from >= history.len() {
        return history;
    }
    let older = &history[..keep_from];
    let recent = &history[keep_from..];

    // Ask the model to summarize the older portion.
    let mut summary_text = String::new();
    {
        let db = state.db.lock().unwrap();
        // Re-resolve the server so the summary uses the same model.
        let _ = &db;
    }
    let target = {
        let db = state.db.lock().unwrap();
        let mut stmt = db
            .prepare("SELECT server FROM sessions WHERE id = ?1")
            .ok();
        match stmt {
            Some(mut s) => s
                .query_row(rusqlite::params![session_id], |row| {
                    row.get::<_, Option<String>>(0)
                })
                .ok()
                .flatten(),
            None => None,
        }
    };
    let target = match target {
        Some(name) => name,
        None => crate::server::load_default_server_name().unwrap_or_default(),
    };
    if target.is_empty() {
        return history;
    }
    if let Ok(resolved) = crate::server::resolve_chat_server(target).await {
        let base_url = resolved["base_url"].as_str().unwrap_or_default();
        let model_id = resolved["model_id"].as_str().unwrap_or_default();
        let api_key = resolved["api_key"].as_str().filter(|s| !s.is_empty());
        let transcript: String = older
            .iter()
            .map(|m| format!("{}: {}", m.role.to_uppercase(), m.content))
            .collect::<Vec<_>>()
            .join("\n\n");
        let body = serde_json::json!({
            "model": model_id,
            "messages": [
                {
                    "role": "system",
                    "content": "Summarize the conversation excerpt below concisely, \
                        preserving key facts, decisions, user preferences, and any \
                        ongoing tasks. The summary will replace these messages in the \
                        conversation context. Output only the summary.",
                },
                {
                    "role": "user",
                    "content": transcript,
                },
            ],
            "stream": false,
        });
        let client = reqwest::Client::new();
        let mut req = client
            .post(crate::server::completions_url(base_url))
            .json(&body);
        if let Some(key) = api_key {
            req = req.header("Authorization", format!("Bearer {key}"));
        }
        if let Ok(resp) = req.send().await {
            if resp.status().is_success() {
                let data: serde_json::Value = resp.json().await.unwrap_or_default();
                summary_text = data["choices"][0]["message"]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
            }
        }
    }
    if summary_text.trim().is_empty() {
        // Summarization failed — fall back to dropping the older messages
        // with a placeholder so the context still fits.
        summary_text = "[Earlier conversation was dropped to fit the context window.]".to_string();
    }

    // Persist the summary as a message so it survives restarts, then rebuild
    // the history: summary + recent messages.
    {
        let db = state.db.lock().unwrap();
        let summary_content = format!("[Conversation summary]\n{summary_text}");
        // Remove the older messages that were summarized.
        let _ = db.execute(
            "DELETE FROM messages WHERE session_id = ?1 AND id IN (
                SELECT id FROM messages WHERE session_id = ?1 ORDER BY id LIMIT ?2
            )",
            rusqlite::params![session_id, keep_from as i64],
        );
        let _ = store_message(&db, session_id, "system", &summary_content);
    }
    let mut compacted = vec![ChatMessage {
        role: "system".to_string(),
        content: format!("[Conversation summary]\n{summary_text}"),
    }];
    compacted.extend(recent.iter().cloned());
    compacted
}

/// Rough token estimate: ~4 chars per token. Good enough for context management.
fn estimate_tokens(text: &str) -> usize {
    text.len() / 4
}

#[tauri::command]
pub async fn send_message(
    app: tauri::AppHandle,
    state: tauri::State<'_, SessionState>,
    session_id: String,
    content: String,
    server: Option<String>,
    flow_id: Option<String>,
    tool_permission: Option<String>,
) -> Result<String, String> {
    // Tool permission mode from the chat's toolbar toggle: "manual" asks the
    // user to approve every tool call; anything else allows all.
    let manual_permissions = tool_permission.as_deref() == Some("manual");
    // Flow mode: route the message through the flow execution engine instead
    // of a direct AI call. The flow runner streams on chat:// channels and
    // persists the final response itself.
    if let Some(flow_id) = flow_id.filter(|f| !f.is_empty()) {
        return crate::flow_runner::run_flow_for_chat(app, state, session_id, content, server, flow_id, manual_permissions).await;
    }

    // Resolve the target server BEFORE persisting the user message: a per-chat
    // server override wins, otherwise the persisted default server (Settings
    // modal). There is no global fallback — the settings default is the single
    // source of truth for chat routing.
    let target = match server.as_deref() {
        Some(name) => name.to_string(),
        None => crate::server::load_default_server_name()
            .ok_or("No default AI server selected — choose one in Settings")?,
    };

    // Backend safety net: the frontend gates availability before sending, but
    // verify here too so a stale UI can't fire a request at a dead server.
    crate::server::check_server_available(target.clone()).await?;

    let resolved = match crate::server::resolve_chat_server(target.clone()).await {
        Ok(r) => r,
        Err(e) => {
            // Misconfigured server (no model set, etc.) — surface a clear message
            // instead of a raw error.
            return Err(format!("Cannot send via {target}: {e}"));
        }
    };
    // Custom endpoints are OpenAI-compatible and can report real token usage;
    // internal servers (Basalt/Ollama) don't, so their counts stay estimated.
    let is_custom_server = resolved["is_custom"].as_bool().unwrap_or(false);
    let config = crate::model::ModelConfig {
        base_url: resolved["base_url"].as_str().unwrap_or_default().to_string(),
        model_id: resolved["model_id"].as_str().unwrap_or_default().to_string(),
        context_window: resolved["context_window"].as_u64().unwrap_or(0) as usize,
        api_key: resolved["api_key"].as_str().map(|s| s.to_string()),
    };

    // Register a cancellation flag so the Stop button can abort this stream.
    let cancel = crate::flow_runner::set_chat_cancel_flag(&session_id);

    // Persist user message
    {
        let db = state.db.lock().unwrap();
        store_message(&db, &session_id, "user", &content)?;
    }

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

    // Context-window management: when the conversation exceeds ~85% of the
    // model's context window, compact the older half into a summary message
    // and keep only the recent messages. The summary is persisted as a
    // regular message so it survives restarts.
    let history = maybe_compact_history(&state, &session_id, history, config.context_window).await;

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
    let url = crate::server::completions_url(&config.base_url);
    let mut body = serde_json::json!({
        "model": config.model_id,
        "messages": messages_with_system,
        "stream": true,
    });
    if is_custom_server {
        // OpenRouter-style endpoints: request real usage counts on the final
        // stream chunk. Servers that don't understand the field ignore it.
        body["stream_options"] = serde_json::json!({ "include_usage": true });
    }

    let mut req = client.post(&url).json(&body);
    if let Some(key) = config.api_key.as_deref().filter(|k| !k.is_empty()) {
        req = req.header("Authorization", format!("Bearer {key}"));
    }
    let resp = req.send().await.map_err(|e| {
        if e.is_connect() {
            format!("{target} is not running — start it from the Servers panel")
        } else if e.is_timeout() {
            format!("We tried to contact {target} and it didn't respond (timed out)")
        } else {
            format!("Request to {target} failed: {e}")
        }
    })?;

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
    // Real token usage from the server, when it reports it (custom endpoints
    // with stream_options.include_usage). None = fall back to estimation.
    let mut reported_usage: Option<(u64, u64)> = None;

    while let Some(chunk) = stream.next().await {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            crate::flow_runner::clear_chat_cancel_flag(&session_id);
            let _ = app.emit(
                &format!("chat://done/{session_id}"),
                serde_json::json!({ "tokens": 0, "tokens_per_sec": 0.0, "elapsed_secs": 0.0 }),
            );
            return Ok(full_response);
        }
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
            // Usage frame: final chunk with empty choices carrying token counts.
            if let Some(usage) = parsed.get("usage").filter(|u| !u.is_null()) {
                if let (Some(p), Some(c)) = (
                    usage["prompt_tokens"].as_u64(),
                    usage["completion_tokens"].as_u64(),
                ) {
                    reported_usage = Some((p, c));
                }
            }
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

        // Live stats: prefer server-reported usage when it arrives mid-stream,
        // otherwise estimate from the streamed text.
        if last_stats_emit.elapsed().as_millis() >= 250 {
            last_stats_emit = std::time::Instant::now();
            let elapsed = start.elapsed().as_secs_f64().max(0.001);
            let (tokens, estimated) = match reported_usage {
                Some((_, completion)) => (completion, false),
                None => (estimate_tokens(&full_response) as u64, true),
            };
            let _ = app.emit(
                &format!("chat://stats/{session_id}"),
                serde_json::json!({
                    "tokens": tokens,
                    "tokens_per_sec": (tokens as f64 / elapsed),
                    "elapsed_secs": elapsed,
                    "estimated": estimated,
                }),
            );
        }

    }

    crate::flow_runner::clear_chat_cancel_flag(&session_id);

    // Persist assistant message
    {
        let db = state.db.lock().unwrap();
        store_message(&db, &session_id, "assistant", &full_response)?;
    }
    let elapsed = start.elapsed().as_secs_f64().max(0.001);
    // Prefer the server's real usage counts; estimate only when unavailable.
    let (tokens, estimated) = match reported_usage {
        Some((_, completion)) => (completion as usize, false),
        None => (estimate_tokens(&full_response), true),
    };
    let _ = app.emit(
        &format!("chat://done/{session_id}"),
        serde_json::json!({
            "tokens": tokens,
            "tokens_per_sec": (tokens as f64 / elapsed),
            "elapsed_secs": elapsed,
            "estimated": estimated,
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
        repo: None,
        server: None,
        flow: None,
        disabled_tools: Vec::new(),
    })
}
