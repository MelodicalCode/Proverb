use serde::{Deserialize, Serialize};
use tauri::State;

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
pub struct Message {
    pub role: String,
    pub content: String,
    pub timestamp: String,
}

#[tauri::command]
pub async fn create_session(title: String) -> Result<Session, String> {
    let id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    Ok(Session {
        id,
        title,
        created_at: now.clone(),
        updated_at: now,
        message_count: 0,
        token_count: 0,
        compressed: false,
    })
}

#[tauri::command]
pub async fn list_sessions() -> Result<Vec<Session>, String> {
    // TODO: Load from SQLite
    Ok(vec![])
}

#[tauri::command]
pub async fn send_message(session_id: String, content: String) -> Result<String, String> {
    // TODO: Route to model, stream response
    Ok(format!("Echo: {}", content))
}

#[tauri::command]
pub async fn compress_session(session_id: String) -> Result<Session, String> {
    // TODO: Summarize and compress context
    Err("Not implemented yet".to_string())
}
