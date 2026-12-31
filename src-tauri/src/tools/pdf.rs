// PDF export: renders chat/response HTML through headless Chromium (the same
// Playwright stack as browser_check) into a paginated PDF.
//
// The rendering work runs in an embedded Node.js helper (scripts/pdf-export.mjs)
// spawned per call. Like browser_check, it never installs dependencies — when
// the tooling is missing it fails with instructions pointing at Settings.

use std::process::Stdio;
use tokio::io::AsyncWriteExt;

use super::browser::setup::{browser_cache, browser_tooling_ready, node_program, playwright_root};

// Compile the helper into the application so release builds do not depend on
// the build machine's checkout or an unbundled scripts directory.
const HELPER_SCRIPT: &str = include_str!("../../../scripts/pdf-export.mjs");

/// Directory holding generated PDFs per session:
/// ~/.local/share/proverb/pdf/<session_id>/
fn session_pdf_dir(session_id: Option<&str>) -> Option<std::path::PathBuf> {
    let session = session_id.unwrap_or("chat");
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
        .join("pdf")
        .join(session);
    Some(dir)
}

/// Render `html` into a PDF at `path` using headless Chromium.
async fn render_pdf(html: &str, path: &str) -> Result<(), String> {
    if !browser_tooling_ready() {
        return Err(
            "Browser tooling is not set up. Open Settings → Browser tooling to install it.".into(),
        );
    }
    let node = which_node()?;
    let pw_root = playwright_root().ok_or(
        "Playwright is not installed. Open Settings → Browser tooling to review and approve setup.",
    )?;

    // The helper reads the HTML from a temp file (argv would be unwieldy for
    // full responses and risks shell-escaping issues).
    let html_path = format!("{path}.html");
    std::fs::write(&html_path, html)
        .map_err(|e| format!("Cannot write temporary HTML for PDF export: {e}"))?;

    let mut command = tokio::process::Command::new(&node);
    command
        .args(["--input-type=module", "-", &html_path, path])
        .env("PROVERB_NODE_MODULES", &pw_root)
        .env("PROVERB_BROWSER_MANAGED", "1")
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(cache) = browser_cache(&pw_root) {
        command.env("PLAYWRIGHT_BROWSERS_PATH", cache);
    }

    let mut child = command
        .spawn()
        .map_err(|e| format!("Failed to run PDF helper: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or("PDF helper stdin unavailable")?;
    let run = async move {
        stdin.write_all(HELPER_SCRIPT.as_bytes()).await?;
        drop(stdin);
        child.wait_with_output().await
    };
    let output = match tokio::time::timeout(std::time::Duration::from_secs(70), run).await {
        Ok(Ok(output)) => output,
        result => {
            let _ = std::fs::remove_file(&html_path);
            return Err(match result {
                Ok(Err(e)) => format!("Failed to run PDF helper: {e}"),
                _ => "PDF export exceeded the 70 second process timeout".to_string(),
            });
        }
    };
    let _ = std::fs::remove_file(&html_path);

    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if !output.status.success() {
        return Err(helper_error(&stderr));
    }
    Ok(())
}

fn helper_error(stderr: &str) -> String {
    if stderr.trim().is_empty() {
        "PDF helper failed without an error message".into()
    } else {
        stderr.trim().to_string()
    }
}

/// Let the OS resolve Node through PATH, without depending on a Unix shell.
fn which_node() -> Result<String, String> {
    let node = node_program();
    if std::process::Command::new(&node)
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        return Ok(node);
    }
    Err("node is required for PDF export but was not found on PATH. Install Node.js with npm from https://nodejs.org/, restart Proverb, then open Settings → Browser tooling".to_string())
}

/// Export a chat message's rendered HTML to a PDF file at `path`.
/// Used by the chat's Download PDF button (after the save dialog picks `path`).
#[tauri::command]
pub async fn export_message_pdf(html: String, path: String) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("No output path was chosen".into());
    }
    if !path.to_lowercase().ends_with(".pdf") {
        return Err("The output path must end in .pdf".into());
    }
    render_pdf(&html, &path).await
}

/// Export a chat message's rendered HTML to a PDF stored under the session's
/// PDF directory, returning the absolute path. Used by the export_pdf agent
/// tool, which cannot ask the user for a location.
#[tauri::command]
pub async fn export_session_pdf(session_id: Option<String>, html: String, filename: Option<String>) -> Result<String, String> {
    let dir = session_pdf_dir(session_id.as_deref())
        .ok_or("Cannot determine PDF directory or invalid session ID")?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Cannot create PDF directory: {e}"))?;
    // Sanitize the requested filename; fall back to a timestamped default.
    let name = filename
        .as_deref()
        .map(|n| n.trim())
        .filter(|n| !n.is_empty() && !n.contains(['/', '\\']) && *n != "." && *n != "..")
        .map(|n| {
            let n = n.strip_suffix(".pdf").unwrap_or(n);
            format!("{n}.pdf")
        })
        .unwrap_or_else(|| format!("export-{}.pdf", uuid::Uuid::new_v4()));
    let path = dir.join(name);
    let path_str = path.to_string_lossy().to_string();
    render_pdf(&html, &path_str).await?;
    Ok(path_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_session_must_be_one_directory_component() {
        for id in ["", ".", "..", "../escape", "/absolute", "nested/path", "nested\\path"] {
            assert!(session_pdf_dir(Some(id)).is_none(), "{id}");
        }
        assert!(session_pdf_dir(Some("session-123"))
            .unwrap()
            .ends_with("pdf/session-123"));
    }
}