use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

// Installation, updates, model downloads and update checks must not mutate the
// same checkout concurrently (including across multiple app windows).
fn server_operation(name: &str) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
    use std::sync::{Arc, OnceLock};
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let lock = LOCKS.get_or_init(Mutex::default).lock().unwrap()
        .entry(name.to_string()).or_default().clone();
    lock.try_lock_owned().map_err(|_| format!("{name}: another operation is in progress"))
}

fn nonempty_file(path: &std::path::Path) -> bool {
    path.metadata().map(|m| m.is_file() && m.len() > 0).unwrap_or(false)
}

fn whisper_download_url(model: &str) -> Result<String, String> {
    if !model.starts_with("ggml-") || !model.ends_with(".bin")
        || model.contains(['/', '\\']) || model.contains("..") {
        return Err("Expected a Whisper model filename (ggml-*.bin)".into());
    }
    let repo = if model.starts_with("ggml-silero-") { "ggml-org/whisper-vad" } else { "ggerganov/whisper.cpp" };
    Ok(format!("https://huggingface.co/{repo}/resolve/main/{model}"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStatus {
    pub name: String,
    pub running: bool,
    /// Whether the server software is installed locally (binary + required
    /// files present). Internal servers only; custom servers are always true.
    pub installed: bool,
    /// Whether an update is available (newer version upstream). Null if
    /// update checking is not supported or no update is available.
    pub update_available: Option<ServerUpdateInfo>,
    pub url: String,
    pub pid: Option<u32>,
    pub started_by: String,
    pub status_message: String,
}

struct ServerProcess {
    child: Child,
}

/// Directory holding Basalt config files. Resolved at runtime from the home directory.
fn basalt_dir() -> std::path::PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("basalt")
}

/// File tracking which Basalt config is currently active (contains a path).
fn basalt_active_config_file() -> std::path::PathBuf {
    basalt_dir().join(".proverb_active_config")
}

/// Directory holding whisper.cpp source and build. Resolved at runtime from the home directory.
fn whisper_dir() -> std::path::PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("src")
        .join("whisper.cpp")
}

/// Directory holding whisper.cpp model files.
fn whisper_models_dir() -> std::path::PathBuf {
    whisper_dir().join("models")
}

/// Discover available Basalt config files (basalt_config*.json, excluding .totals.json).
/// Returns a sorted list of full paths.
fn discover_basalt_configs() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(basalt_dir()) {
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
    let content = std::fs::read_to_string(basalt_active_config_file()).ok()?;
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
    std::fs::write(basalt_active_config_file(), path)
        .map_err(|e| format!("Cannot write {}: {e}", basalt_active_config_file().to_string_lossy()))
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
                "No Basalt config files found in {} — expected files like basalt_config_modelname.json", basalt_dir().to_string_lossy()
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
    ]
}

/// Information about an available server update.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerUpdateInfo {
    /// Current version (git commit for Basalt, version string for Ollama).
    pub current: String,
    /// Latest version available upstream.
    pub latest: String,
    /// Number of commits behind (Basalt only).
    pub commits_behind: Option<u32>,
}

/// Whether an internal server's software is installed locally.
/// Basalt: repo dir + built binary. Ollama: `ollama` on PATH.
/// Whisper: whisper.cpp build + the default model files.
fn server_installed(name: &str) -> bool {
    match name {
        "Basalt" => basalt_dir().join("bin").join("basalt").exists(),
        "Ollama" => Command::new("ollama")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false),
        "Whisper" => {
            whisper_dir().join("build").join("bin").join("whisper-server").is_file()
                && ["ggml-small.en.bin", "ggml-silero-v6.2.0.bin"].iter()
                    .all(|model| nonempty_file(&whisper_models_dir().join(model)))
        }
        _ => true,
    }
}

/// One-click install of an internal server. Streams progress on the
/// "install-progress" channel: { server, phase, message }.
/// Basalt: git clone + cmake release build. Ollama: official install script.
/// Whisper: git clone + cmake build + default model downloads.
#[tauri::command]
pub async fn install_server(app: tauri::AppHandle, name: String) -> Result<String, String> {
    let _operation = server_operation(&name)?;
    let result = install_server_inner(&app, &name).await;
    emit_operation_result(&app, &name, &result);
    result
}

async fn install_server_inner(app: &tauri::AppHandle, name: &str) -> Result<String, String> {
    use tauri::Emitter;

    let emit = |phase: &str, message: &str| {
        let _ = app.emit("install-progress", serde_json::json!({
            "server": name, "phase": phase, "message": message
        }));
    };

    match name {
        "Basalt" => {
            let dir = basalt_dir().to_string_lossy().to_string();
            if std::path::Path::new(&format!("{dir}/bin/basalt")).exists() {
                return Ok("Basalt is already installed".to_string());
            }
            if !std::path::Path::new(&dir).exists() {
                emit("cloning", "Cloning Basalt repository...");
                run_step(app, "git", &["clone", "https://github.com/MelodicalCode/Basalt", &dir], name).await?;
            } else {
                git_output(std::path::Path::new(&dir), &["rev-parse", "--show-toplevel"]).await?;
            }
            emit("building", "Building Basalt (this can take a while)...");
            run_step(app, "cmake", &["--workflow", "--preset", "release"], name).await?;
            if !server_installed("Basalt") { return Err("Basalt build finished but bin/basalt is missing".into()); }
            Ok("Basalt installed".to_string())
        }
        "Ollama" => {
            if Command::new("ollama").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false) {
                return Ok("Ollama is already installed".to_string());
            }
            emit("installing", "Running the official Ollama install script...");
            // Download first: a shell pipeline would hide a failed curl exit status.
            let script = reqwest::Client::builder().timeout(Duration::from_secs(60))
                .build().map_err(|e| e.to_string())?
                .get("https://ollama.com/install.sh").send().await
                .map_err(|e| e.to_string())?.error_for_status()
                .map_err(|e| e.to_string())?.text().await.map_err(|e| e.to_string())?;
            run_step(app, "sh", &["-c", &script], name).await?;
            if !server_installed("Ollama") {
                return Err("Ollama installer finished but ollama is not available on PATH".into());
            }
            Ok("Ollama installed".to_string())
        }
        "Whisper" => {
            let dir = whisper_dir().to_string_lossy().to_string();
            let bin = format!("{dir}/build/bin/whisper-server");
            if server_installed("Whisper") {
                return Ok("Whisper is already installed".to_string());
            }
            if let Some(parent) = std::path::Path::new(&dir).parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            if !std::path::Path::new(&dir).exists() {
                emit("cloning", "Cloning whisper.cpp...");
                run_step(&app, "git", &["clone", "--depth", "1", "https://github.com/ggml-org/whisper.cpp", &dir], &name).await?;
            }
            if !std::path::Path::new(&bin).is_file() {
                emit("building", "Building whisper.cpp...");
                run_step(app, "cmake", &["-S", &dir, "-B", &format!("{dir}/build")], name).await?;
                run_step(app, "cmake", &["--build", &format!("{dir}/build"), "--parallel"], name).await?;
            }
            // Download the default model + VAD model so the server can start.
            for model in ["ggml-small.en.bin", "ggml-silero-v6.2.0.bin"] {
                let dest = format!("{dir}/models/{model}");
                if nonempty_file(std::path::Path::new(&dest)) {
                    continue;
                }
                emit("models", &format!("Downloading {model}..."));
                download_whisper_model(app, model, "install-progress").await?;
            }
            if !server_installed("Whisper") { return Err("Whisper installation is incomplete".into()); }
            Ok("Whisper installed".to_string())
        }
        _ => Err(format!("Unknown server: {name}")),
    }
}

/// Check only after a successful fetch, serialized with checkout mutations.
async fn check_basalt_update() -> Result<ServerUpdateInfo, String> {
    let _operation = server_operation("Basalt")?;
    check_basalt_update_at(&basalt_dir()).await
}

async fn git_output(dir: &std::path::Path, args: &[&str]) -> Result<String, String> {
    let output = tokio::time::timeout(Duration::from_secs(20),
        tokio::process::Command::new("git").args(args).current_dir(dir)
            .kill_on_drop(true).output()).await
        .map_err(|_| "git timed out".to_string())?
        .map_err(|e| format!("Failed to run git: {e}"))?;
    if !output.status.success() {
        return Err(format!("git {} failed ({}): {}", args.join(" "), output.status,
            String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn fetch_due(now: u64, last: Option<u64>) -> bool {
    last.map(|last| last > now || now.saturating_sub(last) >= 60).unwrap_or(true)
}

async fn check_basalt_update_at(dir: &std::path::Path) -> Result<ServerUpdateInfo, String> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let cache_path = git_output(dir, &["rev-parse", "--git-path", "PROVERB_LAST_FETCH"]).await?;
    let cache_file = dir.join(cache_path);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs();
    let last = std::fs::read_to_string(&cache_file).ok().and_then(|s| s.trim().parse().ok());
    if fetch_due(now, last) {
        git_output(dir, &["fetch", "origin", "refs/heads/main:refs/remotes/origin/main"]).await?;
        std::fs::write(&cache_file, now.to_string()).map_err(|e| e.to_string())?;
    }
    let current = git_output(dir, &["rev-parse", "HEAD"]).await?;
    let latest = git_output(dir, &["rev-parse", "origin/main"]).await?;
    let count = git_output(dir, &["rev-list", "--count", "HEAD..origin/main"]).await?;
    let commits_behind: u32 = count.parse().map_err(|e| format!("Invalid commit count: {e}"))?;
    if commits_behind == 0 {
        return Err("Already up to date".into());
    }
    Ok(ServerUpdateInfo { current, latest, commits_behind: Some(commits_behind) })
}

/// Fetch the commit log between HEAD and origin/main for a server that has
/// an available update. Returns a list of {hash, subject, author, date} for
/// each commit the update would bring in.
#[tauri::command]
pub async fn get_server_update_log(name: String) -> Result<Vec<serde_json::Value>, String> {
    match name.as_str() {
        "Basalt" => {
            let dir = basalt_dir();
            if !dir.exists() {
                return Err("Basalt is not installed".to_string());
            }
            // Ensure we have a fresh fetch (same throttle as check_basalt_update).
            let _ = check_basalt_update_at(&dir).await; // ignore error; we just want the fetch
            // %x1f = unit separator between fields, %x1e = record separator
            // between commits, so multi-line commit bodies can't break parsing.
            let log = git_output(&dir, &[
                "log", "--format=%H%x1f%s%x1f%an%x1f%aI%x1f%b%x1e", "HEAD..origin/main", "--reverse",
            ]).await?;
            let commits: Vec<serde_json::Value> = log.split('\x1e')
                .map(|rec| rec.trim())
                .filter(|rec| !rec.is_empty())
                .map(|rec| {
                    let mut parts = rec.split('\x1f');
                    serde_json::json!({
                        "hash": parts.next().unwrap_or(""),
                        "subject": parts.next().unwrap_or(""),
                        "author": parts.next().unwrap_or(""),
                        "date": parts.next().unwrap_or(""),
                        "body": parts.next().unwrap_or("").trim(),
                    })
                }).collect();
            Ok(commits)
        }
        _ => Err(format!("Update log not supported for {name}")),
    }
}

/// Update an internal server to the latest version.
/// Currently supports Basalt (git pull + rebuild).
#[tauri::command]
pub async fn update_server(app: tauri::AppHandle, state: tauri::State<'_, ServerState>, name: String) -> Result<String, String> {
    use tauri::Emitter;
    let _operation = server_operation(&name)?;
    // If the server is running (whether started by Proverb or externally),
    // stop it before updating so the rebuild doesn't conflict with the
    // running binary, then restart it afterwards.
    let (_, url, _) = known_servers()
        .into_iter()
        .find(|(n, _, _)| *n == name)
        .ok_or_else(|| format!("Unknown server: {name}"))?;
    let was_running = probe(url).await;
    if was_running {
        let _ = app.emit("install-progress", serde_json::json!({
            "server": name, "phase": "stopping", "message": "Stopping the running server before update..."
        }));
        stop_server_inner(&state, &name).await?;
    }
    let result = update_server_inner(&app, &name).await;
    // Restart if it was running before the update.
    if result.is_ok() && was_running {
        let _ = app.emit("install-progress", serde_json::json!({
            "server": name, "phase": "restarting", "message": "Restarting the server with the new build..."
        }));
        if let Err(e) = start_server_inner(&state, &name).await {
            // Update succeeded but restart failed — report the update success
            // with a warning about the restart.
            emit_operation_result(&app, &name, &Ok(format!(
                "Updated successfully, but restart failed: {e}. Start it manually."
            )));
            return Ok(format!("Updated successfully, but restart failed: {e}. Start it manually."));
        }
    }
    emit_operation_result(&app, &name, &result);
    result
}

/// Stop a server by name, handling both Proverb-owned and external processes.
/// Extracted from stop_server so update_server can reuse it without the
/// Tauri State wrapper.
async fn stop_server_inner(state: &tauri::State<'_, ServerState>, name: &str) -> Result<(), String> {
    if find_custom_server(name).is_some() {
        return Ok(());
    }
    {
        let mut procs = state.processes.lock().unwrap();
        if let Some(mut proc) = procs.remove(name) {
            let _ = proc.child.kill();
            let _ = proc.child.wait();
            return Ok(());
        }
    }
    let (_, url, _) = known_servers()
        .into_iter()
        .find(|(n, _, _)| *n == name)
        .ok_or_else(|| format!("Unknown server: {name}"))?;
    let port: u16 = url.rsplit(':').next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let pid = find_pid_by_port(port).ok_or_else(|| format!("No process found listening on port {port}"))?;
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

/// Start a server by name. Extracted from start_server so update_server can
/// reuse it without the Tauri State wrapper.
async fn start_server_inner(state: &tauri::State<'_, ServerState>, name: &str) -> Result<(), String> {
    let _operation = server_operation(name)?;
    {
        let mut processes = state.processes.lock().unwrap();
        if let Some(process) = processes.get_mut(name) {
            if process.child.try_wait().map_err(|e| e.to_string())?.is_none() {
                return Ok(()); // already running
            }
            processes.remove(name);
        }
    }
    let basalt_config = if name == "Basalt" { Some(resolve_basalt_config()?) } else { None };
    let basalt_bin = basalt_dir().join("bin").join("basalt");
    let whisper_bin = whisper_dir().join("build").join("bin").join("whisper-server");
    let whisper_model = whisper_models_dir().join("ggml-small.en.bin");
    let whisper_vad_model = whisper_models_dir().join("ggml-silero-v6.2.0.bin");
    let (cmd, args, url) = match name {
        "Basalt" => (basalt_bin.to_string_lossy().to_string(),
            vec!["serve".to_string(), "--config".to_string(), basalt_config.as_deref().unwrap().to_string()],
            "http://127.0.0.1:8080"),
        "Ollama" => ("ollama".to_string(), vec!["serve".to_string()], "http://127.0.0.1:11434"),
        "Whisper" => (whisper_bin.to_string_lossy().to_string(),
            vec!["-m".to_string(), whisper_model.to_string_lossy().to_string(),
                 "--host".to_string(), "127.0.0.1".to_string(), "--port".to_string(), "8178".to_string(), "-t".to_string(), "8".to_string(), "--no-gpu".to_string(),
                 "--vad".to_string(),
                 "-vm".to_string(), whisper_vad_model.to_string_lossy().to_string(),
                 "-vspd".to_string(), "250".to_string(), "-vsd".to_string(), "500".to_string(), "-vmsd".to_string(), "8".to_string()],
            "http://127.0.0.1:8178"),
        _ => return Err(format!("Unknown server: {name}")),
    };
    if probe(url).await {
        return Ok(()); // already running
    }
    let mut command = Command::new(cmd);
    command.args(&args);
    if name == "Basalt" {
        command.current_dir(basalt_dir());
    }
    command.env_remove("LD_LIBRARY_PATH");
    command.env_remove("CARGO_MANIFEST_PATH");
    let log_path = std::env::temp_dir().join(format!("proverb-{name}-server.log")).to_string_lossy().to_string();
    let log_file = std::fs::File::create(&log_path)
        .unwrap_or_else(|_| std::fs::File::create(std::env::temp_dir().join("proverb-server.log")).unwrap());
    let log_copy = log_file.try_clone().ok();
    let child = command
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_copy.unwrap_or_else(|| std::fs::File::create("/dev/null").unwrap())))
        .spawn()
        .map_err(|e| format!("Failed to spawn {name}: {e}"))?;
    state
        .processes
        .lock()
        .unwrap()
        .insert(name.to_string(), ServerProcess { child });
    Ok(())
}

async fn update_server_inner(app: &tauri::AppHandle, name: &str) -> Result<String, String> {
    use tauri::Emitter;

    let emit = |phase: &str, message: &str| {
        let _ = app.emit("install-progress", serde_json::json!({
            "server": name, "phase": phase, "message": message
        }));
    };

    match name {
        "Basalt" => {
            let dir = basalt_dir().to_string_lossy().to_string();
            if !std::path::Path::new(&dir).exists() {
                return Err("Basalt is not installed".to_string());
            }

            if git_output(std::path::Path::new(&dir), &["branch", "--show-current"]).await? != "main" {
                return Err("Switch the Basalt checkout to main before updating".into());
            }
            emit("pulling", "Pulling latest changes from origin...");
            run_step(&app, "git", &["pull", "--ff-only", "origin", "main"], &name).await?;

            emit("building", "Rebuilding Basalt (this can take a while)...");
            run_step(&app, "cmake", &["--workflow", "--preset", "release"], &name).await?;

            Ok("Basalt updated successfully".to_string())
        }
        _ => Err(format!("Update not supported for {name}")),
    }
}

fn emit_operation_result(app: &tauri::AppHandle, server: &str, result: &Result<String, String>) {
    use tauri::Emitter;
    let (phase, message) = match result { Ok(s) => ("done", s), Err(s) => ("error", s) };
    let _ = app.emit("install-progress", serde_json::json!({ "server": server, "phase": phase, "message": message }));
}

fn step_command(cmd: &str, args: &[&str], server: &str, dir: &std::path::Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(cmd);
    command.args(args).kill_on_drop(true);
    if server == "Basalt" && !(cmd == "git" && args.first() == Some(&"clone")) {
        command.current_dir(dir);
    }
    command
}

/// Drain both pipes concurrently: build tools often fill stderr before stdout closes.
async fn execute_step(mut command: tokio::process::Command, mut progress: impl FnMut(&str)) -> Result<(), String> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| format!("Failed to start command: {e}"))?;
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut stderr = BufReader::new(child.stderr.take().unwrap()).lines();
    let (mut out_open, mut err_open) = (true, true);
    let mut tail = std::collections::VecDeque::new();
    while out_open || err_open {
        let line = tokio::select! {
            line = stdout.next_line(), if out_open => { if matches!(line, Ok(None)) { out_open = false; } line }
            line = stderr.next_line(), if err_open => { if matches!(line, Ok(None)) { err_open = false; } line }
        }.map_err(|e| format!("Cannot read command output: {e}"))?;
        if let Some(line) = line {
            let line = line.trim();
            if !line.is_empty() {
                progress(line);
                if tail.len() == 5 { tail.pop_front(); }
                tail.push_back(line.to_string());
            }
        }
    }
    let status = child.wait().await.map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else {
        Err(format!("Command failed ({status}): {}", tail.into_iter().collect::<Vec<_>>().join("\n")))
    }
}

async fn run_step(app: &tauri::AppHandle, cmd: &str, args: &[&str], server: &str) -> Result<(), String> {
    use tauri::Emitter;
    execute_step(step_command(cmd, args, server, &basalt_dir()), |line| {
        let _ = app.emit("install-progress", serde_json::json!({
            "server": server, "phase": "running", "message": line
        }));
    }).await
}

/// A failed stream never becomes an apparently installed model.
async fn download_whisper_model(app: &tauri::AppHandle, model: &str, channel: &str) -> Result<String, String> {
    use tauri::Emitter;
    use futures::StreamExt;
    use tokio::io::AsyncWriteExt;
    let url = whisper_download_url(model)?;
    let dir = whisper_models_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(model);
    if nonempty_file(&dest) { return Ok(format!("{model} already exists")); }
    let partial = dir.join(format!("{model}.part"));
    let result = async {
        let resp = reqwest::Client::builder().timeout(Duration::from_secs(600))
            .build().map_err(|e| e.to_string())?.get(url).send().await
            .map_err(|e| e.to_string())?.error_for_status().map_err(|e| e.to_string())?;
        let total = resp.content_length().unwrap_or(0);
        let mut downloaded = 0u64;
        let mut file = tokio::fs::File::create(&partial).await.map_err(|e| e.to_string())?;
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| e.to_string())?;
            file.write_all(&chunk).await.map_err(|e| e.to_string())?;
            downloaded += chunk.len() as u64;
            let _ = app.emit(channel, serde_json::json!({
                "server": "Whisper", "model": model, "phase": "downloading",
                "message": format!("Downloading {model}: {} MB", downloaded / 1_000_000),
                "total": total, "downloaded": downloaded
            }));
        }
        if downloaded == 0 || (total > 0 && downloaded != total) { return Err("Incomplete model download".to_string()); }
        file.flush().await.map_err(|e| e.to_string())?;
        drop(file);
        tokio::fs::rename(&partial, &dest).await.map_err(|e| e.to_string())?;
        Ok(format!("Downloaded {model}"))
    }.await;
    if result.is_err() { let _ = tokio::fs::remove_file(&partial).await; }
    result
}

/// Names of every configured model server (built-in plus user-defined),
/// for read-only state inspection by flow tools.
pub fn known_server_names() -> Vec<String> {
    let mut names: Vec<String> = known_servers().into_iter().map(|(name, _, _)| name.to_string()).collect();
    names.extend(load_custom_servers().into_iter().map(|s| s.name));
    names
}

/// Persisted config for one user-defined remote OpenAI-compatible server.
/// Users can add unlimited of these; each gets a unique id and a display name.
/// API keys are NOT stored here — they live in the OS keyring (or, when the
/// user accepts the risk, in the JSON as a fallback). See the keyring module
/// below.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CustomServerConfig {
    // Optional on input: the backend generates it when adding a new server.
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub url: String,
    /// Fallback plaintext key, only present when the keyring is unavailable
    /// and the user explicitly accepted plain-text storage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

/// What the frontend sees for one custom server: the JSON fields plus whether
/// an API key exists (in the keyring or as the plaintext fallback). The key
/// itself is never sent to the frontend.
#[derive(Debug, Clone, Serialize)]
pub struct CustomServerView {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub model: Option<String>,
    pub has_api_key: bool,
}

impl From<&CustomServerConfig> for CustomServerView {
    fn from(c: &CustomServerConfig) -> Self {
        Self {
            id: c.id.clone(),
            name: c.name.clone(),
            url: c.url.clone(),
            model: c.model.clone(),
            has_api_key: load_api_key(&c.id).is_some(),
        }
    }
}

// ---------------------------------------------------------------------------
// API key storage: OS keyring with an opt-in plaintext fallback.
// ---------------------------------------------------------------------------

/// Service name for all proverb keyring entries.
const KEYRING_SERVICE: &str = "proverb";

/// Whether the OS keyring is usable on this machine. Checked once per call;
/// a failure here (no daemon, locked keyring) routes to the plaintext path.
fn keyring_available() -> bool {
    keyring::Entry::new(KEYRING_SERVICE, "__probe__").is_ok()
}

/// Store an API key for a custom server. Prefers the OS keyring; when the
/// keyring is unavailable, falls back to plaintext JSON only if the user has
/// accepted the risk (`allow_plaintext_keys` in settings).
fn store_api_key(id: &str, key: &str) -> Result<(), String> {
    if keyring_available() {
        let entry = keyring::Entry::new(KEYRING_SERVICE, id).map_err(|e| e.to_string())?;
        entry.set_password(key).map_err(|e| format!("Keyring write failed: {e}"))?;
        return Ok(());
    }
    if load_settings().allow_plaintext_keys {
        // Plaintext fallback: write the key into the JSON entry directly.
        let mut all = load_custom_servers();
        if let Some(entry) = all.iter_mut().find(|s| s.id == id) {
            entry.api_key = Some(key.to_string());
            return save_custom_servers(&all);
        }
        return Err(format!("Unknown custom server: {id}"));
    }
    Err(
        "The OS keyring is unavailable on this system. Enable plain-text key \
         storage in Settings to save API keys without it."
            .to_string(),
    )
}

/// Read an API key for a custom server: keyring first, then the plaintext
/// fallback field. Returns None when no key is stored anywhere.
pub(crate) fn load_api_key(id: &str) -> Option<String> {
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, id) {
        if let Ok(key) = entry.get_password() {
            if !key.trim().is_empty() {
                return Some(key);
            }
        }
    }
    find_custom_server(id).and_then(|c| c.api_key).filter(|k| !k.trim().is_empty())
}

/// Remove a stored API key (keyring entry and/or plaintext fallback).
fn delete_api_key(id: &str) {
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, id) {
        let _ = entry.delete_credential();
    }
    let mut all = load_custom_servers();
    if let Some(entry) = all.iter_mut().find(|s| s.id == id) {
        if entry.api_key.take().is_some() {
            let _ = save_custom_servers(&all);
        }
    }
}

/// One-time migration: move any plaintext keys left in custom_servers.json
/// into the keyring (when available) and strip them from the file.
fn migrate_plaintext_keys() {
    if !keyring_available() {
        return; // nothing to migrate into; plaintext stays as-is
    }
    let Some(path) = custom_servers_path() else { return };
    let Ok(content) = std::fs::read_to_string(&path) else { return };
    let Ok(mut servers) = serde_json::from_str::<Vec<serde_json::Value>>(&content) else { return };
    let mut moved = false;
    for server in servers.iter_mut() {
        if let Some(key) = server.get("api_key").and_then(|k| k.as_str()).filter(|k| !k.trim().is_empty()) {
            if let Some(id) = server.get("id").and_then(|i| i.as_str()) {
                if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, id) {
                    if entry.set_password(key).is_ok() {
                        moved = true;
                    }
                }
            }
            if let Some(obj) = server.as_object_mut() {
                obj.remove("api_key");
            }
        }
    }
    if moved {
        if let Ok(json) = serde_json::to_string_pretty(&servers) {
            let _ = std::fs::write(path, json);
        }
    }
}

fn custom_servers_path() -> Option<std::path::PathBuf> {
    dirs::data_dir().map(|d| d.join("proverb").join("custom_servers.json"))
}

/// Load all user-defined custom servers. Returns an empty vec when the file
/// is missing or unreadable (first run, or a fresh install).
fn load_custom_servers() -> Vec<CustomServerConfig> {
    migrate_legacy_custom_server();
    migrate_plaintext_keys();
    let Some(path) = custom_servers_path() else { return vec![] };
    let Ok(content) = std::fs::read_to_string(path) else { return vec![] };
    serde_json::from_str(&content).unwrap_or_default()
}

fn save_custom_servers(servers: &[CustomServerConfig]) -> Result<(), String> {
    let path = custom_servers_path().ok_or("No data dir")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(servers).unwrap())
        .map_err(|e| format!("Cannot write custom servers config: {e}"))
}

/// Find a custom server by id.
pub(crate) fn find_custom_server(id: &str) -> Option<CustomServerConfig> {
    load_custom_servers().into_iter().find(|s| s.id == id)
}

/// Migrate the legacy single-custom-server file (custom_server.json) into the
/// new multi-server list on first access. Idempotent: once migrated, the old
/// file is left in place but never read again.
fn migrate_legacy_custom_server() {
    let Some(new_path) = custom_servers_path() else { return };
    if new_path.exists() {
        return; // already migrated (or already populated)
    }
    let Some(old_path) = dirs::data_dir().map(|d| d.join("proverb").join("custom_server.json")) else { return };
    let Ok(content) = std::fs::read_to_string(old_path) else { return };
    // The legacy file is a bare CustomServerConfig without id/name.
    #[derive(Deserialize)]
    struct Legacy { url: String, api_key: Option<String>, model: Option<String> }
    if let Ok(legacy) = serde_json::from_str::<Legacy>(&content) {
        if !legacy.url.trim().is_empty() {
            let migrated = vec![CustomServerConfig {
                id: uuid::Uuid::new_v4().to_string(),
                name: "Custom".to_string(),
                url: legacy.url,
                api_key: legacy.api_key,
                model: legacy.model,
            }];
            let _ = save_custom_servers(&migrated);
        }
    }
}

/// Build a GET request against the custom server URL with optional auth header.
fn custom_request(client: &reqwest::Client, url: &str, api_key: Option<&str>) -> reqwest::RequestBuilder {
    let mut req = client.get(url);
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req.header("Authorization", format!("Bearer {key}"));
    }
    req
}

/// Normalize a user-entered custom server URL into an OpenAI-compatible base.
/// Accepts forms like "https://openrouter.ai/api/v1", ".../api/v1/", or a bare
/// host, and always returns a base ending in "/v1" so callers can append
/// "/models" or "/chat/completions" uniformly.
pub fn normalize_custom_base_url(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    if url.ends_with("/v1") {
        url.to_string()
    } else {
        format!("{url}/v1")
    }
}

/// Build a chat-completions URL from a base URL. The base may or may not
/// already end in "/v1" (e.g. "https://openrouter.ai/api/v1" vs
/// "http://127.0.0.1:8080"); appending "/v1/chat/completions" blindly would
/// produce a doubled "/v1/v1/..." path that some providers reject.
pub fn completions_url(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    }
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
/// `name` is either a built-in server name ("Basalt", "Ollama", "Whisper") or
/// a custom server id (a UUID string).
#[tauri::command]
pub async fn check_server_available(name: String) -> Result<(), String> {
    // Built-in servers first.
    if let Some((_, url, _)) = known_servers().into_iter().find(|(n, _, _)| *n == name) {
        match probe_detailed(url).await {
            Ok(_) => Ok(()),
            Err(_) => Err(format!(
                "{name} is not running — start it from the Servers panel"
            )),
        }
    } else if let Some(cfg) = find_custom_server(&name) {
        if cfg.url.trim().is_empty() {
            return Err(format!("\"{}\" has no URL configured", cfg.name));
        }
        match probe_detailed(cfg.url.trim()).await {
            Ok(_) => Ok(()),
            Err(reason) => Err(format!(
                "We tried to contact \"{}\" and it didn't respond ({reason})", cfg.name
            )),
        }
    } else {
        Err(format!("Cannot use \"{name}\" as a chat server"))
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
    migrate_legacy_custom_server();
    let mut out = vec![];
    for (name, url, _) in known_servers() {
        let running = probe(url).await;
        let port: u16 = url.rsplit(':').next().and_then(|p| p.parse().ok()).unwrap_or(0);
        let pid = if running { find_pid_by_port(port) } else { None };

        // Attach our own spawned child if we own it
        let owned_pid = {
            let procs = state.processes.lock().unwrap();
            procs.get(name).map(|p| p.child.id())
        };

        let installed = server_installed(name);
        // Check for updates on git-based servers (Basalt only for now).
        let update_check = if installed && name == "Basalt" {
            Some(check_basalt_update().await)
        } else { None };
        let update_error = update_check.as_ref().and_then(|result| result.as_ref().err())
            .filter(|error| error.as_str() != "Already up to date");
        let update_available = update_check.as_ref().and_then(|result| result.as_ref().ok()).cloned();
        out.push(ServerStatus {
            name: name.to_string(),
            running,
            installed,
            update_available,
            url: url.to_string(),
            pid: owned_pid.or(pid),
            started_by: if owned_pid.is_some() { "proverb" } else if pid.is_some() { "external" } else { "" }.to_string(),
            status_message: if let Some(error) = update_error {
                format!("{} — update check: {error}", if running { "Running" } else { "Stopped" })
            } else if running {
                "Running".to_string()
            } else if installed {
                "Stopped".to_string()
            } else {
                "Not installed".to_string()
            },
        });
    }
    // User-defined custom servers: each is a remote endpoint, probed for reachability.
    for cfg in load_custom_servers() {
        let configured = !cfg.url.trim().is_empty();
        let running = configured && probe(cfg.url.trim()).await;
        out.push(ServerStatus {
            name: cfg.id.clone(),
            running,
            installed: true,
            update_available: None,
            url: cfg.url.clone(),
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
    }
    Ok(out)
}

#[tauri::command]
pub async fn start_server(state: tauri::State<'_, ServerState>, name: String) -> Result<ServerStatus, String> {
    // Custom server is remote — nothing to spawn locally, just probe it.
    if let Some(cfg) = find_custom_server(&name) {
        if cfg.url.trim().is_empty() {
            return Err(format!("\"{}\" has no URL configured", cfg.name));
        }
        let running = probe(cfg.url.trim()).await;
        return Ok(ServerStatus {
            name: cfg.id.clone(),
            running,
            installed: true,
            update_available: None,
            url: cfg.url.clone(),
            pid: None,
            started_by: "external".to_string(),
            status_message: if running { "Running".to_string() } else { "Unreachable".to_string() },
        });
    }
    let _operation = server_operation(&name)?;
    {
        let mut processes = state.processes.lock().unwrap();
        if let Some(process) = processes.get_mut(&name) {
            if process.child.try_wait().map_err(|e| e.to_string())?.is_none() {
                return Err(format!("{name} is already starting or running"));
            }
            processes.remove(&name);
        }
    }
    // Basalt's config path is resolved here so it outlives the args vector.
    let basalt_config = if name == "Basalt" { Some(resolve_basalt_config()?) } else { None };
    let basalt_bin = basalt_dir().join("bin").join("basalt");
    let whisper_bin = whisper_dir().join("build").join("bin").join("whisper-server");
    let whisper_model = whisper_models_dir().join("ggml-small.en.bin");
    let whisper_vad_model = whisper_models_dir().join("ggml-silero-v6.2.0.bin");
    let (cmd, args, url) = match name.as_str() {
        // Use the active Basalt config (or the first discovered one).
        "Basalt" => (basalt_bin.to_string_lossy().to_string(),
            vec!["serve".to_string(), "--config".to_string(), basalt_config.as_deref().unwrap().to_string()],
            "http://127.0.0.1:8080"),
        "Ollama" => ("ollama".to_string(), vec!["serve".to_string()], "http://127.0.0.1:11434"),
        "Whisper" => (whisper_bin.to_string_lossy().to_string(),
            vec!["-m".to_string(), whisper_model.to_string_lossy().to_string(),
                 "--host".to_string(), "127.0.0.1".to_string(), "--port".to_string(), "8178".to_string(), "-t".to_string(), "8".to_string(), "--no-gpu".to_string(),
                 // Server-side VAD: split audio at silence so each request
                 // returns whole sentences instead of fixed time chunks.
                 "--vad".to_string(),
                 "-vm".to_string(), whisper_vad_model.to_string_lossy().to_string(),
                 "-vspd".to_string(), "250".to_string(), "-vsd".to_string(), "500".to_string(), "-vmsd".to_string(), "8".to_string()],
            "http://127.0.0.1:8178"),
        _ => return Err(format!("Unknown server: {name}")),
    };

    // Already running?
    if probe(url).await {
        return Ok(ServerStatus {
            name, running: true, installed: true, update_available: None, url: url.to_string(), pid: None,
            status_message: "Already running".to_string(),
            started_by: "external".to_string(),
        });
    }

    // Basalt resolves relative paths (model, config) against its cwd.
    let mut command = Command::new(cmd);
    command.args(&args);
    if name == "Basalt" {
        command.current_dir(basalt_dir());
    }
    // Strip the dev-build LD_LIBRARY_PATH pollution so spawned servers
    // don't waste time resolving symbols against Rust build artifacts.
    command.env_remove("LD_LIBRARY_PATH");
    command.env_remove("CARGO_MANIFEST_PATH");
    // Pipe output to a log file so startup progress is visible for debugging.
    let log_path = std::env::temp_dir().join(format!("proverb-{name}-server.log")).to_string_lossy().to_string();
    let log_file = std::fs::File::create(&log_path)
        .unwrap_or_else(|_| std::fs::File::create(std::env::temp_dir().join("proverb-server.log")).unwrap());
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
        .insert(name.clone(), ServerProcess { child });

    Ok(ServerStatus {
        name,
        running: true,
        installed: true,
        update_available: None,
        url: url.to_string(),
        pid: Some(pid),
        status_message: "Starting...".to_string(),
        started_by: "proverb".to_string(),
    })
}

#[tauri::command]
pub async fn stop_server(state: tauri::State<'_, ServerState>, name: String) -> Result<(), String> {
    // Custom server is remote — Proverb never started it, nothing to stop
    if find_custom_server(&name).is_some() {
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

/// List all model ids from a custom server's /models endpoint.
/// Used by the add/edit modal so the user can pick one instead of typing it.
/// `server_id` optionally names an existing custom server whose stored API key
/// (keyring or plaintext fallback) is used when no explicit key is passed.
#[tauri::command]
pub async fn list_custom_server_models(url: String, api_key: Option<String>, server_id: Option<String>) -> Result<Vec<String>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())?;
    let api_key = match api_key {
        Some(k) => Some(k),
        None if server_id.as_deref() == Some(STT_KEY_ID) => load_stt_endpoint()
            .filter(|cfg| stt_base_url(&cfg.url).ok() == stt_base_url(&url).ok())
            .and_then(|cfg| cfg.api_key),
        None => server_id.as_deref().and_then(load_api_key),
    };
    let base = if server_id.as_deref() == Some(STT_KEY_ID) { stt_base_url(&url)? } else { normalize_custom_base_url(&url) };
    let resp = custom_request(&client, &format!("{base}/models"), api_key.as_deref())
        .send()
        .await
        .map_err(|e| format!("Failed to reach {url}: {e}"))?;
    let status = resp.status();
    let data: serde_json::Value = resp.json().await
        .map_err(|e| format!("Server returned non-JSON (HTTP {status}): {e}"))?;
    if !status.is_success() {
        let msg = data["error"]["message"].as_str().unwrap_or("unknown error");
        return Err(format!("Server responded HTTP {status}: {msg}"));
    }
    let models: Vec<String> = data["data"].as_array().map(|arr| {
        arr.iter().filter_map(|m| m["id"].as_str()).map(|s| s.to_string()).collect()
    }).unwrap_or_default();
    if models.is_empty() {
        return Err(format!("The endpoint {base}/models returned no models — check the URL and API key"));
    }
    Ok(models)
}

fn is_local_server_url(url: &str, port: u16) -> bool {
    reqwest::Url::parse(url).ok().is_some_and(|url| {
        matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
            && matches!(url.scheme(), "http" | "https")
            && url.port_or_known_default() == Some(port)
            && matches!(url.path(), "" | "/")
    })
}

/// Probe a server's model info from Rust (bypasses webview CORS restrictions).
/// `server_id` optionally names a custom server whose saved API key is used
/// when no explicit `api_key` is passed.
#[tauri::command]
pub async fn probe_server_models(url: String, api_key: Option<String>, server_id: Option<String>) -> Result<serde_json::Value, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;

    // Custom server: use the saved API key (keyring or plaintext fallback)
    // when none is passed explicitly.
    let api_key = match api_key {
        Some(k) => Some(k),
        None => server_id.as_deref().and_then(load_api_key),
    };

    // Whisper: read the model file from the running process cmdline
    if server_id.is_none() && is_local_server_url(&url, 8178) {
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

    if server_id.is_none() && is_local_server_url(&url, 11434) {
        let resp = client.get(format!("{}/api/tags", url)).send().await.map_err(|e| e.to_string())?;
        let data: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        let models = data["models"].as_array().map(|arr| {
            arr.iter().filter_map(|m| m["name"].as_str()).collect::<Vec<_>>().join(", ")
        }).unwrap_or_default();
        return Ok(serde_json::json!({ "model": if models.is_empty() { "unknown" } else { &models }, "ctx": "" }));
    }

    let base = normalize_custom_base_url(&url);
    let resp = custom_request(&client, &format!("{base}/models"), api_key.as_deref())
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
/// Only meaningful for servers Proverb started (log at the system temp dir).
#[tauri::command]
pub async fn server_log(name: String, lines: Option<usize>) -> Result<String, String> {
    let lines = lines.unwrap_or(50);
    let path = std::env::temp_dir().join(format!("proverb-{name}-server.log")).to_string_lossy().to_string();
    let content = std::fs::read_to_string(&path)
        .map_err(|e| format!("No log for {name}: {e}"))?;
    let tail: Vec<&str> = content.lines().rev().take(lines).collect();
    Ok(tail.into_iter().rev().collect::<Vec<_>>().join("\n"))
}

/// List available models for a server by scanning its model directory.
/// `name` is a built-in server name or a custom server id.
#[tauri::command]
pub async fn list_server_models(name: String) -> Result<Vec<String>, String> {
    // Custom server: query the remote /v1/models endpoint
    if let Some(cfg) = find_custom_server(&name) {
        if cfg.url.trim().is_empty() {
            return Err(format!("\"{}\" has no URL configured", cfg.name));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| e.to_string())?;
        let base = normalize_custom_base_url(&cfg.url);
        let resp = custom_request(&client, &format!("{base}/models"), load_api_key(&cfg.id).as_deref())
            .send()
            .await
            .map_err(|e| format!("Failed to reach {}: {e}", cfg.url))?;
        let status = resp.status();
        let data: serde_json::Value = resp.json().await.map_err(|e| format!("Server returned non-JSON (HTTP {status}): {e}"))?;
        if !status.is_success() {
            let msg = data["error"]["message"].as_str().unwrap_or("unknown error");
            return Err(format!("Server responded HTTP {status}: {msg}"));
        }
        let models: Vec<String> = data["data"].as_array().map(|arr| {
            arr.iter().filter_map(|m| m["id"].as_str()).map(|s| s.to_string()).collect()
        }).unwrap_or_default();
        if models.is_empty() {
            return Err(format!("The endpoint {base}/models returned no models — check the URL and API key"));
        }
        return Ok(models);
    }
    match name.as_str() {
        "Whisper" => {
            let dir = whisper_models_dir().to_string_lossy().to_string();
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
            let dir = basalt_dir().join("models").to_string_lossy().to_string();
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
                    let base = dirs::home_dir()
                        .unwrap_or_else(|| std::path::PathBuf::from("."))
                        .join(".ollama")
                        .join("models")
                        .join("manifests")
                        .join("registry.ollama.ai")
                        .join("library")
                        .to_string_lossy()
                        .to_string();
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
    if let Some(cfg) = find_custom_server(&name) {
        return Ok(cfg.model);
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
    if let Some(mut cfg) = find_custom_server(&name) {
        cfg.model = Some(model);
        let mut all = load_custom_servers();
        if let Some(entry) = all.iter_mut().find(|s| s.id == cfg.id) {
            entry.model = cfg.model.clone();
        }
        save_custom_servers(&all)?;
        let running = probe(cfg.url.trim()).await;
        return Ok(ServerStatus {
            name: cfg.id,
            running,
            installed: true,
            update_available: None,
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
                    let path = format!("{}/{}", basalt_dir().to_string_lossy(), filename);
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
    let model_path = whisper_models_dir().join(model);
    let whisper_bin = whisper_dir().join("build").join("bin").join("whisper-server");
    let vad_model = whisper_models_dir().join("ggml-silero-v6.2.0.bin");

    let mut command = Command::new(whisper_bin);
    command.args([
        "-m", model_path.to_string_lossy().as_ref(),
        "--host", "127.0.0.1", "--port", "8178", "-t", "8", "--no-gpu",
        "--vad",
        "-vm", vad_model.to_string_lossy().as_ref(),
        "-vspd", "250", "-vsd", "500", "-vmsd", "8",
    ]);
    command.env_remove("LD_LIBRARY_PATH");
    command.env_remove("CARGO_MANIFEST_PATH");

    let log_path = std::env::temp_dir().join(format!("proverb-{name}-server.log")).to_string_lossy().to_string();
    let log_file = std::fs::File::create(&log_path)
        .unwrap_or_else(|_| std::fs::File::create(std::env::temp_dir().join("proverb-server.log")).unwrap());
    let log_copy = log_file.try_clone().ok();
    let child = command
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_copy.unwrap_or_else(|| std::fs::File::create("/dev/null").unwrap())))
        .spawn()
        .map_err(|e| format!("Failed to spawn {name}: {e}"))?;
    let pid = child.id();

    state.processes.lock().unwrap().insert(name.clone(), ServerProcess { child });

    Ok(ServerStatus {
        name,
        running: true,
        installed: true,
        update_available: None,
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
            let _operation = server_operation("Whisper")?;
            let result = download_whisper_model(&app, &model, "download-progress").await;
            use tauri::Emitter;
            let (phase, message) = match &result { Ok(s) => ("done", s), Err(s) => ("error", s) };
            let _ = app.emit("download-progress", serde_json::json!({
                "server": name, "model": model, "phase": phase, "message": message
            }));
            result
        }
        "Basalt" => {
            use tauri::Emitter;
            // model format is "owner/filename.basalt" — save just the filename
            let filename = model.split('/').last().unwrap_or(&model);
            let dest = basalt_dir().join("models").join(filename);
            let dest = dest.to_string_lossy().to_string();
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
            let mut stream = resp.bytes_stream();
            use futures::StreamExt;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|e| format!("Stream error: {e}"))?;
                std::io::Write::write_all(&mut file, &chunk).map_err(|e| format!("Write failed: {e}"))?;
                downloaded += chunk.len() as u64;
                let pct = if total > 0 { downloaded * 100 / total } else { 0 };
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
        let pct = if total > 0 { downloaded * 100 / total } else { 0 };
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
        _ if find_custom_server(&name).is_some() => {
            return Err("Custom server models are fetched from its URL".to_string())
        }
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
            let new_path = format!("{}/{}", basalt_dir().to_string_lossy(), new_filename);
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

/// Set the active Basalt config to the given filename in the Basalt directory.
#[tauri::command]
pub async fn set_basalt_config(filename: String) -> Result<String, String> {
    // Reject path traversal — only plain filenames are allowed.
    if filename.is_empty() || filename.contains('/') || filename.contains("..") {
        return Err(format!("Invalid config filename: {filename}"));
    }
    let path = format!("{}/{}", basalt_dir().to_string_lossy(), filename);
    if !std::path::Path::new(&path).is_file() {
        return Err(format!(
            "Basalt config not found: {path}. Available configs: {:?}",
            discover_basalt_configs()
        ));
    }
    set_active_basalt_config(&path)?;
    Ok(path)
}

/// Get all user-defined custom servers.
#[tauri::command]
pub async fn get_custom_server_config() -> Result<Vec<CustomServerView>, String> {
    migrate_legacy_custom_server();
    Ok(load_custom_servers().iter().map(CustomServerView::from).collect())
}

/// Add a new custom server. Returns the saved list (without API keys).
#[tauri::command]
pub async fn add_custom_server(config: CustomServerConfig) -> Result<Vec<CustomServerView>, String> {
    let url = config.url.trim().to_string();
    if url.is_empty() {
        return Err("URL is required".to_string());
    }
    let name = config.name.trim().to_string();
    if name.is_empty() {
        return Err("Name is required".to_string());
    }
    let mut all = load_custom_servers();
    // Reject duplicate names (case-insensitive) so the UI stays unambiguous.
    if all.iter().any(|s| s.name.eq_ignore_ascii_case(&name)) {
        return Err(format!("A server named \"{name}\" already exists"));
    }
    let id = uuid::Uuid::new_v4().to_string();
    all.push(CustomServerConfig {
        id: id.clone(),
        name,
        url,
        api_key: None, // keys never live in the JSON unless the plaintext fallback is on
        model: config.model.filter(|m| !m.trim().is_empty()),
    });
    save_custom_servers(&all)?;
    if let Some(key) = config.api_key.filter(|k| !k.trim().is_empty()) {
        store_api_key(&id, &key)?;
    }
    Ok(all.iter().map(CustomServerView::from).collect())
}

/// Update an existing custom server (rename, change url/key/model).
/// Pass `None` for a field to leave it unchanged. Returns the list without keys.
#[tauri::command]
pub async fn update_custom_server(
    id: String,
    name: Option<String>,
    url: Option<String>,
    api_key: Option<Option<String>>,
    model: Option<Option<String>>,
) -> Result<Vec<CustomServerView>, String> {
    let mut all = load_custom_servers();
    if !all.iter().any(|s| s.id == id) {
        return Err(format!("Unknown custom server: {id}"));
    }
    if let Some(n) = &name {
        let n = n.trim();
        if n.is_empty() {
            return Err("Name cannot be empty".to_string());
        }
        if all.iter().any(|s| s.id != id && s.name.eq_ignore_ascii_case(n)) {
            return Err(format!("A server named \"{n}\" already exists"));
        }
    }
    if let Some(u) = &url {
        if u.trim().is_empty() {
            return Err("URL cannot be empty".to_string());
        }
    }
    let entry = all.iter_mut().find(|s| s.id == id).unwrap();
    if let Some(n) = name {
        entry.name = n.trim().to_string();
    }
    if let Some(u) = url {
        entry.url = u.trim().to_string();
    }
    if let Some(m) = model {
        entry.model = m.filter(|m| !m.trim().is_empty());
    }
    save_custom_servers(&all)?;
    // Key changes go to the keyring (or the plaintext fallback), never the
    // struct field above. `None` = keep the existing key.
    if let Some(k) = api_key {
        match k.filter(|k| !k.trim().is_empty()) {
            Some(key) => store_api_key(&id, &key)?,
            None => delete_api_key(&id),
        }
    }
    Ok(all.iter().map(CustomServerView::from).collect())
}

/// Remove a custom server by id. Returns the remaining list (without keys).
#[tauri::command]
pub async fn remove_custom_server(id: String) -> Result<Vec<CustomServerView>, String> {
    let mut all = load_custom_servers();
    let before = all.len();
    all.retain(|s| s.id != id);
    if all.len() == before {
        return Err(format!("Unknown custom server: {id}"));
    }
    save_custom_servers(&all)?;
    delete_api_key(&id);
    Ok(all.iter().map(CustomServerView::from).collect())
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
        // Custom server: resolve by id from the user-defined list.
        _ if find_custom_server(&name).is_some() => {
            let cfg = find_custom_server(&name).unwrap();
            if cfg.url.trim().is_empty() {
                return Err(format!("\"{}\" has no URL configured", cfg.name));
            }
            let model = cfg.model.ok_or(format!("\"{}\" has no model configured", cfg.name))?;
            Ok(serde_json::json!({
                "base_url": normalize_custom_base_url(&cfg.url),
                "model_id": model,
                "api_key": load_api_key(&cfg.id),
                "context_window": null,
                // Custom endpoints are OpenAI-compatible: ask for real usage
                // counts on streaming responses instead of estimating.
                "is_custom": true,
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
    /// Legacy saved position, retained for settings compatibility. Native
    /// Wayland placement is controlled by the compositor.
    #[serde(default)]
    pub window_position: Option<[f64; 2]>,
    /// Globally disabled tool names (empty = every tool allowed).
    #[serde(default)]
    pub disabled_tools: Vec<String>,
    /// Color scheme profile name (e.g. "tokyo-night", "dracula"). Defaults to
    /// "tokyo-night" when unset.
    #[serde(default = "default_color_scheme")]
    pub color_scheme: String,
    /// User accepted storing custom-server API keys as plain text in
    /// custom_servers.json when the OS keyring is unavailable. Defaults to
    /// false (keyring only).
    #[serde(default)]
    pub allow_plaintext_keys: bool,
    /// Loop prevention: watch every tool call each node makes and interrupt
    /// the node when the same call repeats, restarting it with context.
    /// Defaults to false (off).
    #[serde(default)]
    pub loop_prevention: bool,
    /// Dev mode: leave servers Proverb started running when the app exits,
    /// so an external dev session can take over without restarting them.
    /// Defaults to false (off).
    #[serde(default)]
    pub dev_mode: bool,
    /// Custom speech-to-text endpoint (OpenAI-compatible /audio/transcriptions).
    /// When set, voice-to-text uses this instead of the local Whisper server.
    #[serde(default)]
    pub stt_endpoint: Option<SttEndpointConfig>,
}

/// Configuration for an external speech-to-text endpoint.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SttEndpointConfig {
    /// Display name (e.g. "OpenRouter Whisper").
    pub name: String,
    /// Base URL of the OpenAI-compatible endpoint.
    pub url: String,
    /// API key (stored in keyring if available).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Model name to use for transcription.
    pub model: String,
}

fn default_color_scheme() -> String {
    "tokyo-night".to_string()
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

pub(crate) fn save_window_size(size: [f64; 2]) -> Result<(), String> {
    let mut settings = load_settings();
    if settings.window_size == Some(size) {
        return Ok(());
    }
    settings.window_size = Some(size);
    save_settings(&settings)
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

/// Get the custom speech-to-text endpoint configuration (null = use local Whisper).
#[tauri::command]
pub async fn get_stt_endpoint() -> Result<Option<SttEndpointConfig>, String> {
    Ok(load_settings().stt_endpoint.map(|mut config| { config.api_key = None; config }))
}

/// Save the custom speech-to-text endpoint configuration.
/// Pass null to clear and revert to local Whisper.
#[tauri::command]
pub async fn save_stt_endpoint(config: Option<SttEndpointConfig>) -> Result<(), String> {
    let _operation = server_operation("STT configuration")?;
    let mut settings = load_settings();
    let previous = settings.stt_endpoint.as_ref();
    let mut config = config;
    if let Some(cfg) = config.as_mut() {
        cfg.url = stt_base_url(&cfg.url)?;
        cfg.model = cfg.model.trim().to_string();
        if cfg.model.is_empty() { return Err("STT model is required".into()); }
        let same_endpoint = previous.map(|old| stt_base_url(&old.url).ok().as_deref() == Some(cfg.url.as_str())).unwrap_or(false);
        let key = cfg.api_key.take().filter(|k| !k.trim().is_empty())
            .or_else(|| if same_endpoint { load_stt_endpoint().and_then(|c| c.api_key) } else { None });
        if let Some(key) = key {
            let stored = keyring::Entry::new(KEYRING_SERVICE, STT_KEY_ID)
                .and_then(|entry| entry.set_password(key.trim())).is_ok();
            if !stored {
                if !settings.allow_plaintext_keys {
                    return Err("Cannot store STT API key in the OS keyring. Enable plain-text key storage in Settings to opt in to a fallback.".into());
                }
                cfg.api_key = Some(key.trim().to_string());
            }
        } else if !same_endpoint {
            if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, STT_KEY_ID) { let _ = entry.delete_credential(); }
        }
    } else if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, STT_KEY_ID) {
        let _ = entry.delete_credential();
    }
    settings.stt_endpoint = config;
    save_settings(&settings)
}

pub const STT_KEY_ID: &str = "__proverb_stt__";

/// Accept a bare host, an API base or the complete transcription URL.
pub(crate) fn stt_base_url(url: &str) -> Result<String, String> {
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix("/audio/transcriptions").unwrap_or(url);
    let parsed = reqwest::Url::parse(url).map_err(|_| "Invalid STT URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none()
        || !parsed.username().is_empty() || parsed.password().is_some()
        || parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("STT URL must be an HTTP(S) API base without credentials, query or fragment".into());
    }
    if parsed.path().trim_matches('/').is_empty() { Ok(format!("{url}/v1")) } else { Ok(url.to_string()) }
}

/// Load one coherent route snapshot. Errors from a custom route never fall
/// back to another service: audio must only go to the selected provider.
pub fn load_stt_endpoint() -> Option<SttEndpointConfig> {
    let mut cfg = load_settings().stt_endpoint?;
    if cfg.api_key.is_none() {
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, STT_KEY_ID) {
            if let Ok(key) = entry.get_password() {
                if !key.trim().is_empty() { cfg.api_key = Some(key); }
            }
        }
    }
    Some(cfg)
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
    /// Color scheme profile name. `None` means the caller did not send this
    /// field — leave the persisted value untouched.
    #[serde(default)]
    pub color_scheme: Option<String>,
    /// Whether the user accepted plain-text API key storage when the OS
    /// keyring is unavailable. `None` = leave the persisted value untouched.
    #[serde(default)]
    pub allow_plaintext_keys: Option<bool>,
    /// Whether loop prevention is enabled. `None` = leave the persisted
    /// value untouched.
    #[serde(default)]
    pub loop_prevention: Option<bool>,
    /// Dev mode: when true, Proverb leaves servers it started running when
    /// the app exits, so an external dev session (e.g. `npm run tauri dev`)
    /// can take over without the servers being killed. `None` = leave the
    /// persisted value untouched.
    #[serde(default)]
    pub dev_mode: Option<bool>,
}

#[tauri::command]
pub async fn get_agent_canvas_settings() -> Result<AgentCanvasSettings, String> {
    let s = load_settings();
    Ok(AgentCanvasSettings {
        max_tool_calls_per_node: s.max_tool_calls_per_node,
        context_compact_threshold: s.context_compact_threshold,
        disabled_tools: Some(s.disabled_tools),
        color_scheme: Some(s.color_scheme),
        allow_plaintext_keys: Some(s.allow_plaintext_keys),
        loop_prevention: Some(s.loop_prevention),
        dev_mode: Some(s.dev_mode),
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
    // Same partial-update rule for the color scheme: None leaves it untouched.
    if let Some(scheme) = settings.color_scheme.filter(|s| !s.trim().is_empty()) {
        current.color_scheme = scheme;
    }
    // Same partial-update rule for the plaintext-key opt-in.
    if let Some(allow) = settings.allow_plaintext_keys {
        current.allow_plaintext_keys = allow;
    }
    // Same partial-update rule for loop prevention.
    if let Some(loop_prev) = settings.loop_prevention {
        current.loop_prevention = loop_prev;
    }
    // Same partial-update rule for dev mode.
    if let Some(dev) = settings.dev_mode {
        current.dev_mode = dev;
    }
    save_settings(&current)
}


#[cfg(test)]
mod installation_route_tests {
    use super::*;

    struct Fixture(std::path::PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::current_dir().unwrap().join("target")
                .join(format!("server-route-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    #[tokio::test]
    async fn command_drains_stderr_and_reports_failure_and_progress() {
        let mut command = tokio::process::Command::new("sh");
        command.args(["-c", "i=0; while [ $i -lt 10000 ]; do echo build-progress >&2; i=$((i+1)); done; echo final-error >&2; exit 23"]);
        let mut progress = 0;
        let result = tokio::time::timeout(Duration::from_secs(10), execute_step(command, |_| progress += 1))
            .await.expect("both pipes must drain without deadlocking");
        let error = result.unwrap_err();
        assert!(error.contains("23") && error.contains("final-error"), "{error}");
        assert_eq!(progress, 10001);
    }

    #[tokio::test]
    async fn command_uses_checkout_not_app_cwd_and_passes_workflow_arguments() {
        let fixture = Fixture::new();
        let command = step_command("sh", &["-c", "test -f checkout-marker && test \"$1\" = --workflow && test \"$2\" = --preset && test \"$3\" = release", "test", "--workflow", "--preset", "release"], "Basalt", &fixture.0);
        std::fs::write(fixture.0.join("checkout-marker"), "test").unwrap();
        execute_step(command, |_| {}).await.unwrap();
        let clone = step_command("git", &["clone", "local-source", "local-destination"], "Basalt", &fixture.0);
        assert!(clone.as_std().get_current_dir().is_none());
    }

    #[tokio::test]
    async fn actual_cmake_workflow_configures_and_builds_local_fixture() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("CMakeLists.txt"), "cmake_minimum_required(VERSION 3.25)\nproject(route_test NONE)\nadd_custom_target(route ALL COMMAND ${CMAKE_COMMAND} -E echo route-built)\n").unwrap();
        std::fs::write(fixture.0.join("CMakePresets.json"), r#"{
            "version":6,
            "configurePresets":[{"name":"release","generator":"Unix Makefiles","binaryDir":"${sourceDir}/build"}],
            "buildPresets":[{"name":"release","configurePreset":"release"}],
            "workflowPresets":[{"name":"release","steps":[{"type":"configure","name":"release"},{"type":"build","name":"release"}]}]
        }"#).unwrap();
        let mut built = false;
        execute_step(step_command("cmake", &["--workflow", "--preset", "release"], "Basalt", &fixture.0), |line| built |= line.contains("route-built")).await.unwrap();
        assert!(built);
    }

    async fn commit(dir: &std::path::Path, message: &str) {
        git_output(dir, &["-c", "user.name=Route Test", "-c", "user.email=route@example.invalid", "commit", "--allow-empty", "-m", message]).await.unwrap();
    }

    #[tokio::test]
    async fn local_fetch_cache_and_ahead_checkout_do_not_advertise_false_updates() {
        let fixture = Fixture::new();
        let upstream = fixture.0.join("upstream");
        let checkout = fixture.0.join("checkout");
        std::fs::create_dir_all(&upstream).unwrap();
        git_output(&upstream, &["init", "-b", "main"]).await.unwrap();
        commit(&upstream, "first").await;
        git_output(&fixture.0, &["clone", upstream.to_str().unwrap(), checkout.to_str().unwrap()]).await.unwrap();
        commit(&upstream, "second").await;
        let info = check_basalt_update_at(&checkout).await.unwrap();
        assert_eq!(info.commits_behind, Some(1));
        assert!(checkout.join(".git/PROVERB_LAST_FETCH").is_file());
        git_output(&checkout, &["merge", "--ff-only", "origin/main"]).await.unwrap();
        commit(&checkout, "local ahead").await;
        assert_eq!(check_basalt_update_at(&checkout).await.unwrap_err(), "Already up to date");
        std::fs::remove_file(checkout.join(".git/PROVERB_LAST_FETCH")).unwrap();
        git_output(&checkout, &["remote", "set-url", "origin", fixture.0.join("missing-local-remote").to_str().unwrap()]).await.unwrap();
        assert!(check_basalt_update_at(&checkout).await.unwrap_err().contains("fetch"));
        assert!(!checkout.join(".git/PROVERB_LAST_FETCH").exists());
    }

    #[test]
    fn cache_clock_and_operation_exclusion() {
        assert!(!fetch_due(100, Some(99)));
        assert!(fetch_due(100, Some(101)));
        assert!(fetch_due(100, Some(40)));
        let guard = server_operation("test-operation").unwrap();
        assert!(server_operation("test-operation").is_err());
        assert!(server_operation("other-test-operation").is_ok());
        drop(guard);
        assert!(server_operation("test-operation").is_ok());
    }

    #[tokio::test]
    async fn custom_model_probe_does_not_route_by_port_substrings() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for path in ["/tenant8178/v1", "/tenant11434/v1"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}{path}", listener.local_addr().unwrap());
            let expected = format!("GET {path}/models HTTP/1.1");
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let n = socket.read(&mut request).await.unwrap();
                let body = r#"{"data":[{"id":"fixture-model"}]}"#;
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                assert!(String::from_utf8_lossy(&request[..n]).starts_with(&expected));
            });
            let result = probe_server_models(url, None, None).await;
            if result.is_err() { server.abort(); }
            assert_eq!(result.unwrap()["model"], "fixture-model");
            tokio::time::timeout(Duration::from_secs(2), server).await.unwrap().unwrap();
        }
        assert!(is_local_server_url("http://127.0.0.1:8178/", 8178));
        assert!(is_local_server_url("http://localhost:11434", 11434));
        assert!(!is_local_server_url("https://example.invalid:8178", 8178));
    }

    #[test]
    fn whisper_sources_and_stt_routes_validate_user_input() {
        assert!(whisper_download_url("ggml-silero-v6.2.0.bin").unwrap().contains("ggml-org/whisper-vad/"));
        assert!(whisper_download_url("ggml-small.en.bin").unwrap().contains("ggerganov/whisper.cpp/"));
        for invalid in ["../ggml-model.bin", "ggml-../../model.bin", "ggml-x\\x.bin"] {
            assert!(whisper_download_url(invalid).is_err());
        }
        assert_eq!(stt_base_url(" http://localhost:8080/ ").unwrap(), "http://localhost:8080/v1");
        assert_eq!(stt_base_url("https://example.invalid/openai/v1/audio/transcriptions/").unwrap(), "https://example.invalid/openai/v1");
        assert!(stt_base_url("file:///audio").is_err());
        assert!(stt_base_url("https://example.invalid/v1?key=not-a-key").is_err());
    }
}
