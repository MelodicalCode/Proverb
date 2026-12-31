// Browser check tool: drives a headless browser (Playwright) against a web
// page so agents can verify web UIs precisely — DOM state, console errors,
// and clean page screenshots — instead of coarse desktop captures.
//
// The browser work runs in an embedded Node.js helper (scripts/browser-check.mjs)
// spawned per call over stdin. Explicit setup installs user-local tooling;
// readiness and browser checks never install dependencies automatically.

use std::process::Stdio;
use tokio::io::AsyncWriteExt;

#[path = "browser_setup.rs"]
pub(super) mod setup;
pub use setup::{browser_tooling_ready, BrowserReadiness};

#[tauri::command]
pub async fn browser_readiness() -> Result<BrowserReadiness, String> {
    setup::browser_readiness().await
}

#[tauri::command]
pub async fn setup_browser_dependencies(approved: bool) -> Result<BrowserReadiness, String> {
    setup::setup_browser_dependencies(approved).await
}

#[tauri::command]
pub fn cancel_browser_setup() {
    setup::cancel_browser_setup();
}

// Compile the helper into the application so release builds do not depend on
// the build machine's checkout or an unbundled scripts directory.
const HELPER_SCRIPT: &str = include_str!("../../../scripts/browser-check.mjs");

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
    let session = session_id.unwrap_or("canvas");
    if session.is_empty()
        || session == "."
        || session == ".."
        || session.contains(['/', '\\'])
        || std::path::Path::new(session).components().count() != 1
    {
        return None;
    }
    let dir = dirs::data_dir()?
        .join("proverb")
        .join("screenshots")
        .join(session);
    Some(dir)
}

/// Run one browser check: navigate, act, capture DOM + console + screenshot.
pub async fn browser_check(
    session_id: Option<&str>,
    url: &str,
    actions: &[serde_json::Value],
    full_page: bool,
) -> Result<BrowserState, String> {
    if url.trim().is_empty() {
        return Err(
            "url is required for every browser_check; each call opens a new browser".into(),
        );
    }
    let dir = session_screenshot_dir(session_id)
        .ok_or("Cannot determine screenshot directory or invalid session ID")?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Cannot create screenshot directory: {e}"))?;
    let shot_path = dir.join(format!("browser-{}.png", uuid::Uuid::new_v4()));

    // Single source of truth for browser dependency readiness: the same
    // check gates the tool lists, the PDF export, and this execution path.
    if !setup::browser_tooling_ready() {
        return Err(
            "Browser tooling is not set up. Open Settings → Browser tooling to install it.".into(),
        );
    }
    let node = which_node()?;

    let actions_json = serde_json::to_string(actions).unwrap_or_else(|_| "[]".to_string());
    let pw_root = setup::playwright_root().ok_or(
        "Playwright is not installed. Open Settings → Browser tooling to review and approve setup.",
    )?;

    let shot_path_str = shot_path.to_string_lossy().to_string();
    let mut command = tokio::process::Command::new(&node);
    command
        .args(["--input-type=module", "-"])
        .arg(url)
        .arg(&shot_path_str)
        .arg(&actions_json)
        .arg(if full_page { "full" } else { "viewport" })
        .env("PROVERB_NODE_MODULES", &pw_root)
        .env("PROVERB_BROWSER_MANAGED", "1")
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(cache) = setup::browser_cache(&pw_root) {
        command.env("PLAYWRIGHT_BROWSERS_PATH", cache);
    }

    let mut child = command
        .spawn()
        .map_err(|e| format!("Failed to run browser helper: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or("Browser helper stdin unavailable")?;
    let run = async move {
        stdin.write_all(HELPER_SCRIPT.as_bytes()).await?;
        drop(stdin);
        child.wait_with_output().await
    };
    let output = match tokio::time::timeout(std::time::Duration::from_secs(95), run).await {
        Ok(Ok(output)) => output,
        result => {
            let _ = std::fs::remove_file(&shot_path);
            return Err(match result {
                Ok(Err(e)) => format!("Failed to run browser helper: {e}"),
                _ => "Browser check exceeded the 95 second process timeout".to_string(),
            });
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    if !output.status.success() {
        let _ = std::fs::remove_file(&shot_path);
        return Err(helper_error(&stderr));
    }

    let parsed: HelperResult = match serde_json::from_str(&stdout) {
        Ok(result) => result,
        Err(e) => {
            let _ = std::fs::remove_file(&shot_path);
            return Err(format!("Browser helper returned invalid JSON: {e}"));
        }
    };
    let screenshot = std::fs::read(&shot_path)
        .map_err(|e| format!("Browser helper produced no screenshot: {e}"))?;
    if !screenshot.starts_with(b"\x89PNG\r\n\x1a\n") {
        let _ = std::fs::remove_file(&shot_path);
        return Err("Browser helper produced an invalid PNG screenshot".into());
    }

    Ok(BrowserState {
        url: parsed.url,
        title: parsed.title,
        dom: parsed.dom,
        console_errors: parsed.console_errors,
        screenshot_path: shot_path.to_string_lossy().to_string(),
    })
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct HelperResult {
    url: String,
    title: String,
    dom: String,
    console_errors: Vec<String>,
}

fn helper_error(stderr: &str) -> String {
    if stderr.trim().is_empty() {
        "browser helper failed without an error message".into()
    } else {
        stderr.trim().to_string()
    }
}

/// Let the OS resolve Node through PATH, without depending on a Unix shell.
fn which_node() -> Result<String, String> {
    let node = setup::node_program();
    if std::process::Command::new(&node)
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        return Ok(node);
    }
    Err("node is required for browser_check but was not found on PATH. Install Node.js with npm from https://nodejs.org/, restart Proverb, then open Settings → Browser tooling".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_session_must_be_one_directory_component() {
        for id in [
            "",
            ".",
            "..",
            "../escape",
            "/absolute",
            "nested/path",
            "nested\\path",
        ] {
            assert!(session_screenshot_dir(Some(id)).is_none(), "{id}");
        }
        assert!(session_screenshot_dir(Some("session-123"))
            .unwrap()
            .ends_with("screenshots/session-123"));
    }

    #[test]
    fn dependency_errors_keep_install_instructions() {
        let error = "Browser check failed: playwright not found.\nInstall: npm install playwright\nThen: npx playwright install chromium\n";
        assert_eq!(helper_error(error), error.trim());
        assert!(!helper_error("  ").is_empty());
    }

    #[test]
    fn malformed_success_is_not_accepted() {
        assert!(serde_json::from_str::<HelperResult>("{}").is_err());
        assert!(serde_json::from_str::<HelperResult>(
            r#"{"url":"http://localhost","title":"x","dom":"x","consoleErrors":[1]}"#
        )
        .is_err());
    }
}
