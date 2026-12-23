use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub context_window: usize,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelConfig {
    pub provider: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub model_id: String,
    pub context_window: usize,
}

#[tauri::command]
pub async fn list_models() -> Result<Vec<ModelInfo>, String> {
    // TODO: Query Ollama, Basalt, configured providers
    Ok(vec![])
}

#[tauri::command]
pub async fn set_active_model(model_id: String) -> Result<(), String> {
    // TODO: Set active model for current session
    Ok(())
}
