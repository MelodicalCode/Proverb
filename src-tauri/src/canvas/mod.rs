use serde::{Deserialize, Serialize};

/// A node on the agent flow canvas. `node_type` is one of
/// "input" | "plan" | "diagnose" | "step" | "decision" | "review" | "test" |
/// "output" (kept as a string so new shape types can be added without
/// breaking old saved files).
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
    /// Review, step, and diagnose nodes: when true, the node gets screenshot
    /// tools for visual verification; Diagnose checks the reported problem.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<bool>,
    /// Test nodes only: delta-coverage threshold (percent) the node tops the
    /// suite up to. None = the default (80).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_threshold: Option<u32>,
    /// Test nodes only: when true, the node also writes Playwright UI
    /// regression tests (Chromium). None = off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playwright: Option<bool>,
    /// Subagent nodes only: server name this subagent runs on (None = chat default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Per-node tool selection: None = all globally-allowed tools, Some(list) =
    /// only those tools (intersected with the global allow-list).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// Original nodes/edges retained when folding a legacy capture into review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_capture: Option<serde_json::Value>,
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
    /// Parallel fan-out marker: true when the source node has 2+ outgoing
    /// edges and all branches run concurrently. Old saved flows without this
    /// field deserialize as None (sequential behavior).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<bool>,
    /// Fallback marker: true when this edge is the test node's defect
    /// fallback (label "fallback"). Only edges from a test node to a step
    /// node may carry it; the runner follows it when the test node reports
    /// a defect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<bool>,
}

/// Whether an edge is marked as a test-node fallback edge.
pub fn edge_is_fallback(edge: &CanvasEdge) -> bool {
    edge.fallback == Some(true)
}

/// Validate every fallback edge in a flow: the source must be a test node
/// and the target a step node. Returns the first violation, if any.
pub fn validate_fallback_edges(flow: &Flow) -> Result<(), String> {
    for edge in flow.edges.iter().filter(|e| edge_is_fallback(e)) {
        let from = flow.nodes.iter().find(|n| n.id == edge.from);
        let to = flow.nodes.iter().find(|n| n.id == edge.to);
        match (from, to) {
            (Some(from), Some(to))
                if from.node_type == "test" && to.node_type == "step" => {}
            _ => {
                return Err(format!(
                    "Flow '{}': fallback edge {} must run from a Test node to a Step node.",
                    flow.name, edge.id
                ));
            }
        }
    }
    Ok(())
}

/// Whether a node fans out in parallel: true when it has 2 or more
/// outgoing edges (all of them are then treated as parallel branches).
/// Fallback (loop-back) edges do not count as fan-out branches.
#[allow(dead_code)] // exercised by flow_runner tests; the runner inlines the check
pub fn node_is_parallel(edges: &[CanvasEdge], from: &str) -> bool {
    edges.iter()
        .filter(|e| e.from == from && !edge_is_fallback(e))
        .count() >= 2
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

/// Migrate only unambiguous capture -> review graphs. Work on a clone so an
/// unsupported graph never loses nodes, edges, instructions or backend choices.
pub(crate) fn migrate_screenshots(flow: &mut Flow) -> Result<bool, String> {
    let mut migrated = flow.clone();
    let ids: Vec<String> = migrated.nodes.iter().filter(|n| n.node_type == "screenshot").map(|n| n.id.clone()).collect();
    if ids.is_empty() { return Ok(false); }
    for id in ids {
        let legacy = migrated.nodes.iter().find(|n| n.id == id).unwrap().clone();
        let outgoing: Vec<_> = migrated.edges.iter().filter(|e| e.from == id).cloned().collect();
        let incoming: Vec<_> = migrated.edges.iter().filter(|e| e.to == id).cloned().collect();
        let unsafe_graph = || format!("Flow '{}': cannot safely migrate legacy Screenshot '{}'. Original data is unchanged. Connect it directly to a single Review with no other incoming paths and compatible vision settings, then reload.", flow.name, legacy.label);
        if outgoing.len() != 1 || incoming.is_empty() || outgoing[0].label.as_deref().is_some_and(|l| !l.is_empty()) {
            return Err(unsafe_graph());
        }
        let target = &outgoing[0].to;
        if migrated.edges.iter().any(|e| e.to == *target && e.from != id) { return Err(unsafe_graph()); }
        let review = migrated.nodes.iter_mut().find(|n| n.id == *target && n.node_type == "review").ok_or_else(unsafe_graph)?;
        if review.legacy_capture.is_some() || review.screenshot == Some(false)
            || (review.server.is_some() && review.server != legacy.server) { return Err(unsafe_graph()); }
        review.legacy_capture = Some(serde_json::json!({"node": legacy, "incoming": incoming, "outgoing": outgoing}));
        review.screenshot = Some(true);
        if review.server.is_none() { review.server = legacy.server.clone(); }
        if let Some(focus) = legacy.instruction.as_deref().filter(|s| !s.trim().is_empty()) {
            let instruction = review.instruction.get_or_insert_with(String::new);
            instruction.push_str(&format!("\nScreenshot verification focus (migrated): {focus}"));
        }
        for edge in &mut migrated.edges { if edge.to == id { edge.to = target.clone(); } }
        migrated.edges.retain(|e| e.from != id);
        migrated.nodes.retain(|n| n.id != id);
    }
    *flow = migrated;
    Ok(true)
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

/// Serializes every load_store → mutate → save_store cycle. Tauri commands
/// are async and can run concurrently on different threads; without this
/// lock two commands could each load the store, mutate their own copy, and
/// write — the second write silently discarding the first command's change
/// (lost saves, lost created flows, phantom "Flow not found" errors).
static STORE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Run `f` while holding the store lock. Poisoned locks are recovered: a
/// panic inside one command must not wedge every later store access.
pub(crate) fn with_store<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let _guard = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

/// Load the flows store, migrating the legacy single-canvas file on first use.
/// Callers that mutate and save must hold the STORE_LOCK (see with_store).
pub(crate) fn load_store() -> Result<FlowsStore, String> {
    let path = flows_path().ok_or("No data dir")?;
    let mut store = read_store(&path)?;
    if store.flows.is_empty() {
        // Migration: import the legacy agent_canvas.json as "Default Flow".
        if let Some(legacy) = legacy_canvas_path() {
            if let Ok(content) = std::fs::read_to_string(&legacy) {
                if let Ok(data) = serde_json::from_str::<CanvasData>(&content) {
                    let mut flow = Flow {
                        id: new_flow_id(),
                        name: "Default Flow".to_string(),
                        nodes: data.nodes,
                        edges: data.edges,
                    };
                    migrate_screenshots(&mut flow)?;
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
    for flow in &mut store.flows {
        if let Err(error) = migrate_screenshots(flow) { eprintln!("[flow migration] {error}"); }
    }
    Ok(store)
}

fn read_store(path: &std::path::Path) -> Result<FlowsStore, String> {
    match std::fs::read_to_string(path) {
        Ok(content) => serde_json::from_str(&content)
            .map_err(|e| format!("Cannot parse agent flows at {}: {e}. The original file has not been changed.", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(FlowsStore::default()),
        Err(error) => Err(format!("Cannot read agent flows at {}: {error}", path.display())),
    }
}

fn write_store(path: &std::path::Path, store: &FlowsStore) -> Result<(), String> {
    use std::io::Write;
    let parent = path.parent().ok_or("Flow store has no parent directory")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let content = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
    let temporary = parent.join(format!(".flows-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        file.write_all(&content)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() { let _ = std::fs::remove_file(&temporary); }
    result.map_err(|e| format!("Cannot write agent flows: {e}"))
}

pub(crate) fn save_store(store: &FlowsStore) -> Result<(), String> {
    let path = flows_path().ok_or("No data dir")?;
    write_store(&path, store)
}

#[tauri::command]
pub async fn list_flows() -> Result<Vec<FlowSummary>, String> {
    with_store(|| {
        let store = load_store()?;
        Ok(store
            .flows
            .iter()
            .map(|f| FlowSummary {
                id: f.id.clone(),
                name: f.name.clone(),
            })
            .collect())
    })
}

#[tauri::command]
pub async fn load_flow(id: String) -> Result<CanvasData, String> {
    with_store(|| {
        let mut store = load_store()?;
        if let Some(flow) = store.flows.iter_mut().find(|f| f.id == id) { migrate_screenshots(flow)?; }
        save_store(&store)?;
        match store.flows.iter().find(|f| f.id == id) {
            Some(flow) => Ok(CanvasData {
                nodes: flow.nodes.clone(),
                edges: flow.edges.clone(),
            }),
            None => Err(format!("Flow not found: {id}")),
        }
    })
}

#[tauri::command]
pub async fn save_flow(id: String, name: String, canvas: CanvasData) -> Result<(), String> {
    with_store(|| {
        let mut store = load_store()?;
        match store.flows.iter_mut().find(|f| f.id == id) {
            Some(flow) => {
                flow.name = name;
                flow.nodes = canvas.nodes;
                flow.edges = canvas.edges;
            }
            None => return Err(format!("Flow not found: {id}")),
        }
        if let Some(flow) = store.flows.iter_mut().find(|f| f.id == id) { migrate_screenshots(flow)?; }
        save_store(&store)
    })
}

#[tauri::command]
pub async fn create_flow(name: String) -> Result<Flow, String> {
    with_store(|| {
        let mut store = load_store()?;
        let mut flow = Flow {
            id: new_flow_id(),
            name,
            nodes: Vec::new(),
            edges: Vec::new(),
        };
        migrate_screenshots(&mut flow)?;
        store.active_flow_id = Some(flow.id.clone());
        store.flows.push(flow.clone());
        save_store(&store)?;
        Ok(flow)
    })
}

#[tauri::command]
pub async fn delete_flow(id: String) -> Result<(), String> {
    with_store(|| {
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
    })
}

#[tauri::command]
pub async fn set_active_flow(id: String) -> Result<(), String> {
    with_store(|| {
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
    })
}

#[tauri::command]
pub async fn get_active_flow_id() -> Result<Option<String>, String> {
    with_store(|| {
        let store = load_store()?;
        Ok(store.active_flow_id)
    })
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
    let export = with_store(|| {
        let store = load_store()?;
        let flow = store
            .flows
            .iter()
            .find(|f| f.id == id)
            .ok_or_else(|| format!("Flow not found: {id}"))?;
        Ok::<FlowExport, String>(FlowExport {
            app: "proverb-agent-flow",
            version: 1,
            flow: Flow {
                id: flow.id.clone(),
                name: flow.name.clone(),
                nodes: flow.nodes.clone(),
                edges: flow.edges.clone(),
            },
        })
    })?;
    std::fs::write(&path, serde_json::to_string_pretty(&export).unwrap())
        .map_err(|e| format!("Cannot write export file: {e}"))
}

fn parse_import_graph(value: &serde_json::Value) -> Result<(Vec<CanvasNode>, Vec<CanvasEdge>), String> {
    let nodes = serde_json::from_value(value.get("nodes").cloned().ok_or("Import file is missing nodes")?)
        .map_err(|e| format!("Invalid imported nodes: {e}"))?;
    let edges = serde_json::from_value(value.get("edges").cloned().ok_or("Import file is missing edges")?)
        .map_err(|e| format!("Invalid imported edges: {e}"))?;
    Ok((nodes, edges))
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
    let (nodes, edges) = parse_import_graph(&flow_value)?;
    if nodes.is_empty() && edges.is_empty() {
        return Err("Import file has no nodes or edges".to_string());
    }

    with_store(|| {
        let mut store = load_store()?;
        let mut final_name = name.clone();
        if store.flows.iter().any(|f| f.name == final_name) {
            final_name = format!("{name} (imported)");
        }
        let mut flow = Flow {
            id: new_flow_id(),
            name: final_name,
            nodes,
            edges,
        };
        migrate_screenshots(&mut flow)?;
        store.active_flow_id = Some(flow.id.clone());
        store.flows.push(flow.clone());
        save_store(&store)?;
        Ok(flow)
    })
}

#[cfg(test)]
mod review_screenshot_migration_tests {
    use super::*;
    use serde_json::json;

    fn legacy_flow() -> Flow {
        serde_json::from_value(json!({"id": "flow", "name": "legacy", "nodes": [
            {"id": "work", "type": "step", "label": "Work", "x": 0, "y": 0},
            {"id": "capture", "type": "screenshot", "label": "Capture", "x": 20, "y": 0, "server": "Custom", "instruction": "verify form", "tools": ["screenshot"]},
            {"id": "review", "type": "review", "label": "Review", "x": 40, "y": 0, "instruction": "verify task"}
        ], "edges": [
            {"id": "incoming", "from": "work", "to": "capture", "label": "yes"},
            {"id": "outgoing", "from": "capture", "to": "review"}
        ]})).unwrap()
    }

    #[test]
    fn bypass_preserves_connectivity_settings_and_original_records() {
        let mut flow = legacy_flow();
        let original = serde_json::to_value(&flow.nodes[1]).unwrap();
        assert!(migrate_screenshots(&mut flow).unwrap());
        assert_eq!(flow.nodes.len(), 2);
        assert_eq!(flow.edges.len(), 1);
        assert_eq!(flow.edges[0].from, "work");
        assert_eq!(flow.edges[0].to, "review");
        assert_eq!(flow.edges[0].label.as_deref(), Some("yes"));
        let review = &flow.nodes[1];
        assert_eq!(review.screenshot, Some(true));
        assert_eq!(review.server.as_deref(), Some("Custom"));
        assert!(review.instruction.as_deref().unwrap().contains("verify form"));
        assert_eq!(review.legacy_capture.as_ref().unwrap()["node"], original);
        assert_eq!(review.legacy_capture.as_ref().unwrap()["outgoing"][0]["id"], "outgoing");
        assert!(!migrate_screenshots(&mut flow).unwrap());
        let roundtrip: Flow = serde_json::from_value(serde_json::to_value(&flow).unwrap()).unwrap();
        assert!(roundtrip.nodes[1].legacy_capture.is_some());
    }

    #[test]
    fn ambiguous_graphs_are_atomic_and_explained() {
        for case in 0..4 {
            let mut flow = legacy_flow();
            match case {
                0 => flow.edges.push(CanvasEdge { id: "branch".into(), from: "capture".into(), to: "work".into(), label: None, parallel: None, fallback: None }),
                1 => flow.edges.push(CanvasEdge { id: "merge".into(), from: "work".into(), to: "review".into(), label: None, parallel: None, fallback: None }),
                2 => flow.nodes[2].server = Some("Basalt".into()),
                _ => flow.nodes[2].screenshot = Some(false),
            }
            let original = serde_json::to_value(&flow).unwrap();
            assert!(migrate_screenshots(&mut flow).unwrap_err().contains("Original data is unchanged"));
            assert_eq!(serde_json::to_value(&flow).unwrap(), original);
        }
    }
}

#[cfg(test)]
mod store_tests {
    use super::*;

    #[test]
    fn import_rejects_bad_graph_fields_instead_of_silently_dropping_them() {
        let valid = serde_json::json!({"nodes": [{"id": "start", "type": "input", "label": "Start", "x": 0, "y": 0}], "edges": []});
        assert_eq!(parse_import_graph(&valid).unwrap().0.len(), 1);
        for field in ["nodes", "edges"] {
            let mut broken = valid.clone();
            broken[field] = serde_json::json!([{"invalid": true}]);
            assert!(parse_import_graph(&broken).is_err());
            broken.as_object_mut().unwrap().remove(field);
            assert!(parse_import_graph(&broken).is_err());
        }
    }

    #[test]
    fn unreadable_or_malformed_store_never_becomes_an_empty_flow_list() {
        let root = std::env::temp_dir().join(format!("proverb-store-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("flows.json");
        assert!(read_store(&path).unwrap().flows.is_empty());
        std::fs::write(&path, b"{broken").unwrap();
        assert!(read_store(&path).unwrap_err().contains("Cannot parse"));
        assert_eq!(std::fs::read(&path).unwrap(), b"{broken");
        assert!(read_store(&root).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn complete_store_replacement_preserves_previous_file_on_failure() {
        let root = std::env::temp_dir().join(format!("proverb-store-{}", uuid::Uuid::new_v4()));
        let path = root.join("flows.json");
        let store = FlowsStore { flows: vec![Flow { id: "one".into(), name: "One".into(), nodes: vec![], edges: vec![] }], active_flow_id: Some("one".into()) };
        write_store(&path, &store).unwrap();
        assert_eq!(read_store(&path).unwrap().flows[0].id, "one");
        write_store(&path, &FlowsStore::default()).unwrap();
        assert!(read_store(&path).unwrap().flows.is_empty());
        let blocked = root.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        assert!(write_store(&blocked, &store).is_err());
        assert!(blocked.is_dir());
        assert!(!std::fs::read_dir(&root).unwrap().any(|entry| entry.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
        std::fs::remove_dir_all(root).unwrap();
    }
}
