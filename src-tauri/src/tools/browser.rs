// Browser check tool: drives a headless browser (Playwright) against a web
// page so agents can verify web UIs precisely — DOM state, console errors,
// and clean page screenshots — instead of coarse desktop captures.
//
// The browser work runs in a Node.js helper script (scripts/browser-check.mjs)
// spawned per call. Playwright is resolved from the user's project
// (node_modules) or Proverb's own node_modules; if neither has it, the tool
// reports exactly how to install it.

use std::process::Stdio;

/// Result of one browser_check call.
pub struct BrowserState {
    /// Final URL after navigation/redirects.
    pub url: String,
    /// Document title.
    pub title: String,
    /// Rendered DOM state (trimmed text + structure summary).
    pub dom: String,
    /// Console messages at error/warning level.
    pub console_errors: Vec<String>,
    /// Absolute path of the saved page screenshot (PNG).
    pub screenshot_path: String,
}

/// Directory holding a chat session's browser screenshots:
/// ~/.local/share/proverb/screenshots/<session_id>/ (shared with the
/// desktop screenshot tool so cleanup covers both).
fn session_screenshot_dir(session_id: Option<&str>) -> Option<std::path::PathBuf> {
    let dir = dirs::data_dir()?
        .join("proverb")
        .join("screenshots")
        .join(session_id.unwrap_or("canvas"));
    Some(dir)
}

/// Locate the browser-check helper script. In a dev build the repo layout is
/// known; in a packaged build the script ships next to the executable.
fn helper_script_path() -> Result<String, String> {
    // Dev: src-tauri/target/debug/proverb -> repo root is 3 levels up from src-tauri
    let mut candidates: Vec<std::path::PathBuf> = vec![
        // Repo-relative (dev builds run from the repo)
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/browser-check.mjs"),
    ];
    
    // Packaged: next to the executable
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join("scripts/browser-check.mjs"));
        }
    }
    
    for c in candidates {
        if c.exists() {
            return Ok(c.to_string_lossy().to_string());
        }
    }
    Err("browser-check helper script not found".to_string())
}

/// Locate a directory containing playwright (project first, then Proverb's
/// own node_modules) so the helper script can resolve the module.
fn playwright_root() -> Option<String> {
    let mut candidates: Vec<std::path::PathBuf> = vec![];
    
    // The user's project node_modules (cwd of the app)
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("node_modules"));
    }
    
    // Proverb's own node_modules (repo root)
    candidates.push(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../node_modules"));
    
    for c in candidates {
        if c.join("playwright").exists() || c.join("playwright-core").exists() {
            return Some(c.to_string_lossy().to_string());
        }
    }
    None
}

/// Run one browser check: navigate, act, capture DOM + console + screenshot.
pub async fn browser_check(
    session_id: Option<&str>,
    url: &str,
    actions: &[serde_json::Value],
    full_page: bool,
) -> Result<BrowserState, String> {
    let dir = session_screenshot_dir(session_id)
        .ok_or("Cannot determine screenshot storage directory")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot create screenshot directory: {e}"))?;
    let shot_path = dir.join(format!(
        "browser-{}.png",
        uuid::Uuid::new_v4()
    ));

    let script = helper_script_path()?;
    let node = which_node()?;

    let actions_json = serde_json::to_string(actions).unwrap_or_else(|_| "[]".to_string());
    let pw_root = playwright_root().unwrap_or_default();

    let shot_path_str = shot_path.to_string_lossy().to_string();
    let mut command = tokio::process::Command::new(&node);
    command
        .arg(&script)
        .arg(url)
        .arg(&shot_path_str)
        .arg(&actions_json)
        .arg(if full_page { "full" } else { "viewport" })
        .env("PROVERB_NODE_MODULES", &pw_root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = command
        .output()
        .await
        .map_err(|e| format!("Failed to run browser helper: {e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    if !output.status.success() {
        // Surface the helper's error message clearly, including multi-line install instructions.
        let msg = if stderr.contains("Browser check failed") {
            // Helper already formatted a clear error with install instructions
            stderr.trim().to_string()
        } else {
            // Fallback: first line of stderr
            stderr.lines().next().unwrap_or("browser helper failed").trim().to_string()
        };
        return Err(msg);
    }

    let parsed: serde_json::Value = serde_json::from_str(&stdout)
        .map_err(|e| format!("Browser helper returned invalid JSON: {e}"))?;

    Ok(BrowserState {
        url: parsed["url"].as_str().unwrap_or(url).to_string(),
        title: parsed["title"].as_str().unwrap_or("").to_string(),
        dom: parsed["dom"].as_str().unwrap_or("").to_string(),
        console_errors: parsed["consoleErrors"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default(),
        screenshot_path: shot_path.to_string_lossy().to_string(),
    })
}

/// Find a usable node executable.
fn which_node() -> Result<String, String> {
    // Prefer node on PATH.
    if let Ok(out) = std::process::Command::new("sh")
        .args(["-c", "command -v node"])
        .output()
    {
        if out.status.success() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                return Ok(path);
            }
        }
    }
    Err("node is required for browser_check but was not found on PATH. Install Node.js: https://nodejs.org/ or use your package manager (e.g. sudo apt install nodejs)".to_string())
}