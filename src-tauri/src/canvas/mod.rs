use serde::{Deserialize, Serialize};

/// A node on the agent flow canvas. `node_type` is one of
/// "input" | "step" | "decision" | "output" (kept as a string so new
/// shape types can be added without breaking old saved files).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanvasNode {
    pub id: String,
    #[serde(rename = "type")]
    pub node_type: String,
    pub label: String,
    pub x: f64,
    pub y: f64,
    /// Which agent executes a step node: "main" | "subagent".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Optional instruction text sent to the AI when the flow reaches this node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    /// Review nodes only: on a FAIL verdict, loop back to the previous step
    /// (true, the default) or continue to the next node (false).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_on_fail: Option<bool>,
    /// Subagent nodes only: server name this subagent runs on (None = chat default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
}

/// A directed edge between two nodes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanvasEdge {
    pub id: String,
    pub from: String,
    pub to: String,
    /// Optional routing label ("yes" / "no") for decision-node edges.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// The full persisted canvas document.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CanvasData {
    #[serde(default)]
    pub nodes: Vec<CanvasNode>,
    #[serde(default)]
    pub edges: Vec<CanvasEdge>,
}

/// A single named flow: canvas content plus its identity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Flow {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub nodes: Vec<CanvasNode>,
    #[serde(default)]
    pub edges: Vec<CanvasEdge>,
}

/// The persisted flows store.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FlowsStore {
    #[serde(default)]
    pub flows: Vec<Flow>,
    #[serde(default)]
    pub active_flow_id: Option<String>,
}

/// Summary of a flow for the flow picker.
#[derive(Debug, Clone, Serialize)]
pub struct FlowSummary {
    pub id: String,
    pub name: String,
}

fn proverb_dir() -> Option<std::path::PathBuf> {
    dirs::data_dir().map(|d| d.join("proverb"))
}

pub fn flows_path() -> Option<std::path::PathBuf> {
    proverb_dir().map(|d| d.join("agent_flows.json"))
}

fn legacy_canvas_path() -> Option<std::path::PathBuf> {
    proverb_dir().map(|d| d.join("agent_canvas.json"))
}

fn new_flow_id() -> String {
    format!("flow_{}", uuid::Uuid::new_v4())
}

/// Load the flows store, migrating the legacy single-canvas file on first use.
pub(crate) fn load_store() -> Result<FlowsStore, String> {
    let path = flows_path().ok_or("No data dir")?;
    let store = match std::fs::read_to_string(&path) {
        Ok(content) => serde_json::from_str::<FlowsStore>(&content).unwrap_or_default(),
        Err(_) => FlowsStore::default(),
    };
    if store.flows.is_empty() {
        // Migration: import the legacy agent_canvas.json as "Default Flow".
        if let Some(legacy) = legacy_canvas_path() {
            if let Ok(content) = std::fs::read_to_string(&legacy) {
                if let Ok(data) = serde_json::from_str::<CanvasData>(&content) {
                    let flow = Flow {
                        id: new_flow_id(),
                        name: "Default Flow".to_string(),
                        nodes: data.nodes,
                        edges: data.edges,
                    };
                    let active_flow_id = Some(flow.id.clone());
                    let migrated = FlowsStore {
                        flows: vec![flow],
                        active_flow_id,
                    };
                    save_store(&migrated)?;
                    let _ = std::fs::remove_file(&legacy);
                    return Ok(migrated);
                }
            }
        }
    }
    Ok(store)
}

fn save_store(store: &FlowsStore) -> Result<(), String> {
    let path = flows_path().ok_or("No data dir")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(store).unwrap())
        .map_err(|e| format!("Cannot write agent flows: {e}"))
}

#[tauri::command]
pub async fn list_flows() -> Result<Vec<FlowSummary>, String> {
    let store = load_store()?;
    Ok(store
        .flows
        .iter()
        .map(|f| FlowSummary {
            id: f.id.clone(),
            name: f.name.clone(),
        })
        .collect())
}

#[tauri::command]
pub async fn load_flow(id: String) -> Result<CanvasData, String> {
    let store = load_store()?;
    match store.flows.iter().find(|f| f.id == id) {
        Some(flow) => Ok(CanvasData {
            nodes: flow.nodes.clone(),
            edges: flow.edges.clone(),
        }),
        None => Err(format!("Flow not found: {id}")),
    }
}

#[tauri::command]
pub async fn save_flow(id: String, name: String, canvas: CanvasData) -> Result<(), String> {
    let mut store = load_store()?;
    match store.flows.iter_mut().find(|f| f.id == id) {
        Some(flow) => {
            flow.name = name;
            flow.nodes = canvas.nodes;
            flow.edges = canvas.edges;
        }
        None => return Err(format!("Flow not found: {id}")),
    }
    save_store(&store)
}

#[tauri::command]
pub async fn create_flow(name: String) -> Result<Flow, String> {
    let mut store = load_store()?;
    let flow = Flow {
        id: new_flow_id(),
        name,
        nodes: Vec::new(),
        edges: Vec::new(),
    };
    store.active_flow_id = Some(flow.id.clone());
    store.flows.push(flow.clone());
    save_store(&store)?;
    Ok(flow)
}

#[tauri::command]
pub async fn delete_flow(id: String) -> Result<(), String> {
    let mut store = load_store()?;
    let before = store.flows.len();
    store.flows.retain(|f| f.id != id);
    if store.flows.len() == before {
        return Err(format!("Flow not found: {id}"));
    }
    if store.active_flow_id.as_deref() == Some(id.as_str()) {
        store.active_flow_id = store.flows.first().map(|f| f.id.clone());
    }
    save_store(&store)
}

#[tauri::command]
pub async fn set_active_flow(id: String) -> Result<(), String> {
    let mut store = load_store()?;
    if id.is_empty() {
        // Empty id clears the active flow (e.g. after deleting a flow).
        store.active_flow_id = None;
        return save_store(&store);
    }
    if !store.flows.iter().any(|f| f.id == id) {
        return Err(format!("Flow not found: {id}"));
    }
    store.active_flow_id = Some(id);
    save_store(&store)
}

#[tauri::command]
pub async fn get_active_flow_id() -> Result<Option<String>, String> {
    let store = load_store()?;
    Ok(store.active_flow_id)
}

/// Standalone export envelope written by `export_flow`.
#[derive(Debug, Serialize)]
struct FlowExport {
    app: &'static str,
    version: u32,
    flow: Flow,
}

/// Write the current flow as a standalone JSON file at `path` so it can be
/// shared with another Proverb install.
#[tauri::command]
pub async fn export_flow(id: String, path: String) -> Result<(), String> {
    let store = load_store()?;
    let flow = store
        .flows
        .iter()
        .find(|f| f.id == id)
        .ok_or_else(|| format!("Flow not found: {id}"))?;
    let export = FlowExport {
        app: "proverb-agent-flow",
        version: 1,
        flow: Flow {
            id: flow.id.clone(),
            name: flow.name.clone(),
            nodes: flow.nodes.clone(),
            edges: flow.edges.clone(),
        },
    };
    std::fs::write(&path, serde_json::to_string_pretty(&export).unwrap())
        .map_err(|e| format!("Cannot write export file: {e}"))
}

/// Import a flow from a standalone JSON file. Accepts either the export
/// envelope `{app, version, flow: {name, nodes, edges}}` or a bare
/// `{name, nodes, edges}`. Creates a new flow (suffixed " (imported)" on a
/// name collision) and makes it active.
#[tauri::command]
pub async fn import_flow(path: String) -> Result<Flow, String> {
    let content = std::fs::read_to_string(&path)
        .map_err(|e| format!("Cannot read import file: {e}"))?;
    let parsed: serde_json::Value =
        serde_json::from_str(&content).map_err(|e| format!("Invalid JSON: {e}"))?;
    let flow_value = match parsed.get("flow") {
        Some(f) if f.is_object() => f.clone(),
        _ => parsed.clone(),
    };
    let name = flow_value
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or("Import file is missing a flow name")?
        .to_string();
    let nodes: Vec<CanvasNode> = flow_value
        .get("nodes")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let edges: Vec<CanvasEdge> = flow_value
        .get("edges")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    if nodes.is_empty() && edges.is_empty() {
        return Err("Import file has no nodes or edges".to_string());
    }

    let mut store = load_store()?;
    let mut final_name = name.clone();
    if store.flows.iter().any(|f| f.name == final_name) {
        final_name = format!("{name} (imported)");
    }
    let flow = Flow {
        id: new_flow_id(),
        name: final_name,
        nodes,
        edges,
    };
    store.active_flow_id = Some(flow.id.clone());
    store.flows.push(flow.clone());
    save_store(&store)?;
    Ok(flow)
}
