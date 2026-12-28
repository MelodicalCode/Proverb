use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub base_url: String,
    pub context_window: usize,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct ModelConfig {
    pub base_url: String,
    pub model_id: String,
    pub context_window: usize,
    /// Optional API key sent as `Authorization: Bearer <key>` (custom servers).
    pub api_key: Option<String>,
}

pub struct ModelState {
    pub active: Mutex<Option<ModelConfig>>,
}

impl ModelState {
    pub fn new() -> Self {
        Self {
            active: Mutex::new(None),
        }
    }
}

/// Probe an OpenAI-compatible /v1/models endpoint and map results.
async fn probe_provider(client: &reqwest::Client, base_url: &str, provider: &str) -> Vec<ModelInfo> {
    let url = format!("{}/v1/models", base_url.trim_end_matches('/'));
    let models = match client.get(&url).timeout(std::time::Duration::from_secs(2)).send().await {
        Ok(resp) if resp.status().is_success() => resp,
        _ => return vec![],
    };
    let body: serde_json::Value = match models.json().await {
        Ok(b) => b,
        Err(_) => return vec![],
    };
    let mut out = vec![];
    if let Some(data) = body["data"].as_array() {
        for m in data {
            if let Some(id) = m["id"].as_str() {
                let ctx = m["meta"]["n_ctx"].as_u64().unwrap_or(0) as usize;
                out.push(ModelInfo {
                    id: id.to_string(),
                    name: id.to_string(),
                    provider: provider.to_string(),
                    base_url: base_url.to_string(),
                    context_window: if ctx > 0 { ctx } else { 32768 },
                    available: true,
                });
            }
        }
    }
    out
}

#[tauri::command]
pub async fn list_models(state: tauri::State<'_, ModelState>) -> Result<Vec<ModelInfo>, String> {
    let client = reqwest::Client::new();
    let mut models = vec![];

    // Known local providers; probe each, keep whichever responds
    models.extend(probe_provider(&client, "http://127.0.0.1:8080", "basalt").await);
    models.extend(probe_provider(&client, "http://127.0.0.1:11434", "ollama").await);

    // Ollama native endpoint also exposes models; merge by id
    if let Ok(resp) = client.get("http://127.0.0.1:11434/api/tags").send().await {
        if let Ok(body) = resp.json::<serde_json::Value>().await {
            if let Some(data) = body["models"].as_array() {
                for m in data {
                    if let (Some(name), Some(size)) = (m["name"].as_str(), m["size"].as_u64()) {
                        let id = name.to_string();
                        if !models.iter().any(|x| x.id == id && x.provider == "ollama") {
                            models.push(ModelInfo {
                                id: id.clone(),
                                name: format!("{id} ({:.1} GB)", size as f64 / 1e9),
                                provider: "ollama".to_string(),
                                base_url: "http://127.0.0.1:11434".to_string(),
                                context_window: 32768,
                                available: true,
                            });
                        }
                    }
                }
            }
        }
    }

    // Auto-select first available model if none active
    {
        let mut active = state.active.lock().unwrap();
        if active.is_none() {
            if let Some(first) = models.first() {
                *active = Some(ModelConfig {
                    base_url: first.base_url.clone(),
                    model_id: first.id.clone(),
                    context_window: first.context_window,
                    api_key: None,
                });
            }
        }
    }

    Ok(models)
}

#[tauri::command]
pub async fn set_active_model(
    state: tauri::State<'_, ModelState>,
    base_url: String,
    model_id: String,
    context_window: Option<usize>,
    api_key: Option<String>,
) -> Result<(), String> {
    let mut active = state.active.lock().unwrap();
    *active = Some(ModelConfig {
        base_url,
        model_id,
        context_window: context_window.unwrap_or(32768),
        api_key,
    });
    Ok(())
}

#[tauri::command]
pub async fn get_active_model(state: tauri::State<'_, ModelState>) -> Result<Option<ModelInfo>, String> {
    let active = state.active.lock().unwrap();
    Ok(active.as_ref().map(|c| ModelInfo {
        id: c.model_id.clone(),
        name: c.model_id.clone(),
        provider: if c.base_url.contains("11434") { "ollama" } else { "basalt" }.to_string(),
        base_url: c.base_url.clone(),
        context_window: c.context_window,
        available: true,
    }))
}
