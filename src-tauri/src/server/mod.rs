use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStatus {
    pub name: String,
    pub running: bool,
    pub url: String,
    pub pid: Option<u32>,
    pub started_by: String,
    pub status_message: String,
}

struct ServerProcess {
    child: Child,
    url: String,
}

/// Directory holding Basalt config files.
const BASALT_DIR: &str = "/home/dylan/basalt";
/// File tracking which Basalt config is currently active (contains a path).
const BASALT_ACTIVE_CONFIG_FILE: &str = "/home/dylan/basalt/.proverb_active_config";

/// Discover available Basalt config files (basalt_config*.json, excluding .totals.json).
/// Returns a sorted list of full paths.
fn discover_basalt_configs() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(BASALT_DIR) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = match path.file_name().and_then(|n| n.to_str()) {
                Some(n) => n.to_string(),
                None => continue,
            };
            if !name.starts_with("basalt_config") || !name.ends_with(".json") {
                continue;
            }
            // .totals.json files are stats, not configs.
            if name.ends_with(".totals.json") {
                continue;
            }
            out.push(path.to_string_lossy().to_string());
        }
    }
    out.sort();
    out
}

/// Read the active Basalt config path from the tracker file.
/// Returns None if the file is missing, empty, or points at a nonexistent file.
fn get_active_basalt_config() -> Option<String> {
    let content = std::fs::read_to_string(BASALT_ACTIVE_CONFIG_FILE).ok()?;
    let path = content.trim();
    if path.is_empty() {
        return None;
    }
    if std::path::Path::new(path).is_file() {
        Some(path.to_string())
    } else {
        None
    }
}

/// Write the active Basalt config path to the tracker file.
fn set_active_basalt_config(path: &str) -> Result<(), String> {
    std::fs::write(BASALT_ACTIVE_CONFIG_FILE, path)
        .map_err(|e| format!("Cannot write {}: {e}", BASALT_ACTIVE_CONFIG_FILE))
}

/// Resolve the Basalt config to use: the active one, or the first discovered.
fn resolve_basalt_config() -> Result<String, String> {
    if let Some(path) = get_active_basalt_config() {
        return Ok(path);
    }
    discover_basalt_configs()
        .into_iter()
        .next()
        .ok_or_else(|| {
            format!(
                "No Basalt config files found in {BASALT_DIR}/ — expected files like basalt_config_modelname.json"
            )
        })
}

/// Descriptive error for a Basalt config read failure, including the path tried.
fn basalt_read_error(path: &str, e: std::io::Error) -> String {
    format!(
        "Cannot read Basalt config at {path}: {e}. Expected: JSON file with {{\"models\": [{{\"model\": \"models/YourModel.basalt\", ...}}]}}"
    )
}

pub struct ServerState {
    processes: Mutex<HashMap<String, ServerProcess>>,
}

impl ServerState {
    pub fn new() -> Self {
        Self {
            processes: Mutex::new(HashMap::new()),
        }
    }

    /// Kill all servers that Proverb started (called on app exit).
    pub fn shutdown_all(&self) {
        let mut procs = self.processes.lock().unwrap();
        for (_, mut proc) in procs.drain() {
            let _ = proc.child.kill();
            let _ = proc.child.wait();
        }
    }
}

fn known_servers() -> Vec<(&'static str, &'static str, Vec<&'static str>)> {
    vec![
        ("Basalt", "http://127.0.0.1:8080", vec![]),
        ("Ollama", "http://127.0.0.1:11434", vec![]),
        ("Whisper", "http://127.0.0.1:8178", vec![]),
        ("Custom", "http://127.0.0.1:0", vec![]),
    ]
}

/// Persisted config for the "Custom" remote OpenAI-compatible server.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CustomServerConfig {
    pub url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

fn custom_config_path() -> Option<std::path::PathBuf> {
    dirs::data_dir().map(|d| d.join("proverb").join("custom_server.json"))
}

fn load_custom_config() -> Option<CustomServerConfig> {
    let path = custom_config_path()?;
    let content = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&content).ok()
}

fn save_custom_config(config: &CustomServerConfig) -> Result<(), String> {
    let path = custom_config_path().ok_or("No data dir")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(config).unwrap())
        .map_err(|e| format!("Cannot write custom server config: {e}"))
}

/// Build a GET request against the custom server URL with optional auth header.
fn custom_request(client: &reqwest::Client, url: &str, api_key: Option<&str>) -> reqwest::RequestBuilder {
    let mut req = client.get(url);
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req.header("Authorization", format!("Bearer {key}"));
    }
    req
}

/// Probe a URL; running if it responds at all (even 404 means the server is up).
async fn probe(url: &str) -> bool {
    probe_detailed(url).await.is_ok()
}

/// Probe a URL and report how it responded: Ok(status) if the server answered
/// (any HTTP status counts as reachable), Err(human-readable reason) otherwise.
async fn probe_detailed(url: &str) -> Result<u16, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1500))
        .build();
    let Ok(client) = client else {
        return Err("Could not reach the server".to_string());
    };
    match client.get(url).send().await {
        Ok(resp) => Ok(resp.status().as_u16()),
        Err(e) => {
            if e.is_timeout() {
                Err("The server did not respond in time".to_string())
            } else if e.is_connect() {
                Err("Connection refused — the server is not running".to_string())
            } else {
                Err(format!("Could not reach the server: {e}"))
            }
        }
    }
}

/// Check that a chat server is reachable before sending. Returns Ok(()) when
/// the server is up, or a clear user-facing message when it is not.
#[tauri::command]
pub async fn check_server_available(name: String) -> Result<(), String> {
    match name.as_str() {
        "Basalt" | "Ollama" | "Whisper" => {
            let url = known_servers()
                .into_iter()
                .find(|(n, _, _)| *n == name)
                .map(|(_, url, _)| url.to_string())
                .ok_or_else(|| format!("Unknown server \"{name}\""))?;
            let name = name.as_str();
            match probe_detailed(&url).await {
                Ok(_) => Ok(()),
                Err(_) => Err(format!(
                    "{name} is not running — start it from the Servers panel"
                )),
            }
        }
        "Custom" => {
            let cfg = load_custom_config().ok_or_else(|| {
                "Custom server is not configured — set a URL in the Servers panel".to_string()
            })?;
            if cfg.url.trim().is_empty() {
                return Err(
                    "Custom server is not configured — set a URL in the Servers panel".to_string()
                );
            }
            match probe_detailed(cfg.url.trim()).await {
                Ok(status) => Ok(()),
                Err(reason) => Err(format!(
                    "We tried to contact the configured server and it didn't respond ({reason})"
                )),
            }
        }
        other => Err(format!("Cannot use \"{other}\" as a chat server")),
    }
}

/// Find the PID of a process listening on the given local port by scanning /proc.
fn find_pid_by_port(port: u16) -> Option<u32> {
    // Parse /proc/net/tcp and /proc/net/tcp6 for listening sockets on this port
    let hex_port = format!("{:04X}", port);
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(content) = std::fs::read_to_string(file) else { continue };
        for line in content.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 10 { continue; }
            // local_address is fields[1] as "IP:PORT" hex; state 0A = LISTEN
            if fields[1].ends_with(&format!(":{hex_port}")) && fields[3] == "0A" {
                let inode = fields[9];
                // Find the process owning this inode
                if let Some(pid) = find_pid_by_inode(inode) {
                    return Some(pid);
                }
            }
        }
    }
    None
}

fn find_pid_by_inode(inode: &str) -> Option<u32> {
    let Ok(entries) = std::fs::read_dir("/proc") else { return None };
    for entry in entries.flatten() {
        let pid_str = entry.file_name().to_string_lossy().to_string();
        if !pid_str.chars().all(|c| c.is_ascii_digit()) { continue; }
        let fd_dir = entry.path().join("fd");
        let Ok(fds) = std::fs::read_dir(fd_dir) else { continue };
        for fd in fds.flatten() {
            if let Ok(link) = std::fs::read_link(fd.path()) {
                let link = link.to_string_lossy().to_string();
                if link == format!("socket:[{inode}]") {
                    return pid_str.parse().ok();
                }
            }
        }
    }
    None
}

#[tauri::command]
pub async fn list_servers(state: tauri::State<'_, ServerState>) -> Result<Vec<ServerStatus>, String> {
    let mut out = vec![];
    for (name, url, _) in known_servers() {
        // Custom server: remote endpoint from the saved config
        if name == "Custom" {
            let cfg = load_custom_config();
            let url = cfg.as_ref().map(|c| c.url.clone()).unwrap_or_default();
            let configured = !url.is_empty();
            let running = configured && probe(&url).await;
            out.push(ServerStatus {
                name: name.to_string(),
                running,
                url,
                pid: None,
                started_by: String::new(),
                status_message: if running {
                    "Running".to_string()
                } else if configured {
                    "Stopped".to_string()
                } else {
                    "Not configured".to_string()
                },
            });
            continue;
        }
        let running = probe(url).await;
        let port: u16 = url.rsplit(':').next().and_then(|p| p.parse().ok()).unwrap_or(0);
        let pid = if running { find_pid_by_port(port) } else { None };

        // Attach our own spawned child if we own it
        let owned_pid = {
            let procs = state.processes.lock().unwrap();
            procs.get(name).map(|p| p.child.id())
        };

        out.push(ServerStatus {
            name: name.to_string(),
            running,
            url: url.to_string(),
            pid: owned_pid.or(pid),
            started_by: if owned_pid.is_some() { "proverb" } else if pid.is_some() { "external" } else { "" }.to_string(),
            status_message: if running { "Running".to_string() } else { "Stopped".to_string() },
        });
    }
    Ok(out)
}

#[tauri::command]
pub async fn start_server(state: tauri::State<'_, ServerState>, name: String) -> Result<ServerStatus, String> {
    // Custom server is remote — nothing to spawn locally
    if name == "Custom" {
        let cfg = load_custom_config().ok_or("Custom server is not configured")?;
        if cfg.url.is_empty() {
            return Err("Custom server URL is not set".to_string());
        }
        let running = probe(&cfg.url).await;
        return Ok(ServerStatus {
            name,
            running,
            url: cfg.url,
            pid: None,
            started_by: "external".to_string(),
            status_message: if running { "Running".to_string() } else { "Unreachable".to_string() },
        });
    }
    // Basalt's config path is resolved here so it outlives the args vector.
    let basalt_config = if name == "Basalt" { Some(resolve_basalt_config()?) } else { None };
    let (cmd, args, url) = match name.as_str() {
        // Use the active Basalt config (or the first discovered one).
        "Basalt" => ("/home/dylan/basalt/bin/basalt",
            vec!["serve", "--config", basalt_config.as_deref().unwrap()],
            "http://127.0.0.1:8080"),
        "Ollama" => ("ollama", vec!["serve"], "http://127.0.0.1:11434"),
        "Whisper" => ("/home/dylan/src/whisper.cpp/build/bin/whisper-server",
            vec!["-m", "/home/dylan/src/whisper.cpp/models/ggml-small.en.bin",
                 "--host", "127.0.0.1", "--port", "8178", "-t", "8", "--no-gpu",
                 // Server-side VAD: split audio at silence so each request
                 // returns whole sentences instead of fixed time chunks.
                 "--vad",
                 "-vm", "/home/dylan/src/whisper.cpp/models/ggml-silero-v6.2.0.bin",
                 "-vspd", "250", "-vsd", "500", "-vmsd", "8"],
            "http://127.0.0.1:8178"),
        _ => return Err(format!("Unknown server: {name}")),
    };

    // Already running?
    if probe(url).await {
        return Ok(ServerStatus {
            name, running: true, url: url.to_string(), pid: None,
            status_message: "Already running".to_string(),
            started_by: "external".to_string(),
        });
    }

    // Basalt resolves relative paths (model, config) against its cwd.
    let mut command = Command::new(cmd);
    command.args(&args);
    if name == "Basalt" {
        command.current_dir("/home/dylan/basalt");
    }
    // Strip the dev-build LD_LIBRARY_PATH pollution so spawned servers
    // don't waste time resolving symbols against Rust build artifacts.
    command.env_remove("LD_LIBRARY_PATH");
    command.env_remove("CARGO_MANIFEST_PATH");
    // Pipe output to a log file so startup progress is visible for debugging.
    let log_path = format!("/tmp/proverb-{name}-server.log");
    let log_file = std::fs::File::create(&log_path)
        .unwrap_or_else(|_| std::fs::File::create("/tmp/proverb-server.log").unwrap());
    let log_copy = log_file.try_clone().ok();
    let child = command
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_copy.unwrap_or_else(|| std::fs::File::create("/dev/null").unwrap())))
        .spawn()
        .map_err(|e| format!("Failed to spawn {name}: {e}"))?;
    let pid = child.id();

    state
        .processes
        .lock()
        .unwrap()
        .insert(name.clone(), ServerProcess { child, url: url.to_string() });

    Ok(ServerStatus {
        name,
        running: true,
        url: url.to_string(),
        pid: Some(pid),
        status_message: "Starting...".to_string(),
        started_by: "proverb".to_string(),
    })
}

#[tauri::command]
pub async fn stop_server(state: tauri::State<'_, ServerState>, name: String) -> Result<(), String> {
    // Custom server is remote — Proverb never started it, nothing to stop
    if name == "Custom" {
        return Ok(());
    }
    // If we own the process, kill it directly
    {
        let mut procs = state.processes.lock().unwrap();
        if let Some(mut proc) = procs.remove(&name) {
            let _ = proc.child.kill();
            let _ = proc.child.wait();
            return Ok(());
        }
    }

    // Otherwise find the PID listening on the server's port and kill it
    let (_, url, _) = known_servers()
        .into_iter()
        .find(|(n, _, _)| *n == name)
        .ok_or_else(|| format!("Unknown server: {name}"))?;
    let port: u16 = url.rsplit(':').next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let pid = find_pid_by_port(port).ok_or_else(|| format!("No process found listening on port {port}"))?;

    // SIGTERM first, then SIGKILL if it lingers
    unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(100));
        if find_pid_by_port(port).is_none() {
            return Ok(());
        }
    }
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    Ok(())
}

#[tauri::command]
pub async fn server_status(state: tauri::State<'_, ServerState>, name: String) -> Result<ServerStatus, String> {
    let servers = list_servers(state).await?;
    servers.into_iter().find(|s| s.name == name).ok_or_else(|| format!("Unknown server: {name}"))
}

/// Probe a server's model info from Rust (bypasses webview CORS restrictions).
#[tauri::command]
pub async fn probe_server_models(url: String, api_key: Option<String>) -> Result<serde_json::Value, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;

    // Custom server: use the saved API key when none is passed explicitly
    let api_key = match api_key {
        Some(k) => Some(k),
        None => load_custom_config().and_then(|c| c.api_key),
    };

    // Whisper: read the model file from the running process cmdline
    if url.contains("8178") {
        let port: u16 = 8178;
        if let Some(pid) = find_pid_by_port(port) {
            if let Ok(cmdline) = std::fs::read_to_string(format!("/proc/{pid}/cmdline")) {
                let args: Vec<&str> = cmdline.split('\0').filter(|s| !s.is_empty()).collect();
                if let Some(pos) = args.iter().position(|a| *a == "-m") {
                    if let Some(model_path) = args.get(pos + 1) {
                        let model = model_path.rsplit('/').next().unwrap_or(model_path);
                        return Ok(serde_json::json!({ "model": model, "ctx": "" }));
                    }
                }
                return Ok(serde_json::json!({ "model": "whisper-server (pid {pid})", "ctx": "" }));
            }
        }
        return Ok(serde_json::json!({ "model": "unknown", "ctx": "" }));
    }

    if url.contains("11434") {
        let resp = client.get(format!("{}/api/tags", url)).send().await.map_err(|e| e.to_string())?;
        let data: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        let models = data["models"].as_array().map(|arr| {
            arr.iter().filter_map(|m| m["name"].as_str()).collect::<Vec<_>>().join(", ")
        }).unwrap_or_default();
        return Ok(serde_json::json!({ "model": if models.is_empty() { "unknown" } else { &models }, "ctx": "" }));
    }

    let resp = custom_request(&client, &format!("{}/v1/models", url), api_key.as_deref())
        .send().await.map_err(|e| e.to_string())?;
    let data: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    let m = &data["data"][0];
    let model = m["id"].as_str().unwrap_or("unknown").to_string();
    let ctx = m["meta"]["n_ctx"].as_u64().map(|n| {
        if n >= 1_000_000 {
            let mval = n as f64 / 1_000_000.0;
            if mval.fract() == 0.0 {
                format!("{}M", mval as u32)
            } else {
                format!("{}M", (mval * 10.0).round() / 10.0)
            }
        } else if n >= 1_000 {
            format!("{}K", (n as f64 / 1_000.0).round() as u32)
        } else {
            n.to_string()
        }
    }).unwrap_or_default();
    Ok(serde_json::json!({ "model": model, "ctx": ctx }))
}

/// Read the tail of a server's log file. Returns the last `lines` lines.
/// Only meaningful for servers Proverb started (log at /tmp/proverb-{name}-server.log).
#[tauri::command]
pub async fn server_log(name: String, lines: Option<usize>) -> Result<String, String> {
    let lines = lines.unwrap_or(50);
    let path = format!("/tmp/proverb-{name}-server.log");
    let content = std::fs::read_to_string(&path)
        .map_err(|e| format!("No log for {name}: {e}"))?;
    let tail: Vec<&str> = content.lines().rev().take(lines).collect();
    Ok(tail.into_iter().rev().collect::<Vec<_>>().join("\n"))
}

/// List available models for a server by scanning its model directory.
#[tauri::command]
pub async fn list_server_models(name: String) -> Result<Vec<String>, String> {
    // Custom server: query the remote /v1/models endpoint
    if name == "Custom" {
        let cfg = load_custom_config().ok_or("Custom server is not configured")?;
        if cfg.url.is_empty() {
            return Err("Custom server URL is not set".to_string());
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| e.to_string())?;
        let resp = custom_request(&client, &format!("{}/v1/models", cfg.url.trim_end_matches('/')), cfg.api_key.as_deref())
            .send()
            .await
            .map_err(|e| format!("Failed to reach {}: {e}", cfg.url))?;
        let data: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        let models: Vec<String> = data["data"].as_array().map(|arr| {
            arr.iter().filter_map(|m| m["id"].as_str()).map(|s| s.to_string()).collect()
        }).unwrap_or_default();
        return Ok(models);
    }
    match name.as_str() {
        "Whisper" => {
            let dir = "/home/dylan/src/whisper.cpp/models";
            let mut models = vec![];
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if let Some(fname) = path.file_name().and_then(|n| n.to_str()) {
                        // Only ggml model files, not VAD or test models
                        if fname.starts_with("ggml-") && fname.ends_with(".bin")
                            && !fname.contains("silero") && !fname.contains("for-tests")
                        {
                            models.push(fname.to_string());
                        }
                    }
                }
            }
            models.sort();
            Ok(models)
        }
        "Basalt" => {
            let dir = "/home/dylan/basalt/models";
            let mut models = vec![];
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if let Some(fname) = path.file_name().and_then(|n| n.to_str()) {
                        if fname.ends_with(".basalt") {
                            models.push(fname.to_string());
                        }
                    }
                }
            }
            models.sort();
            Ok(models)
        }
        "Ollama" => {
            // Try querying the running ollama first
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(3))
                .build()
                .map_err(|e| e.to_string())?;
            match client.get("http://127.0.0.1:11434/api/tags").send().await {
                Ok(resp) => {
                    let data: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
                    let models: Vec<String> = data["models"].as_array().map(|arr| {
                        arr.iter().filter_map(|m| m["name"].as_str()).map(|s| s.to_string()).collect()
                    }).unwrap_or_default();
                    Ok(models)
                }
                Err(_) => {
                    // Fallback: scan local manifests directory
                    let base = "/home/dylan/.ollama/models/manifests/registry.ollama.ai/library";
                    let mut models = vec![];
                    if let Ok(libs) = std::fs::read_dir(base) {
                        for lib in libs.flatten() {
                            if let Ok(tags) = std::fs::read_dir(lib.path()) {
                                for tag in tags.flatten() {
                                    let name = lib.file_name().to_string_lossy().to_string();
                                    let tag_str = tag.file_name().to_string_lossy().to_string();
                                    models.push(format!("{}:{}", name, tag_str));
                                }
                            }
                        }
                    }
                    models.sort();
                    Ok(models)
                }
            }
        }
        _ => Err(format!("Unknown server: {name}")),
    }
}

/// Get the currently active model for a server (from its process cmdline or config).
#[tauri::command]
pub async fn get_server_model(name: String) -> Result<Option<String>, String> {
    // Custom server: return the saved model name
    if name == "Custom" {
        return Ok(load_custom_config().and_then(|c| c.model));
    }
    match name.as_str() {
        "Whisper" => {
            // Read from the running process cmdline
            if let Some(pid) = find_pid_by_port(8178) {
                if let Ok(cmdline) = std::fs::read_to_string(format!("/proc/{pid}/cmdline")) {
                    let args: Vec<&str> = cmdline.split('\0').filter(|s| !s.is_empty()).collect();
                    if let Some(pos) = args.iter().position(|a| *a == "-m") {
                        if let Some(model_path) = args.get(pos + 1) {
                            return Ok(model_path.rsplit('/').next().map(|s| s.to_string()));
                        }
                    }
                }
            }
            // Fallback: check what the config would use
            Ok(Some("ggml-medium.en.bin".to_string()))
        }
        "Basalt" => {
            // Read from the active config file (or the first discovered one)
            if let Ok(config_path) = resolve_basalt_config() {
                if let Ok(content) = std::fs::read_to_string(&config_path) {
                    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&content) {
                        if let Some(model) = json["models"][0]["model"].as_str() {
                            return Ok(model.rsplit('/').next().map(|s| s.to_string()));
                        }
                    }
                }
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

/// Switch the model for a server: stop it if running, update config/args, restart.
#[tauri::command]
pub async fn switch_server_model(
    state: tauri::State<'_, ServerState>,
    name: String,
    model: String,
    config_file: Option<String>,
) -> Result<ServerStatus, String> {
    // Custom server: just persist the model name in the config
    if name == "Custom" {
        let mut cfg = load_custom_config().ok_or("Custom server is not configured")?;
        cfg.model = Some(model);
        save_custom_config(&cfg)?;
        let running = probe(&cfg.url).await;
        return Ok(ServerStatus {
            name,
            running,
            url: cfg.url,
            pid: None,
            started_by: "external".to_string(),
            status_message: if running { "Running".to_string() } else { "Stopped".to_string() },
        });
    }
    match name.as_str() {
        "Whisper" => {
            // Stop if running
            let _ = stop_server(state.clone(), name.clone()).await;
            // Small delay to let port free up
            tokio::time::sleep(Duration::from_millis(500)).await;
            // Start with the new model
            start_server_with_model(state, name, &model).await
        }
        "Basalt" => {
            // Resolve which config file to update: an explicitly selected one, or the active config.
            let config_path = match config_file {
                Some(ref filename) => {
                    // Reject path traversal — only plain filenames are allowed.
                    if filename.is_empty() || filename.contains('/') || filename.contains("..") {
                        return Err(format!("Invalid config filename: {filename}"));
                    }
                    let path = format!("{BASALT_DIR}/{filename}");
                    if !std::path::Path::new(&path).is_file() {
                        return Err(format!(
                            "Basalt config not found: {path}. Available configs: {:?}",
                            discover_basalt_configs()
                        ));
                    }
                    path
                }
                None => resolve_basalt_config()?,
            };
            let content = std::fs::read_to_string(&config_path)
                .map_err(|e| basalt_read_error(&config_path, e))?;
            let mut json: serde_json::Value = serde_json::from_str(&content)
                .map_err(|e| format!("Cannot parse Basalt config at {config_path}: {e}. Expected: JSON file with {{\"models\": [{{\"model\": \"models/YourModel.basalt\", ...}}]}}"))?;
            json["models"][0]["model"] = serde_json::Value::String(format!("models/{model}"));
            std::fs::write(&config_path, serde_json::to_string_pretty(&json).unwrap())
                .map_err(|e| format!("Cannot write Basalt config at {config_path}: {e}"))?;
            // Keep the active-config tracker in sync with the config we just switched.
            set_active_basalt_config(&config_path)?;
            // Stop if running
            let _ = stop_server(state.clone(), name.clone()).await;
            tokio::time::sleep(Duration::from_millis(500)).await;
            // Start with updated config
            start_server(state, name).await
        }
        _ => Err(format!("Model switching not supported for {name}")),
    }
}

/// Internal: start whisper with a specific model file.
async fn start_server_with_model(
    state: tauri::State<'_, ServerState>,
    name: String,
    model: &str,
) -> Result<ServerStatus, String> {
    let url = "http://127.0.0.1:8178";
    let model_path = format!("/home/dylan/src/whisper.cpp/models/{model}");

    let mut command = Command::new("/home/dylan/src/whisper.cpp/build/bin/whisper-server");
    command.args([
        "-m", &model_path,
        "--host", "127.0.0.1", "--port", "8178", "-t", "8", "--no-gpu",
        "--vad",
        "-vm", "/home/dylan/src/whisper.cpp/models/ggml-silero-v6.2.0.bin",
        "-vspd", "250", "-vsd", "500", "-vmsd", "8",
    ]);
    command.env_remove("LD_LIBRARY_PATH");
    command.env_remove("CARGO_MANIFEST_PATH");

    let log_path = format!("/tmp/proverb-{name}-server.log");
    let log_file = std::fs::File::create(&log_path)
        .unwrap_or_else(|_| std::fs::File::create("/tmp/proverb-server.log").unwrap());
    let log_copy = log_file.try_clone().ok();
    let child = command
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_copy.unwrap_or_else(|| std::fs::File::create("/dev/null").unwrap())))
        .spawn()
        .map_err(|e| format!("Failed to spawn {name}: {e}"))?;
    let pid = child.id();

    state.processes.lock().unwrap().insert(name.clone(), ServerProcess { child, url: url.to_string() });

    Ok(ServerStatus {
        name,
        running: true,
        url: url.to_string(),
        pid: Some(pid),
        status_message: "Starting...".to_string(),
        started_by: "proverb".to_string(),
    })
}

/// Download a new model for a server with progress reporting.
#[tauri::command]
pub async fn download_server_model(app: tauri::AppHandle, name: String, model: String) -> Result<String, String> {
    match name.as_str() {
        "Ollama" => {
            use tauri::Emitter;
            use tokio::io::{AsyncBufReadExt, BufReader};

            // If the model name contains a "/" it's a HuggingFace GGUF import
            if model.contains('/') {
                return download_hf_gguf_to_ollama(app, &model).await;
            }

            let _ = app.emit("download-progress", serde_json::json!({
                "server": name, "model": model, "phase": "pulling", "message": "Starting pull..."
            }));
            let mut child = tokio::process::Command::new("ollama")
                .args(["pull", &model])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| format!("Failed to run ollama pull: {e}"))?;

            let stdout = child.stdout.take().unwrap();
            let stderr = child.stderr.take().unwrap();
            let mut reader = BufReader::new(stdout);
            let mut err_reader = BufReader::new(stderr);
            let mut err_output = String::new();

            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) => break,
                    Ok(_) => {
                        let trimmed = line.trim().to_string();
                        if !trimmed.is_empty() {
                            let _ = app.emit("download-progress", serde_json::json!({
                                "server": name, "model": model, "phase": "pulling",
                                "message": trimmed
                            }));
                        }
                    }
                    Err(_) => break,
                }
            }

            let mut err_line = String::new();
            loop {
                err_line.clear();
                match err_reader.read_line(&mut err_line).await {
                    Ok(0) => break,
                    Ok(_) => err_output.push_str(&err_line),
                    Err(_) => break,
                }
            }

            let status = child.wait().await.map_err(|e| e.to_string())?;
            if status.success() {
                let _ = app.emit("download-progress", serde_json::json!({
                    "server": name, "model": model, "phase": "done", "message": format!("Pulled {model} successfully")
                }));
                Ok(format!("Pulled {model}"))
            } else {
                Err(format!("ollama pull failed: {}", err_output.trim()))
            }
        }
        "Whisper" => {
            use tauri::Emitter;
            let url = format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{model}");
            let dest = format!("/home/dylan/src/whisper.cpp/models/{model}");
            if std::path::Path::new(&dest).exists() {
                return Ok(format!("{model} already exists"));
            }
            let _ = app.emit("download-progress", serde_json::json!({
                "server": name, "model": model, "phase": "connecting", "message": "Connecting to HuggingFace..."
            }));
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(600))
                .build()
                .map_err(|e| e.to_string())?;
            let resp = client.get(&url).send().await
                .map_err(|e| format!("Download failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}: {url}", resp.status()));
            }
            let total = resp.content_length().unwrap_or(0);
            let _ = app.emit("download-progress", serde_json::json!({
                "server": name, "model": model, "phase": "downloading", "message": format!("Downloading {} ({} MB)...", model, total / 1_000_000),
                "total": total, "downloaded": 0
            }));
            let mut downloaded: u64 = 0;
            let mut file = std::fs::File::create(&dest).map_err(|e| format!("Create file failed: {e}"))?;
            use std::io::Write;
            let mut stream = resp.bytes_stream();
            use futures::StreamExt;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|e| format!("Stream error: {e}"))?;
                std::io::Write::write_all(&mut file, &chunk).map_err(|e| format!("Write failed: {e}"))?;
                downloaded += chunk.len() as u64;
                let pct = if total > 0 { (downloaded * 100 / total) } else { 0 };
                let _ = app.emit("download-progress", serde_json::json!({
                    "server": name, "model": model, "phase": "downloading",
                    "message": format!("{} / {} MB ({}%)", downloaded / 1_000_000, total / 1_000_000, pct),
                    "total": total, "downloaded": downloaded
                }));
            }
            let _ = app.emit("download-progress", serde_json::json!({
                "server": name, "model": model, "phase": "done", "message": format!("Downloaded {model} ({} MB)", downloaded / 1_000_000)
            }));
            Ok(format!("Downloaded {model} ({} MB)", downloaded / 1_000_000))
        }
        "Basalt" => {
            use tauri::Emitter;
            // model format is "owner/filename.basalt" — save just the filename
            let filename = model.split('/').last().unwrap_or(&model);
            let dest = format!("/home/dylan/basalt/models/{filename}");
            if std::path::Path::new(&dest).exists() {
                return Ok(format!("{filename} already exists"));
            }
            let _ = app.emit("download-progress", serde_json::json!({
                "server": name, "model": model, "phase": "catalog", "message": "Looking up model in catalog..."
            }));
            let models = fetch_basalt_models().await?;
            let info = models.iter().find(|m| m.name == model)
                .ok_or_else(|| format!("Model '{model}' not found in Basalt catalog"))?;
            let url = info.download_url.as_ref()
                .ok_or_else(|| format!("No download URL for {model}"))?;
            let _ = app.emit("download-progress", serde_json::json!({
                "server": name, "model": model, "phase": "connecting", "message": "Connecting to HuggingFace..."
            }));
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(1800))
                .build()
                .map_err(|e| e.to_string())?;
            let resp = client.get(url).send().await
                .map_err(|e| format!("Download failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}: {url}", resp.status()));
            }
            let total = resp.content_length().unwrap_or(0);
            let _ = app.emit("download-progress", serde_json::json!({
                "server": name, "model": model, "phase": "downloading",
                "message": format!("Downloading {} ({} MB)...", model, total / 1_000_000),
                "total": total, "downloaded": 0
            }));
            let mut downloaded: u64 = 0;
            let mut file = std::fs::File::create(&dest).map_err(|e| format!("Create file failed: {e}"))?;
            use std::io::Write;
            let mut stream = resp.bytes_stream();
            use futures::StreamExt;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|e| format!("Stream error: {e}"))?;
                std::io::Write::write_all(&mut file, &chunk).map_err(|e| format!("Write failed: {e}"))?;
                downloaded += chunk.len() as u64;
                let pct = if total > 0 { (downloaded * 100 / total) } else { 0 };
                let _ = app.emit("download-progress", serde_json::json!({
                    "server": name, "model": model, "phase": "downloading",
                    "message": format!("{} / {} MB ({}%)", downloaded / 1_000_000, total / 1_000_000, pct),
                    "total": total, "downloaded": downloaded
                }));
            }
            let _ = app.emit("download-progress", serde_json::json!({
                "server": name, "model": model, "phase": "done", "message": format!("Downloaded {model} ({} MB)", downloaded / 1_000_000)
            }));
            Ok(format!("Downloaded {model} ({} MB)", downloaded / 1_000_000))
        }
        _ => Err(format!("Unknown server: {name}")),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub name: String,
    pub quant: String,
    pub size: String,
    pub vram: String,
    pub source: String,
    pub downloads: Option<u64>,
    pub download_url: Option<String>,
    pub download_repo: Option<String>,
    pub download_file: Option<String>,
}

/// Download a GGUF from HuggingFace and import it into Ollama via Modelfile.
async fn download_hf_gguf_to_ollama(app: tauri::AppHandle, model: &str) -> Result<String, String> {
    use tauri::Emitter;
    use futures::StreamExt;
    use std::io::Write;

    // model format: "repo-name/filename.gguf" — we need to find the full repo
    let parts: Vec<&str> = model.splitn(2, '/').collect();
    if parts.len() != 2 {
        return Err(format!("Invalid HuggingFace model reference: {model}"));
    }
    let display_name = parts[0];
    let filename = parts[1];

    // Find the download URL from the catalog
    let _ = app.emit("download-progress", serde_json::json!({
        "server": "Ollama", "model": model, "phase": "catalog", "message": "Looking up model..."
    }));
    let catalog = fetch_hf_gguf_models().await?;
    let info = catalog.iter().find(|m| m.name == model)
        .ok_or_else(|| format!("Model '{model}' not found in HuggingFace GGUF catalog"))?;
    let url = info.download_url.as_ref()
        .ok_or_else(|| format!("No download URL for {model}"))?;
    let repo = info.download_repo.as_deref().unwrap_or(display_name);

    let _ = app.emit("download-progress", serde_json::json!({
        "server": "Ollama", "model": model, "phase": "connecting", "message": "Connecting to HuggingFace..."
    }));

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(1800))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client.get(url).send().await
        .map_err(|e| format!("Download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}: {url}", resp.status()));
    }

    let total = resp.content_length().unwrap_or(0);
    let _ = app.emit("download-progress", serde_json::json!({
        "server": "Ollama", "model": model, "phase": "downloading",
        "message": format!("Downloading GGUF ({} MB)...", total / 1_000_000),
        "total": total, "downloaded": 0
    }));

    // Download to temp file
    let tmp_dir = std::env::temp_dir();
    let gguf_path = tmp_dir.join(filename);
    let gguf_str = gguf_path.to_string_lossy().to_string();
    let mut downloaded: u64 = 0;
    let mut file = std::fs::File::create(&gguf_path).map_err(|e| format!("Create file failed: {e}"))?;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Stream error: {e}"))?;
        std::io::Write::write_all(&mut file, &chunk).map_err(|e| format!("Write failed: {e}"))?;
        downloaded += chunk.len() as u64;
        let pct = if total > 0 { (downloaded * 100 / total) } else { 0 };
        let _ = app.emit("download-progress", serde_json::json!({
            "server": "Ollama", "model": model, "phase": "downloading",
            "message": format!("{} / {} MB ({}%)", downloaded / 1_000_000, total / 1_000_000, pct),
            "total": total, "downloaded": downloaded
        }));
    }
    drop(file);

    // Create Modelfile and import into Ollama
    let _ = app.emit("download-progress", serde_json::json!({
        "server": "Ollama", "model": model, "phase": "importing", "message": "Importing into Ollama..."
    }));

    let modelfile_content = format!("FROM {gguf_str}\n");
    let modelfile_path = tmp_dir.join(format!("Modelfile-{}", display_name.replace('/', "_")));
    std::fs::write(&modelfile_path, &modelfile_content).map_err(|e| format!("Write Modelfile failed: {e}"))?;

    // Use the display name as the ollama model name (sanitized)
    let ollama_name = display_name.to_lowercase().replace(' ', "-");
    let output = tokio::process::Command::new("ollama")
        .args(["create", &ollama_name, "-f", modelfile_path.to_str().unwrap()])
        .output()
        .await
        .map_err(|e| format!("Failed to run ollama create: {e}"))?;

    // Clean up temp files
    let _ = std::fs::remove_file(&gguf_path);
    let _ = std::fs::remove_file(&modelfile_path);

    if output.status.success() {
        let _ = app.emit("download-progress", serde_json::json!({
            "server": "Ollama", "model": model, "phase": "done",
            "message": format!("Imported as '{ollama_name}' — ready to use")
        }));
        Ok(format!("Imported {model} as '{ollama_name}'"))
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("ollama create failed: {stderr}"))
    }
}

/// Fetch available models for download from remote sources.
#[tauri::command]
pub async fn fetch_available_models(name: String) -> Result<Vec<ModelInfo>, String> {
    let mut models = vec![];
    match name.as_str() {
        "Ollama" => {
            let mut ollama = fetch_ollama_models().await.unwrap_or_default();
            models.append(&mut ollama);
            // Also include popular GGUF models from HuggingFace (importable into Ollama)
            let hf = fetch_hf_gguf_models().await.unwrap_or_default();
            models.extend(hf);
        }
        "Whisper" => {
            models = whisper_model_list();
        }
        "Basalt" => {
            let mut basalt = fetch_basalt_models().await.unwrap_or_default();
            models.append(&mut basalt);
        }
        // Custom server: models come from its own endpoint, not a catalog
        "Custom" => return Err("Custom server models are fetched from its URL".to_string()),
        _ => return Err(format!("Unknown server: {name}")),
    }
    Ok(models)
}

/// Search HuggingFace for popular GGUF models that can be imported into Ollama.
async fn fetch_hf_gguf_models() -> Result<Vec<ModelInfo>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;

    // Search for popular GGUF models
    let resp = client.get("https://huggingface.co/api/models?pipeline_tag=text-generation&library=gguf&sort=downloads&direction=-1&limit=30")
        .send().await
        .map_err(|e| format!("Failed to fetch HF GGUF models: {e}"))?;
    let data: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;

    let mut models = vec![];
    if let Some(arr) = data.as_array() {
        for m in arr {
            let id = m["id"].as_str().unwrap_or("");
            let downloads = m["downloads"].as_u64().unwrap_or(0);
            if downloads < 10000 { continue; }

            // Get files to find GGUF files
            if let Ok(fr) = client.get(format!("https://huggingface.co/api/models/{id}")).send().await {
                if let Ok(fd) = fr.json::<serde_json::Value>().await {
                    if let Some(siblings) = fd["siblings"].as_array() {
                        for s in siblings {
                            let fname = s["rfilename"].as_str().unwrap_or("");
                            if fname.ends_with(".gguf") {
                                // Extract quant info from filename
                                let quant = if fname.contains("Q4_K_M") { "Q4_K_M" }
                                    else if fname.contains("Q5_K_M") { "Q5_K_M" }
                                    else if fname.contains("Q6_K") { "Q6_K" }
                                    else if fname.contains("Q8_0") { "Q8_0" }
                                    else if fname.contains("IQ3") { "IQ3" }
                                    else if fname.contains("FP16") { "FP16" }
                                    else { "GGUF" };
                                let url = format!("https://huggingface.co/{id}/resolve/main/{fname}");
                                // Use repo name as the model name for display
                                let display_name = id.split('/').last().unwrap_or(id);
                                models.push(ModelInfo {
                                    name: format!("{display_name}/{fname}"),
                                    quant: quant.to_string(),
                                    size: "".to_string(),
                                    vram: "".to_string(),
                                    source: "huggingface (gguf)".to_string(),
                                    downloads: Some(downloads),
                                    download_url: Some(url),
                                    download_repo: Some(id.to_string()),
                                    download_file: Some(fname.to_string()),
                                });
                                break; // Only take the first GGUF file per repo
                            }
                        }
                    }
                }
            }
            if models.len() >= 20 { break; }
        }
    }
    Ok(models)
}

async fn fetch_ollama_models() -> Result<Vec<ModelInfo>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;

    // Scrape popular models from ollama.com/library
    let resp = client.get("https://ollama.com/library?page=1&sort=popular")
        .send().await
        .map_err(|e| format!("Failed to fetch Ollama library: {e}"))?;
    let html = resp.text().await.map_err(|e| e.to_string())?;

    // Extract model names from href="/library/<name>" patterns
    let mut models = vec![];
    let mut seen = std::collections::HashSet::new();
    let prefix = "href=\"/library/";
    let mut search_from = 0;
    while let Some(start) = html[search_from..].find(prefix) {
        let abs_start = search_from + start + prefix.len();
        if let Some(end) = html[abs_start..].find('"') {
            let model_name = &html[abs_start..abs_start + end];
            search_from = abs_start + end;
            if model_name.is_empty() || seen.contains(model_name) { continue; }
            seen.insert(model_name.to_string());
            // Skip embedding models
            if model_name.contains("embed") || model_name.contains("bge") { continue; }
            models.push(ModelInfo {
                name: format!("{model_name}:latest"),
                quant: "Q4_K_M".to_string(),
                size: "".to_string(),
                vram: "".to_string(),
                source: "ollama".to_string(),
                downloads: None,
                download_url: None,
                download_repo: None,
                download_file: None,
            });
            if models.len() >= 50 { break; }
        } else {
            break;
        }
    }

    // For models we know sizes of, fill in details
    let known: HashMap<&str, (&str, &str, &str)> = HashMap::from([
        ("llama3.2:latest", ("1B/3B", "1.3 GB", "~2 GB")),
        ("llama3.1:latest", ("8B", "4.7 GB", "~5.5 GB")),
        ("qwen3:latest", ("4B/8B/14B", "2.5 GB", "~3 GB")),
        ("qwen2.5:latest", ("3B/7B/14B", "1.9 GB", "~2.5 GB")),
        ("mistral:latest", ("7B", "4.1 GB", "~5 GB")),
        ("gemma3:latest", ("4B/12B", "3.3 GB", "~4 GB")),
        ("deepseek-r1:latest", ("7B", "4.7 GB", "~5.5 GB")),
        ("phi4:latest", ("14B", "9.1 GB", "~10 GB")),
        ("codellama:latest", ("7B", "3.8 GB", "~4.5 GB")),
    ]);

    for m in &mut models {
        if let Some((params, size, vram)) = known.get(m.name.as_str()) {
            m.quant = params.to_string();
            m.size = size.to_string();
            m.vram = vram.to_string();
        }
    }

    // Add known models that may not be in the top 50 by popularity
    let extra_models = vec![
        ("lfm3-audio:latest", "audio"),
        ("lfm3-omni:latest", "audio"),
        ("d1-omni:latest", "video"),
        ("minicpm-v:latest", "image"),
        ("dolphin3:latest", "text"),
        ("llama2-uncensored:latest", "text"),
        ("wizardlm-uncensored:latest", "text"),
    ];
    for (name, _) in &extra_models {
        if !seen.contains(&name.split(':').next().unwrap().to_string()) {
            models.push(ModelInfo {
                name: name.to_string(),
                quant: "Q4_K_M".to_string(),
                size: "".to_string(),
                vram: "".to_string(),
                source: "ollama".to_string(),
                downloads: None,
                download_url: None,
                download_repo: None,
                download_file: None,
            });
        }
    }

    Ok(models)
}

fn whisper_model_list() -> Vec<ModelInfo> {
    vec![
        ModelInfo { name: "ggml-tiny.bin".into(), quant: "F16".into(), size: "75 MB".into(), vram: "~200 MB".into(), source: "huggingface".into(), downloads: None, download_url: Some("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.bin".into()), download_repo: None, download_file: None },
        ModelInfo { name: "ggml-tiny.en.bin".into(), quant: "F16".into(), size: "75 MB".into(), vram: "~200 MB".into(), source: "huggingface".into(), downloads: None, download_url: Some("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.en.bin".into()), download_repo: None, download_file: None },
        ModelInfo { name: "ggml-base.bin".into(), quant: "F16".into(), size: "142 MB".into(), vram: "~400 MB".into(), source: "huggingface".into(), downloads: None, download_url: Some("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin".into()), download_repo: None, download_file: None },
        ModelInfo { name: "ggml-base.en.bin".into(), quant: "F16".into(), size: "142 MB".into(), vram: "~400 MB".into(), source: "huggingface".into(), downloads: None, download_url: Some("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.en.bin".into()), download_repo: None, download_file: None },
        ModelInfo { name: "ggml-small.bin".into(), quant: "F16".into(), size: "466 MB".into(), vram: "~1 GB".into(), source: "huggingface".into(), downloads: None, download_url: Some("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.bin".into()), download_repo: None, download_file: None },
        ModelInfo { name: "ggml-small.en.bin".into(), quant: "F16".into(), size: "466 MB".into(), vram: "~1 GB".into(), source: "huggingface".into(), downloads: None, download_url: Some("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.en.bin".into()), download_repo: None, download_file: None },
        ModelInfo { name: "ggml-medium.bin".into(), quant: "F16".into(), size: "1.5 GB".into(), vram: "~2.5 GB".into(), source: "huggingface".into(), downloads: None, download_url: Some("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-medium.bin".into()), download_repo: None, download_file: None },
        ModelInfo { name: "ggml-medium.en.bin".into(), quant: "F16".into(), size: "1.5 GB".into(), vram: "~2.5 GB".into(), source: "huggingface".into(), downloads: None, download_url: Some("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-medium.en.bin".into()), download_repo: None, download_file: None },
        ModelInfo { name: "ggml-large-v3.bin".into(), quant: "F16".into(), size: "2.9 GB".into(), vram: "~4 GB".into(), source: "huggingface".into(), downloads: None, download_url: Some("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3.bin".into()), download_repo: None, download_file: None },
        ModelInfo { name: "ggml-large-v3-turbo.bin".into(), quant: "F16".into(), size: "1.5 GB".into(), vram: "~3 GB".into(), source: "huggingface".into(), downloads: None, download_url: Some("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo.bin".into()), download_repo: None, download_file: None },
    ]
}

async fn fetch_basalt_models() -> Result<Vec<ModelInfo>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client.get("https://huggingface.co/api/models?search=basalt&sort=downloads&limit=25")
        .send().await
        .map_err(|e| format!("Failed to fetch Basalt models: {e}"))?;
    let data: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;

    let mut models = vec![];
    if let Some(arr) = data.as_array() {
        for m in arr {
            let id = m["id"].as_str().unwrap_or("");
            let downloads = m["downloads"].as_u64().unwrap_or(0);
            if downloads < 10000 { continue; }

            // Get files to find .basalt files
            let files_resp = client.get(format!("https://huggingface.co/api/models/{id}"))
                .send().await;
            if let Ok(fr) = files_resp {
                if let Ok(fd) = fr.json::<serde_json::Value>().await {
                    if let Some(siblings) = fd["siblings"].as_array() {
                        for s in siblings {
                            let fname = s["rfilename"].as_str().unwrap_or("");
                            if fname.ends_with(".basalt") {
                                let quant = if fname.contains("NVFP4") { "NVFP4" }
                                    else if fname.contains("MXFP8") { "MXFP8" }
                                    else if fname.contains("Q4") { "Q4" }
                                    else { "unknown" };
                                let url = format!("https://huggingface.co/{id}/resolve/main/{fname}");
                                let owner = id.split('/').next().unwrap_or("");
                                models.push(ModelInfo {
                                    name: format!("{owner}/{fname}"),
                                    quant: quant.to_string(),
                                    size: "".to_string(),
                                    vram: "".to_string(),
                                    source: "huggingface".to_string(),
                                    downloads: Some(downloads),
                                    download_url: Some(url),
                                    download_repo: Some(id.to_string()),
                                    download_file: Some(fname.to_string()),
                                });
                            }
                        }
                    }
                }
            }
            if models.len() >= 15 { break; }
        }
    }

    Ok(models)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BasaltConfig {
    pub vision: String,
    #[serde(rename = "kv-pool")]
    pub kv_pool: String,
    pub kv: String,
    #[serde(rename = "max-context")]
    pub max_context: u32,
    #[serde(rename = "max-running")]
    pub max_running: u32,
    #[serde(rename = "ple-io")]
    pub ple_io: String,
    pub gpu: u32,
}

/// Get the server config for editing.
#[tauri::command]
pub async fn get_server_config(name: String) -> Result<serde_json::Value, String> {
    match name.as_str() {
        "Basalt" => {
            let config_path = resolve_basalt_config()?;
            let content = std::fs::read_to_string(&config_path)
                .map_err(|e| basalt_read_error(&config_path, e))?;
            let json: serde_json::Value = serde_json::from_str(&content)
                .map_err(|e| format!("Cannot parse Basalt config at {config_path}: {e}. Expected: JSON file with {{\"models\": [{{\"model\": \"models/YourModel.basalt\", ...}}]}}"))?;
            // Flatten the first model's settings for the UI
            let model = &json["models"][0];
            Ok(serde_json::json!({
                "vision": model["vision"].as_str().unwrap_or("dynamic"),
                "kvPool": model["kv-pool"].as_str().unwrap_or("on"),
                "kv": model["kv"].as_str().unwrap_or("int8"),
                "maxContext": model["max-context"].as_u64().unwrap_or(262144),
                "maxRunning": model["max-running"].as_u64().unwrap_or(5),
                "pleIo": model["ple-io"].as_str().unwrap_or("direct"),
                "gpu": model["gpu"].as_u64().unwrap_or(0),
            }))
        }
        _ => Err(format!("Config editing not supported for {name}")),
    }
}

/// Save the server config.
#[tauri::command]
pub async fn save_server_config(name: String, config: serde_json::Value) -> Result<String, String> {
    match name.as_str() {
        "Basalt" => {
            let config_path = resolve_basalt_config()?;
            apply_basalt_config(&config_path, &config_path, &config)
        }
        _ => Err(format!("Config editing not supported for {name}")),
    }
}

/// Save the server config as a NEW file (does not overwrite the active config).
/// `new_filename` must start with "basalt_config" and end with ".json".
#[tauri::command]
pub async fn save_server_config_as_new(name: String, config: serde_json::Value, new_filename: String) -> Result<String, String> {
    match name.as_str() {
        "Basalt" => {
            // Validate the filename
            if !new_filename.starts_with("basalt_config") || !new_filename.ends_with(".json") {
                return Err(format!("Invalid config filename \"{new_filename}\" — must start with 'basalt_config' and end with '.json'"));
            }
            if new_filename.contains('/') || new_filename.contains("..") {
                return Err("Invalid config filename — no path separators allowed".to_string());
            }
            let new_path = format!("{BASALT_DIR}/{new_filename}");
            if std::path::Path::new(&new_path).exists() {
                return Err(format!("Config file \"{new_filename}\" already exists — choose a different name"));
            }
            // Read the currently active config as the base, apply edits, write to new path
            let source_path = resolve_basalt_config()?;
            apply_basalt_config(&source_path, &new_path, &config)?;
            // Set the new config as active
            set_active_basalt_config(&new_path)?;
            Ok(new_filename)
        }
        _ => Err(format!("Config editing not supported for {name}")),
    }
}

/// Helper: apply config values to a Basalt JSON file.
/// Reads the base from `source_path` and writes to `dest_path`.
fn apply_basalt_config(source_path: &str, dest_path: &str, config: &serde_json::Value) -> Result<String, String> {
    let content = std::fs::read_to_string(source_path)
        .map_err(|e| basalt_read_error(source_path, e))?;
    let mut json: serde_json::Value = serde_json::from_str(&content)
        .map_err(|e| format!("Cannot parse Basalt config at {source_path}: {e}. Expected: JSON file with {{\"models\": [{{\"model\": \"models/YourModel.basalt\", ...}}]}}"))?;

    json["models"][0]["vision"] = serde_json::Value::String(
        config["vision"].as_str().unwrap_or("dynamic").to_string()
    );
    json["models"][0]["kv-pool"] = serde_json::Value::String(
        config["kvPool"].as_str().unwrap_or("on").to_string()
    );
    json["models"][0]["kv"] = serde_json::Value::String(
        config["kv"].as_str().unwrap_or("int8").to_string()
    );
    json["models"][0]["max-context"] = serde_json::Value::Number(
        config["maxContext"].as_u64().unwrap_or(262144).into()
    );
    json["models"][0]["max-running"] = serde_json::Value::Number(
        config["maxRunning"].as_u64().unwrap_or(5).into()
    );
    json["models"][0]["ple-io"] = serde_json::Value::String(
        config["pleIo"].as_str().unwrap_or("direct").to_string()
    );
    json["models"][0]["gpu"] = serde_json::Value::Number(
        config["gpu"].as_u64().unwrap_or(0).into()
    );

    std::fs::write(dest_path, serde_json::to_string_pretty(&json).unwrap())
        .map_err(|e| format!("Cannot write Basalt config at {dest_path}: {e}"))?;
    Ok("Config saved".to_string())
}

/// List available Basalt config file names (not full paths).
#[tauri::command]
pub async fn list_basalt_configs() -> Result<Vec<String>, String> {
    Ok(discover_basalt_configs()
        .into_iter()
        .filter_map(|p| {
            std::path::Path::new(&p)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
        })
        .collect())
}

/// A Basalt config file paired with the model it currently points at.
#[derive(Serialize)]
pub struct BasaltConfigModel {
    pub config_file: String, // filename only, e.g. "basalt_config_qwen4.json"
    pub model: String,       // e.g. "Qwen4-35B-A3B-NVFP4.basalt"
    pub alias: String,       // e.g. "qwen4"
}

/// List each discovered Basalt config file with its models[0] model and alias.
#[tauri::command]
pub async fn get_basalt_config_models() -> Result<Vec<BasaltConfigModel>, String> {
    let mut out = Vec::new();
    for path in discover_basalt_configs() {
        let config_file = match std::path::Path::new(&path).file_name() {
            Some(n) => n.to_string_lossy().to_string(),
            None => continue,
        };
        let content = std::fs::read_to_string(&path)
            .map_err(|e| basalt_read_error(&path, e))?;
        let json: serde_json::Value = serde_json::from_str(&content)
            .map_err(|e| format!("Cannot parse Basalt config at {path}: {e}. Expected: JSON file with {{\"models\": [{{\"model\": \"models/YourModel.basalt\", ...}}]}}"))?;
        let model = json["models"][0]["model"]
            .as_str()
            .unwrap_or_default()
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_string();
        let alias = json["models"][0]["alias"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        out.push(BasaltConfigModel {
            config_file,
            model,
            alias,
        });
    }
    Ok(out)
}

/// Get the active Basalt config filename (falls back to the first discovered).
#[tauri::command]
pub async fn get_active_basalt_config_name() -> Result<Option<String>, String> {
    Ok(resolve_basalt_config().ok().and_then(|p| {
        std::path::Path::new(&p)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
    }))
}

/// Set the active Basalt config to the given filename in /home/dylan/basalt/.
#[tauri::command]
pub async fn set_basalt_config(filename: String) -> Result<String, String> {
    // Reject path traversal — only plain filenames are allowed.
    if filename.is_empty() || filename.contains('/') || filename.contains("..") {
        return Err(format!("Invalid config filename: {filename}"));
    }
    let path = format!("{BASALT_DIR}/{filename}");
    if !std::path::Path::new(&path).is_file() {
        return Err(format!(
            "Basalt config not found: {path}. Available configs: {:?}",
            discover_basalt_configs()
        ));
    }
    set_active_basalt_config(&path)?;
    Ok(path)
}

/// Get the custom server config (url, api key, model).
#[tauri::command]
pub async fn get_custom_server_config() -> Result<CustomServerConfig, String> {
    Ok(load_custom_config().unwrap_or_default())
}

/// Resolve a chat server (Basalt, Ollama, Custom) into the settings needed to
/// send chat completions: base URL, model id, and optional API key.
/// Whisper is excluded — it is a speech-to-text server, not a chat model server.
#[tauri::command]
pub async fn resolve_chat_server(name: String) -> Result<serde_json::Value, String> {
    match name.as_str() {
        "Basalt" => {
            // Try querying the running Basalt server for its active model first.
            let model = {
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(3))
                    .build()
                    .map_err(|e| e.to_string())?;
                match client.get("http://127.0.0.1:8080/v1/models").send().await {
                    Ok(resp) if resp.status().is_success() => {
                        let data: serde_json::Value = resp.json().await.unwrap_or_default();
                        data["data"].as_array()
                            .and_then(|arr| arr.first())
                            .and_then(|m| m["id"].as_str())
                            .map(|s| s.to_string())
                    }
                    _ => None,
                }
            };
            let model = model.ok_or("Basalt has no model configured — start Basalt or select a model")?;
            // Also grab the model's context window when the server reports it.
            let ctx = {
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(3))
                    .build()
                    .ok();
                match client {
                    Some(c) => match c.get("http://127.0.0.1:8080/v1/models").send().await {
                        Ok(resp) if resp.status().is_success() => {
                            let data: serde_json::Value = resp.json().await.unwrap_or_default();
                            data["data"].as_array()
                                .and_then(|arr| arr.first())
                                .and_then(|m| m["meta"]["n_ctx"].as_u64())
                        }
                        _ => None,
                    },
                    None => None,
                }
            };
            Ok(serde_json::json!({
                "base_url": "http://127.0.0.1:8080",
                "model_id": model,
                "api_key": null,
                "context_window": ctx,
            }))
        }
        "Ollama" => {
            // get_server_model has no Ollama branch; pick the first installed model
            let models = list_server_models("Ollama".to_string()).await?;
            let model = models
                .into_iter()
                .next()
                .ok_or("Ollama has no models installed")?;
            Ok(serde_json::json!({
                "base_url": "http://127.0.0.1:11434",
                "model_id": model,
                "api_key": null,
                "context_window": null,
            }))
        }
        "Custom" => {
            let cfg = load_custom_config().ok_or("Custom server is not configured")?;
            if cfg.url.trim().is_empty() {
                return Err("Custom server URL is not set".to_string());
            }
            let model = cfg.model.ok_or("Custom server has no model configured")?;
            Ok(serde_json::json!({
                "base_url": cfg.url,
                "model_id": model,
                "api_key": cfg.api_key,
                "context_window": null,
            }))
        }
        other => Err(format!("Cannot use \"{other}\" as a chat server")),
    }
}

/// App-wide settings persisted at dirs::data_dir()/proverb/settings.json.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppSettings {
    /// Default chat server name (e.g. "Basalt", "Ollama", "Custom") or null
    /// when no default has been chosen yet.
    #[serde(default)]
    pub default_server: Option<String>,
    /// Agent Canvas: maximum tool-call rounds allowed per flow node step.
    #[serde(default = "default_max_tool_calls")]
    pub max_tool_calls_per_node: u32,
    /// Context-window fill percentage (1-100) at which the conversation is
    /// automatically compacted.
    #[serde(default = "default_context_compact_threshold")]
    pub context_compact_threshold: u32,
    /// Persisted main window size (width, height) so the app reopens at the
    /// size the user last resized it to.
    #[serde(default)]
    pub window_size: Option<[f64; 2]>,
    /// Globally disabled tool names (empty = every tool allowed).
    #[serde(default)]
    pub disabled_tools: Vec<String>,
}

fn default_max_tool_calls() -> u32 {
    6
}

fn default_context_compact_threshold() -> u32 {
    85
}

fn settings_path() -> Option<std::path::PathBuf> {
    dirs::data_dir().map(|d| d.join("proverb").join("settings.json"))
}

pub fn load_settings() -> AppSettings {
    settings_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|c| serde_json::from_str(&c).ok())
        .unwrap_or_default()
}

fn save_settings(settings: &AppSettings) -> Result<(), String> {
    let path = settings_path().ok_or("No data dir")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(settings).unwrap())
        .map_err(|e| format!("Cannot write settings: {e}"))
}

/// Get the persisted default chat server (null = no default chosen yet).
#[tauri::command]
pub async fn get_default_server() -> Result<Option<String>, String> {
    Ok(load_settings().default_server)
}

/// Persist the default chat server. Whisper is rejected — it is not a chat server.
#[tauri::command]
pub async fn save_default_server(server: Option<String>) -> Result<(), String> {
    if let Some(name) = server.as_deref() {
        if name == "Whisper" {
            return Err("Whisper cannot be used as a chat server".to_string());
        }
    }
    let mut settings = load_settings();
    settings.default_server = server;
    save_settings(&settings)
}

/// The persisted default chat server name, if one has been chosen.
pub fn load_default_server_name() -> Option<String> {
    load_settings().default_server
}

/// Agent Canvas settings (read by the flow runner, edited in the Settings modal).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCanvasSettings {
    pub max_tool_calls_per_node: u32,
    /// Context-window fill percentage (1-100) at which the conversation is
    /// automatically compacted.
    pub context_compact_threshold: u32,
    /// Globally disabled tool names (empty = every tool allowed).
    /// `None` means the caller did not send this field — a partial update
    /// must not wipe the persisted list, while an explicit empty vec means
    /// "disable everything" and IS persisted.
    #[serde(default)]
    pub disabled_tools: Option<Vec<String>>,
}

#[tauri::command]
pub async fn get_agent_canvas_settings() -> Result<AgentCanvasSettings, String> {
    let s = load_settings();
    Ok(AgentCanvasSettings {
        max_tool_calls_per_node: s.max_tool_calls_per_node,
        context_compact_threshold: s.context_compact_threshold,
        disabled_tools: Some(s.disabled_tools),
    })
}

#[tauri::command]
pub async fn save_agent_canvas_settings(settings: AgentCanvasSettings) -> Result<(), String> {
    if settings.max_tool_calls_per_node == 0 {
        return Err("Max tool calls per node must be at least 1".to_string());
    }
    if !(1..=100).contains(&settings.context_compact_threshold) {
        return Err("Context compact threshold must be between 1 and 100".to_string());
    }
    let mut current = load_settings();
    current.max_tool_calls_per_node = settings.max_tool_calls_per_node;
    current.context_compact_threshold = settings.context_compact_threshold;
    // Only overwrite the disabled-tool list when the caller actually sent
    // the field. Partial updates (e.g. the chat's tool-rounds chip) omit
    // it entirely (None); an explicit empty vec means "disable every tool"
    // and is persisted as-is.
    if let Some(disabled) = settings.disabled_tools {
        current.disabled_tools = disabled;
    }
    save_settings(&current)
}

/// Save the custom server config.
#[tauri::command]
pub async fn save_custom_server_config(config: CustomServerConfig) -> Result<String, String> {
    let url = config.url.trim().to_string();
    if url.is_empty() {
        return Err("URL is required".to_string());
    }
    let config = CustomServerConfig {
        url,
        api_key: config.api_key.filter(|k| !k.trim().is_empty()),
        model: config.model.filter(|m| !m.trim().is_empty()),
    };
    save_custom_config(&config)?;
    Ok("Custom server config saved".to_string())
}
