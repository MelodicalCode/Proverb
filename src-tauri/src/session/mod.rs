use crate::model::ChatMessage;
use futures::StreamExt;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex, OnceLock};
use std::time::Duration;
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
    /// Tool names this chat forces manual approval for, regardless of the
    /// Manual/Allow-all toggle (per-tool 🔒 in the toolbar selector)
    pub forced_manual_tools: Vec<String>,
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
    pub id: i64,
    pub role: String,
    pub content: String,
    pub timestamp: String,
    /// Source chat title when this message was forwarded from another chat.
    pub forwarded_from: Option<String>,
    /// True when this message has been forwarded to another chat.
    pub forwarded: bool,
    /// How many times this message has been forwarded.
    pub forwarded_count: i64,
    /// JSON array of target chat titles it was forwarded to.
    pub forwarded_to: Option<String>,
    /// True when this message had images attached during its run (the image
    /// data itself is not stored — see the had_images migration).
    pub had_images: bool,
}

pub struct SessionState {
    pub(crate) db: Mutex<Connection>,
}

/// Process-wide handle to the session store, registered at startup so modules
/// outside the Tauri command layer (e.g. the flow runner's tool engine) can
/// read chat history without needing Tauri state injection.
static GLOBAL_SESSION_STATE: OnceLock<Arc<SessionState>> = OnceLock::new();

/// Register the session store at startup (idempotent; first call wins).
pub fn init_global_session_state(state: Arc<SessionState>) {
    let _ = GLOBAL_SESSION_STATE.set(state);
}

/// The process-wide session store, if initialized.
pub fn global_session_state() -> Option<Arc<SessionState>> {
    GLOBAL_SESSION_STATE.get().cloned()
}

impl SessionState {
    /// Every session id currently in the database (open or closed). Used at
    /// startup to sweep screenshot folders left behind by crashed sessions.
    pub fn all_session_ids(&self) -> Vec<String> {
        let db = self.db.lock().unwrap();
        db.prepare("SELECT id FROM sessions")
            .and_then(|mut stmt| {
                stmt.query_map([], |row| row.get::<_, String>(0))
                    .map(|rows| rows.filter_map(|r| r.ok()).collect())
                    .map_err(|e| e.into())
            })
            .unwrap_or_default()
    }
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
        for col in ["repo_name TEXT", "repo_path TEXT", "repo_branch TEXT", "open INTEGER NOT NULL DEFAULT 1", "server TEXT", "flow TEXT", "disabled_tools TEXT", "forced_manual_tools TEXT"] {
            let sql = format!("ALTER TABLE sessions ADD COLUMN {}", col);
            let _ = conn.execute_batch(&sql); // ignore if column already exists
        }
        // Migration: forwarded-message provenance (idempotent). Stores the
        // source chat's title so the target chat can label the message, plus
        // a count and the target chat titles on the SOURCE message so it can
        // show a "forwarded to N chats" tooltip.
        let _ = conn.execute_batch("ALTER TABLE messages ADD COLUMN forwarded_from TEXT");
        let _ = conn.execute_batch("ALTER TABLE messages ADD COLUMN forwarded INTEGER NOT NULL DEFAULT 0");
        let _ = conn.execute_batch("ALTER TABLE messages ADD COLUMN forwarded_count INTEGER NOT NULL DEFAULT 0");
        let _ = conn.execute_batch("ALTER TABLE messages ADD COLUMN forwarded_to TEXT");
        // Image provenance flag: 1 when this message had images attached during
        // its run. Image data itself is never persisted (privacy/performance);
        // the flag lets the UI explain why an image is no longer rendered.
        let _ = conn.execute_batch("ALTER TABLE messages ADD COLUMN had_images INTEGER NOT NULL DEFAULT 0");
        Ok(Self {
            db: Mutex::new(conn),
        })
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[tauri::command]
pub async fn create_session(state: tauri::State<'_, std::sync::Arc<SessionState>>, title: String) -> Result<Session, String> {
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
        forced_manual_tools: Vec::new(),
    })
}

/// Rename a session (chat tab title).
#[tauri::command]
pub async fn rename_session(
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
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
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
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
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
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
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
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
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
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

/// Persist the per-chat forced-manual tool list (per-tool 🔒 in the toolbar
/// selector) so it survives tab switches and app restarts. An empty list
/// clears it.
#[tauri::command]
pub async fn set_session_forced_manual_tools(
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
    session_id: String,
    forced: Vec<String>,
) -> Result<(), String> {
    let json = serde_json::to_string(&forced).map_err(|e| e.to_string())?;
    let db = state.db.lock().unwrap();
    db.execute(
        "UPDATE sessions SET forced_manual_tools = ?2 WHERE id = ?1",
        rusqlite::params![session_id, json],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Read the flow a session routes messages through (None = direct AI calls).
#[tauri::command]
pub async fn get_session_flow(
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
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
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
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
    // cancel check; wait only for this session (bounded, best effort).
    crate::flow_runner::stop_chat(session_id.clone()).await.ok();
    crate::flow_runner::stop_session_runs_and_wait(&session_id, Duration::from_secs(2)).await;
    // Remove the session's screenshot folder so captures don't outlive the
    // chat that took them, and drop its in-memory image metadata.
    crate::tools::screenshot::cleanup_session_screenshots(&session_id);
    crate::tools::image_store::clear(&session_id);
    Ok(())
}

#[tauri::command]
pub async fn list_sessions(state: tauri::State<'_, std::sync::Arc<SessionState>>) -> Result<Vec<Session>, String> {
    let db = state.db.lock().unwrap();
    let mut stmt = db
        .prepare(
            "SELECT s.id, s.title, s.created_at, s.updated_at, s.compressed,
                    (SELECT COUNT(*) FROM messages m WHERE m.session_id = s.id),
                    s.repo_name, s.repo_path, s.repo_branch, s.server, s.flow, s.disabled_tools, s.forced_manual_tools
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
            let forced_manual_tools: Option<String> = row.get(12)?;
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
                forced_manual_tools: forced_manual_tools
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
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
    session_id: String,
) -> Result<Vec<StoredMessage>, String> {
    let db = state.db.lock().unwrap();
    let mut stmt = db
        .prepare("SELECT id, role, content, timestamp, forwarded_from, forwarded, forwarded_count, forwarded_to, had_images FROM messages WHERE session_id = ?1 ORDER BY id")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![session_id], |row| {
            Ok(StoredMessage {
                id: row.get(0)?,
                role: row.get(1)?,
                content: row.get(2)?,
                timestamp: row.get(3)?,
                forwarded_from: row.get(4)?,
                forwarded: row.get(5)?,
                forwarded_count: row.get(6)?,
                forwarded_to: row.get(7)?,
                had_images: row.get(8)?,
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
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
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
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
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

/// Append a message to another session's history (used by the chat's
/// "forward to chat" action). Returns the stored message so the caller can
/// refresh the target tab.
#[tauri::command]
pub async fn forward_message(
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
    session_id: String,
    role: String,
    content: String,
    forwarded_from: String,
    source_message_id: Option<i64>,
    target_title: String,
) -> Result<(), String> {
    let db = state.db.lock().unwrap();
    forward_message_in_db(&db, &session_id, &role, &content, &forwarded_from, source_message_id, &target_title)
}

fn forward_message_in_db(
    db: &Connection, session_id: &str, role: &str, content: &str,
    forwarded_from: &str, source_message_id: Option<i64>, target_title: &str,
) -> Result<(), String> {
    if role != "user" && role != "assistant" {
        return Err(format!("Cannot forward a message with role \"{role}\""));
    }
    let transaction = db.unchecked_transaction().map_err(|e| e.to_string())?;
    let exists: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)", [session_id], |row| row.get(0),
    ).map_err(|e| e.to_string())?;
    if !exists {
        return Err("The destination chat no longer exists".into());
    }
    // Insert directly (not via store_message) so the new row's id is known
    // and provenance can be stamped on exactly this message.
    transaction.execute(
        "INSERT INTO messages (session_id, role, content, timestamp) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![session_id, role, content, now()],
    )
    .map_err(|e| e.to_string())?;
    transaction.execute(
        "UPDATE messages SET forwarded_from = ?2 WHERE id = ?1",
        rusqlite::params![transaction.last_insert_rowid(), forwarded_from],
    )
    .map_err(|e| e.to_string())?;
    // Flag the source message so the originating chat can show a
    // "forwarded to N chats" indicator, tracking each target's title.
    if let Some(source_id) = source_message_id {
        let existing: (i64, Option<String>) = db
            .query_row(
                "SELECT forwarded_count, forwarded_to FROM messages WHERE id = ?1",
                rusqlite::params![source_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|e| e.to_string())?;
        let mut targets: Vec<String> = existing
            .1
            .as_deref()
            .and_then(|j| serde_json::from_str(j).ok())
            .unwrap_or_default();
        targets.push(target_title.to_string());
        let json = serde_json::to_string(&targets).unwrap_or_else(|_| "[]".into());
        transaction.execute(
            "UPDATE messages SET forwarded = 1, forwarded_count = forwarded_count + 1, forwarded_to = ?2 WHERE id = ?1",
            rusqlite::params![source_id, json],
        )
        .map_err(|e| e.to_string())?;
    }
    transaction.execute(
        "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
        rusqlite::params![session_id, now()],
    )
    .map_err(|e| e.to_string())?;
    transaction.commit().map_err(|e| e.to_string())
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

type HistoryRow = (i64, String, String);

fn history_snapshot(db: &Connection, session_id: &str) -> Result<Vec<HistoryRow>, String> {
    let mut stmt = db.prepare("SELECT id, role, content FROM messages WHERE session_id = ?1 ORDER BY id")
        .map_err(|e| e.to_string())?;
    let rows = stmt.query_map([session_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

fn persist_compaction(
    db: &Connection,
    session_id: &str,
    snapshot: &[HistoryRow],
    keep_from: usize,
    summary: &str,
) -> Result<String, String> {
    if summary.trim().is_empty() || keep_from == 0 || keep_from >= snapshot.len() {
        return Err("No usable conversation summary".into());
    }
    let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
    let current = history_snapshot(&tx, session_id)?;
    if !current.starts_with(snapshot) {
        return Err("History changed during compaction".into());
    }
    let content = format!("[Conversation summary]\n{summary}");
    // Reuse the first summarized row so ordering, retained IDs and timestamps
    // remain stable; every history mutation commits or rolls back together.
    tx.execute("UPDATE messages SET role = 'system', content = ?1 WHERE id = ?2 AND session_id = ?3",
        rusqlite::params![content, snapshot[0].0, session_id]).map_err(|e| e.to_string())?;
    for row in &snapshot[1..keep_from] {
        tx.execute("DELETE FROM messages WHERE id = ?1 AND session_id = ?2",
            rusqlite::params![row.0, session_id]).map_err(|e| e.to_string())?;
    }
    tx.execute("UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
        rusqlite::params![now(), session_id]).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(content)
}

fn compact_with_summary(
    db: &Connection,
    session_id: &str,
    history: Vec<ChatMessage>,
    snapshot: &[HistoryRow],
    keep_from: usize,
    summary: &str,
) -> Vec<ChatMessage> {
    let content = match persist_compaction(db, session_id, snapshot, keep_from, summary) {
        Ok(content) => content,
        Err(_) => return history,
    };
    let mut compacted = vec![ChatMessage { role: "system".into(), content }];
    compacted.extend(history.into_iter().skip(keep_from));
    compacted
}

async fn restore_chat_policy(state: &SessionState, session_id: &str) -> Result<(), String> {
    let (disabled, forced): (Option<String>, Option<String>) = {
        let db = state.db.lock().unwrap();
        db.query_row("SELECT disabled_tools, forced_manual_tools FROM sessions WHERE id = ?1",
            [session_id], |row| Ok((row.get(0)?, row.get(1)?))).map_err(|e| e.to_string())?
    };
    // Malformed persisted policy must not silently enable restricted tools.
    let decode = |value: Option<String>| -> Result<Vec<String>, String> {
        value.map(|s| serde_json::from_str(&s).map_err(|e| e.to_string())).unwrap_or_else(|| Ok(Vec::new()))
    };
    let disabled = decode(disabled)?;
    let forced = decode(forced)?;
    crate::flow_runner::set_chat_disabled_tools(session_id.to_string(), disabled).await?;
    crate::flow_runner::set_chat_forced_manual_tools(session_id.to_string(), forced).await
}

const CHAT_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

async fn chat_io<T>(cancel: &AtomicBool, idle: Duration, future: impl std::future::Future<Output = T>) -> Result<T, String> {
    tokio::select! {
        biased;
        _ = async {
            while !cancel.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        } => Err("Stopped by user".into()),
        result = tokio::time::timeout(idle, future) => result.map_err(|_| "Model request timed out waiting for data".into()),
    }
}

struct ChatCancellation {
    session_id: String,
    flag: Arc<AtomicBool>,
}

impl Drop for ChatCancellation {
    fn drop(&mut self) {
        crate::flow_runner::clear_chat_cancel_flag_if_current(&self.session_id, &self.flag);
    }
}

#[derive(Default)]
struct SseBuffer {
    bytes: Vec<u8>,
}

impl SseBuffer {
    fn push(&mut self, chunk: &[u8]) -> Result<Vec<String>, String> {
        self.bytes.extend_from_slice(chunk);
        let mut lines = Vec::new();
        let mut consumed = 0;
        for (index, byte) in self.bytes.iter().enumerate() {
            if *byte == b'\n' {
                let line = std::str::from_utf8(&self.bytes[consumed..index])
                    .map_err(|e| format!("Invalid UTF-8 in model stream: {e}"))?;
                lines.push(line.trim().to_string());
                consumed = index + 1;
            }
        }
        self.bytes.drain(..consumed);
        Ok(lines)
    }
}

fn persist_response(db: &Connection, session_id: &str, response: &str) -> Result<(), String> {
    if !response.is_empty() {
        store_message(db, session_id, "assistant", response)?;
    }
    Ok(())
}

/// Stamp the most recent assistant message in the session with the
/// had_images flag (used when a run's captured images are attached to the
/// final response). No-op when there is no assistant message to flag.
pub(crate) fn mark_last_assistant_message_had_images(db: &Connection, session_id: &str) -> Result<(), String> {
    db.execute(
        "UPDATE messages SET had_images = 1 WHERE id = \
         (SELECT id FROM messages WHERE session_id = ?1 AND role = 'assistant' ORDER BY id DESC LIMIT 1)",
        [session_id],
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
    cancel: &AtomicBool,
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

    let snapshot = {
        let db = state.db.lock().unwrap();
        match history_snapshot(&db, session_id) {
            Ok(rows) if rows.len() == history.len() && rows.iter().zip(&history)
                .all(|(row, message)| row.1 == message.role && row.2 == message.content) => rows,
            _ => return history,
        }
    };
    // Ask the model to summarize the older portion without holding the DB lock.
    let mut summary_text = String::new();
    let target = {
        let db = state.db.lock().unwrap();
        let stmt = db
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
    if let Ok(Ok(resolved)) = chat_io(cancel, CHAT_IDLE_TIMEOUT, crate::server::resolve_chat_server(target)).await {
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
        if let Ok(Ok(resp)) = chat_io(cancel, CHAT_IDLE_TIMEOUT, req.send()).await {
            if resp.status().is_success() {
                let data: serde_json::Value = chat_io(cancel, CHAT_IDLE_TIMEOUT, resp.json()).await
                    .ok().and_then(Result::ok).unwrap_or_default();
                summary_text = data["choices"][0]["message"]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return history;
    }
    let db = state.db.lock().unwrap();
    compact_with_summary(&db, session_id, history, &snapshot, keep_from, &summary_text)
}

/// Rough token estimate: ~4 chars per token. Good enough for context management.
fn estimate_tokens(text: &str) -> usize {
    text.len() / 4
}

#[tauri::command]
pub async fn send_message(
    app: tauri::AppHandle,
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
    session_id: String,
    content: String,
    server: Option<String>,
    flow_id: Option<String>,
    tool_permission: Option<String>,
) -> Result<String, String> {
    // Tool permission mode from the chat's toolbar toggle: "manual" asks the
    // user to approve every tool call, "assisted" asks only for destructive
    // calls (e.g. overwriting an existing file); anything else allows all.
    let permission = crate::flow_runner::ToolPermissionMode::from_str(
        tool_permission.as_deref().unwrap_or("allow_all"),
    );
    // Flow mode: route the message through the flow execution engine instead
    // of a direct AI call. The flow runner streams on chat:// channels and
    // persists the final response itself.
    if let Some(flow_id) = flow_id.filter(|f| !f.is_empty()) {
        restore_chat_policy(&state, &session_id).await?;
        // The chat's repo binding (name, local path, branch) is part of the
        // flow's working context: the plan node and other agents need to know
        // which repository and branch they are operating on.
        let repo = {
            let db = state.db.lock().unwrap();
            db.query_row(
                "SELECT repo_name, repo_path, repo_branch FROM sessions WHERE id = ?1",
                rusqlite::params![session_id],
                |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, Option<String>>(2)?)),
            ).map_err(|e| e.to_string())?
        };
        let repo = match repo {
            (Some(name), Some(path), branch) if !name.is_empty() && !path.is_empty() => {
                Some(SessionRepo { name, path, branch })
            }
            _ => None,
        };
        return crate::flow_runner::run_flow_for_chat(app, state, session_id, content, server, flow_id, permission, repo).await;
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

    let cancel = crate::flow_runner::set_chat_cancel_flag(&session_id);
    let _cancellation = ChatCancellation { session_id: session_id.clone(), flag: cancel.clone() };

    // Backend safety net: the frontend gates availability before sending, but
    // verify here too so a stale UI can't fire a request at a dead server.
    chat_io(&cancel, CHAT_IDLE_TIMEOUT, crate::server::check_server_available(target.clone())).await??;

    let resolved = match chat_io(&cancel, CHAT_IDLE_TIMEOUT, crate::server::resolve_chat_server(target.clone())).await? {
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
    let history = maybe_compact_history(&state, &session_id, history, config.context_window, &cancel).await;

    // Inject a system message with current date/time context. The prompt now
    // carries tool-usage guidance so the chat tool loop's model knows when to
    // call tools (the VALIDATE BEFORE FIXING doctrine is unchanged).
    let now = chrono::Local::now();
    let system_content = crate::chat_tools::chat_system_prompt(
        &now.format("%A, %B %d, %Y at %I:%M %p %Z").to_string(),
    );
    let system_msg = ChatMessage {
        role: "system".to_string(),
        content: system_content,
    };
    let mut messages_with_system = vec![system_msg];
    messages_with_system.extend(history);

    // Tool-calling loop: regular chat gets the same tool engine the flow
    // runner uses. If the server rejects the tools field (no function
    // calling support), fall back to the plain completion path below.
    let start = std::time::Instant::now();
    let reported_usage: Option<(u64, u64)> = None;
    let permission_flag = crate::flow_runner::set_permission_mode(&session_id, permission);
    let mut tool_messages: Vec<serde_json::Value> = messages_with_system
        .iter()
        .map(|m| serde_json::json!({ "role": m.role, "content": m.content }))
        .collect();
    let mut chat_tool_images: Vec<String> = Vec::new();
    let tool_turn = crate::chat_tools::run_chat_turn(
        &app,
        &session_id,
        &mut tool_messages,
        &config,
        is_custom_server,
        &cancel,
        &permission_flag,
        &mut chat_tool_images,
    ).await;
    crate::flow_runner::clear_permission_mode(&session_id);
    match tool_turn {
        Ok(full_response) => {
            // Stop and transport failures keep every delta already shown.
            {
                let db = state.db.lock().unwrap();
                persist_response(&db, &session_id, &full_response)?;
                // Flag the reply when the turn's tools captured images, so the
                // UI can explain a missing image after the data is gone.
                if !chat_tool_images.is_empty() {
                    crate::session::mark_last_assistant_message_had_images(&db, &session_id)?;
                }
            }
            let elapsed = start.elapsed().as_secs_f64().max(0.001);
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
            return Ok(full_response);
        }
        Err(error) if error == "Stopped by user" => {
            let _ = app.emit(&format!("chat://done/{session_id}"), serde_json::json!({ "tokens": 0, "elapsed_secs": 0.0, "tokens_per_sec": 0.0 }));
            return Ok(String::new());
        }
        Err(error) => {
            // Fallback: servers without function-calling support reject the
            // tools field. Retry once on the plain path (log a warning); any
            // other error (transport, cancellation) surfaces as-is.
            let looks_like_tools_rejection = error.starts_with("Model error 4")
                || error.to_lowercase().contains("tools")
                || error.to_lowercase().contains("function");
            if !looks_like_tools_rejection {
                return Err(error);
            }
            eprintln!("[chat] tools field rejected ({error}); falling back to plain completion");
        }
    }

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
    let resp = match chat_io(&cancel, CHAT_IDLE_TIMEOUT, req.send()).await {
        Ok(result) => result,
        Err(_) if cancel.load(Ordering::Relaxed) => {
            let _ = app.emit(&format!("chat://done/{session_id}"), serde_json::json!({ "tokens": 0, "elapsed_secs": 0.0, "tokens_per_sec": 0.0 }));
            return Ok(String::new());
        }
        Err(error) => return Err(error),
    }.map_err(|e| {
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
        let text = chat_io(&cancel, CHAT_IDLE_TIMEOUT, resp.text()).await?.unwrap_or_default();
        return Err(format!("Model error {status}: {text}"));
    }

    // Stream SSE chunks, emit deltas to frontend, accumulate full response
    let mut full_response = String::new();
    let mut stream = resp.bytes_stream();
    let mut buffer = SseBuffer::default();
    let mut stream_error = None;
    let start = std::time::Instant::now();
    let mut last_stats_emit = std::time::Instant::now();
    // Real token usage from the server, when it reports it (custom endpoints
    // with stream_options.include_usage). None = fall back to estimation.
    let mut reported_usage: Option<(u64, u64)> = None;

    'stream: loop {
        let chunk = match chat_io(&cancel, CHAT_IDLE_TIMEOUT, stream.next()).await {
            Ok(Some(Ok(chunk))) => chunk,
            Ok(None) => break,
            Err(_) if cancel.load(Ordering::Relaxed) => break,
            Err(error) => { stream_error = Some(error); break; }
            Ok(Some(Err(error))) => { stream_error = Some(format!("Stream error: {error}")); break; }
        };
        let lines = match buffer.push(&chunk) {
            Ok(lines) => lines,
            Err(error) => { stream_error = Some(error); break; }
        };
        for line in lines {
            let Some(data) = line.strip_prefix("data:").map(str::trim_start) else { continue };
            if data == "[DONE]" {
                break 'stream;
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

    // Stop and transport failures keep every delta already shown in the UI.
    {
        let db = state.db.lock().unwrap();
        persist_response(&db, &session_id, &full_response)?;
    }
    if let Some(error) = stream_error {
        return Err(error);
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
    state: tauri::State<'_, std::sync::Arc<SessionState>>,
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
        forced_manual_tools: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (SessionState, Vec<ChatMessage>) {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE sessions (id TEXT PRIMARY KEY, updated_at TEXT, server TEXT,
            disabled_tools TEXT, forced_manual_tools TEXT);
            CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT,
            role TEXT, content TEXT, timestamp TEXT);
            INSERT INTO sessions (id) VALUES ('chat');
            INSERT INTO messages VALUES (10, 'chat', 'user', 'old question', 'time-1');
            INSERT INTO messages VALUES (20, 'chat', 'assistant', 'old answer', 'time-2');
            INSERT INTO messages VALUES (30, 'chat', 'user', 'recent question', 'time-3');
            INSERT INTO messages VALUES (40, 'chat', 'assistant', 'recent answer', 'time-4');").unwrap();
        let history = history_snapshot(&db, "chat").unwrap().into_iter()
            .map(|(_, role, content)| ChatMessage { role, content }).collect();
        (SessionState { db: Mutex::new(db) }, history)
    }

    fn all_rows(db: &Connection) -> Vec<(i64, String, String, String)> {
        db.prepare("SELECT id, role, content, timestamp FROM messages ORDER BY id").unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap()
            .collect::<Result<Vec<_>, _>>().unwrap()
    }

    #[test]
    fn forwarding_is_atomic_when_source_or_destination_disappears() {
        let (state, _) = fixture();
        let db = state.db.lock().unwrap();
        db.execute_batch("ALTER TABLE messages ADD COLUMN forwarded_from TEXT;
            ALTER TABLE messages ADD COLUMN forwarded INTEGER DEFAULT 0;
            ALTER TABLE messages ADD COLUMN forwarded_count INTEGER DEFAULT 0;
            ALTER TABLE messages ADD COLUMN forwarded_to TEXT;").unwrap();
        let before = all_rows(&db);
        assert!(forward_message_in_db(&db, "chat", "user", "forwarded", "source", Some(999), "Chat").is_err());
        assert_eq!(all_rows(&db), before, "Missing source must roll back the inserted target message");
        assert!(forward_message_in_db(&db, "deleted", "user", "forwarded", "source", Some(10), "Deleted").is_err());
        assert_eq!(all_rows(&db), before);
        forward_message_in_db(&db, "chat", "user", "forwarded", "source", Some(10), "Chat").unwrap();
        assert_eq!(all_rows(&db).len(), before.len() + 1);
        let count: i64 = db.query_row("SELECT forwarded_count FROM messages WHERE id = 10", [], |row| row.get(0)).unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn empty_or_failed_summary_preserves_every_history_row() {
        let (state, history) = fixture();
        let db = state.db.lock().unwrap();
        let before = all_rows(&db);
        let snapshot = history_snapshot(&db, "chat").unwrap();
        // A failed request leaves the summary empty; whitespace is unusable too.
        for summary in ["", " \n\t"] {
            let result = compact_with_summary(&db, "chat", history.clone(), &snapshot, 2, summary);
            assert_eq!(result.iter().map(|m| &m.content).collect::<Vec<_>>(),
                history.iter().map(|m| &m.content).collect::<Vec<_>>());
            assert_eq!(all_rows(&db), before);
        }
    }

    #[test]
    fn compaction_persists_summary_first_and_preserves_recent_identity() {
        let (state, history) = fixture();
        let db = state.db.lock().unwrap();
        let before = all_rows(&db);
        let snapshot = history_snapshot(&db, "chat").unwrap();
        let compacted = compact_with_summary(&db, "chat", history, &snapshot, 2, "key facts");
        let rows = all_rows(&db);
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].0, rows[0].1.as_str(), rows[0].2.as_str(), rows[0].3.as_str()),
            (10, "system", "[Conversation summary]\nkey facts", "time-1"));
        assert_eq!(&rows[1..], &before[2..]);
        assert_eq!(rows.iter().map(|r| (&r.1, &r.2)).collect::<Vec<_>>(),
            compacted.iter().map(|m| (&m.role, &m.content)).collect::<Vec<_>>());
    }

    #[test]
    fn compaction_storage_failure_rolls_back_and_returns_original_history() {
        let (state, history) = fixture();
        let db = state.db.lock().unwrap();
        let before = all_rows(&db);
        let snapshot = history_snapshot(&db, "chat").unwrap();
        db.execute_batch("CREATE TRIGGER fail_delete BEFORE DELETE ON messages
            BEGIN SELECT RAISE(ABORT, 'write failure'); END;").unwrap();
        let result = compact_with_summary(&db, "chat", history, &snapshot, 2, "summary");
        assert_eq!(result.len(), 4);
        assert_eq!(all_rows(&db), before);
    }

    #[test]
    fn compaction_rejects_stale_snapshot_and_keeps_appended_messages() {
        let (state, _) = fixture();
        let db = state.db.lock().unwrap();
        let snapshot = history_snapshot(&db, "chat").unwrap();
        store_message(&db, "chat", "user", "new arrival").unwrap();
        persist_compaction(&db, "chat", &snapshot, 2, "summary").unwrap();
        assert_eq!(all_rows(&db).last().unwrap().2, "new arrival");
        let before = all_rows(&db);
        assert!(persist_compaction(&db, "chat", &snapshot, 2, "stale summary").is_err());
        assert_eq!(all_rows(&db), before);
    }

    #[tokio::test]
    async fn unavailable_summary_server_leaves_history_untouched() {
        let (state, history) = fixture();
        state.db.lock().unwrap().execute("UPDATE sessions SET server = ?1", [uuid::Uuid::new_v4().to_string()]).unwrap();
        let before = all_rows(&state.db.lock().unwrap());
        let result = maybe_compact_history(&state, "chat", history.clone(), 12, &AtomicBool::new(false)).await;
        assert_eq!(result.len(), history.len());
        assert_eq!(all_rows(&state.db.lock().unwrap()), before);
    }

    #[test]
    fn sse_buffers_all_utf8_split_boundaries_and_crlf() {
        let frame = "data: {\"choices\":[{\"delta\":{\"content\":\"café 世界 🦀\"}}]}\r\n\r\ndata: [DONE]\n";
        for split in 0..=frame.len() {
            let mut buffer = SseBuffer::default();
            let mut lines = buffer.push(&frame.as_bytes()[..split]).unwrap();
            lines.extend(buffer.push(&frame.as_bytes()[split..]).unwrap());
            let data = lines[0].strip_prefix("data: ").unwrap();
            let parsed: serde_json::Value = serde_json::from_str(data).unwrap();
            assert_eq!(parsed["choices"][0]["delta"]["content"], "café 世界 🦀");
            assert_eq!(lines[2], "data: [DONE]");
        }
        let mut buffer = SseBuffer::default();
        let lines: Vec<_> = frame.as_bytes().iter().flat_map(|byte| buffer.push(&[*byte]).unwrap()).collect();
        assert!(lines[0].contains("café 世界 🦀"));
    }

    #[tokio::test]
    async fn stalled_io_is_cancelled_and_partial_response_is_persisted_once() {
        let (state, _) = fixture();
        let cancel = AtomicBool::new(false);
        let waiting = chat_io(&cancel, Duration::from_secs(2), std::future::pending::<()>());
        let stopping = async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            cancel.store(true, Ordering::Relaxed);
        };
        let (result, ()) = tokio::join!(waiting, stopping);
        assert_eq!(result.unwrap_err(), "Stopped by user");
        let db = state.db.lock().unwrap();
        persist_response(&db, "chat", "partial café 🦀").unwrap();
        persist_response(&db, "chat", "partial café 🦀").unwrap();
        persist_response(&db, "chat", "").unwrap();
        let rows = all_rows(&db);
        assert_eq!(rows.len(), 5);
        assert_eq!((rows[4].1.as_str(), rows[4].2.as_str()), ("assistant", "partial café 🦀"));
    }

    #[tokio::test]
    async fn io_timeout_resets_for_each_read_and_honors_preexisting_stop() {
        let cancel = AtomicBool::new(false);
        let idle = Duration::from_millis(20);
        assert!(chat_io(&cancel, idle, std::future::pending::<()>()).await.unwrap_err().contains("timed out"));
        for _ in 0..3 {
            assert_eq!(chat_io(&cancel, idle, async {
                tokio::time::sleep(Duration::from_millis(2)).await;
                42
            }).await.unwrap(), 42);
        }
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(chat_io(&cancel, idle, async { 42 }).await.unwrap_err(), "Stopped by user");
    }

    #[tokio::test]
    async fn direct_chat_cleanup_cannot_unregister_a_newer_request() {
        let session = uuid::Uuid::new_v4().to_string();
        let first = crate::flow_runner::set_chat_cancel_flag(&session);
        let guard = ChatCancellation { session_id: session.clone(), flag: first };
        let second = crate::flow_runner::set_chat_cancel_flag(&session);
        drop(guard);
        crate::flow_runner::stop_chat(session.clone()).await.unwrap();
        assert!(second.load(Ordering::Relaxed));
        drop(ChatCancellation { session_id: session, flag: second });
    }

    #[tokio::test]
    async fn corrupt_persisted_policy_is_not_silently_ignored() {
        let (state, _) = fixture();
        state.db.lock().unwrap().execute("UPDATE sessions SET disabled_tools = '[\"shell\"]', forced_manual_tools = 'not json'", []).unwrap();
        assert!(restore_chat_policy(&state, "chat").await.is_err());
        assert!(state.db.try_lock().is_ok());
    }
}
