use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStatus {
    pub name: String,
    pub running: bool,
    pub url: String,
    pub pid: Option<u32>,
    pub status_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub url: String,
    pub auto_start: bool,
}

#[tauri::command]
pub async fn start_server(name: String) -> Result<ServerStatus, String> {
    // TODO: Spawn process, monitor startup
    Ok(ServerStatus {
        name,
        running: false,
        url: String::new(),
        pid: None,
        status_message: "Not implemented".to_string(),
    })
}

#[tauri::command]
pub async fn stop_server(name: String) -> Result<(), String> {
    // TODO: Kill process
    Ok(())
}

#[tauri::command]
pub async fn server_status(name: String) -> Result<ServerStatus, String> {
    // TODO: Check if process is running
    Ok(ServerStatus {
        name,
        running: false,
        url: String::new(),
        pid: None,
        status_message: "Not running".to_string(),
    })
}
