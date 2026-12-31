// Screenshot tool: captures the user's desktop so agents / flow nodes /
// chat can visually verify what's on screen (e.g. check that an implemented
// feature actually renders correctly in a running app).
//
// Capture strategy (KDE Wayland first, X11 fallback):
//   1. grim      — native Wayland screencast (works under KDE Wayland)
//   2. spectacle — KDE's screenshot tool; can save to a file via D-Bus-free
//                  `spectacle -b -n -p | -o` non-interactive mode
//   3. import / scrot — X11 fallbacks (DISPLAY)

use std::process::Command;

/// Result of a screen capture.
pub struct Screenshot {
    /// Absolute path of the saved PNG.
    pub path: String,
    /// Which capture method produced it.
    pub method: String,
    /// File size in bytes.
    pub bytes: u64,
}

/// Directory holding a chat session's screenshots:
/// ~/.local/share/proverb/screenshots/<session_id>/
/// Removed wholesale when the session is closed/deleted.
fn session_screenshot_dir(session_id: &str) -> Option<std::path::PathBuf> {
    let dir = dirs::data_dir()?
        .join("proverb")
        .join("screenshots")
        .join(session_id);
    Some(dir)
}

/// Delete a session's entire screenshot folder (best effort). Called when
/// the chat session is closed so captures don't outlive their chat.
pub fn cleanup_session_screenshots(session_id: &str) {
    if let Some(dir) = session_screenshot_dir(session_id) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Delete screenshot folders left behind by sessions that no longer exist
/// (e.g. the app crashed before close_session could clean up). Called once
/// at startup. `known` holds every session id currently in the database.
pub fn cleanup_orphaned_screenshots(known: &[String]) {
    let root = match dirs::data_dir() {
        Some(dir) => dir.join("proverb").join("screenshots"),
        None => return,
    };
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if known.iter().any(|id| id == name) {
            continue;
        }
        if entry.path().is_dir() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn png_path(session_id: Option<&str>) -> Result<String, String> {
    let dir = session_screenshot_dir(session_id.unwrap_or("canvas"))
        .ok_or("Cannot determine screenshot storage directory")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot create screenshot directory: {e}"))?;
    Ok(dir.join(format!("screenshot-{}.png", uuid::Uuid::new_v4())).to_string_lossy().to_string())
}

fn have(cmd: &str) -> bool {
    Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {cmd}"))
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn run(cmd: &str, args: &[&str]) -> Result<(), String> {
    let out = Command::new(cmd)
        .args(args)
        .output()
        .map_err(|e| format!("Failed to start {cmd}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{cmd} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

/// Capture the full screen to a PNG. Chat-mode runs (Some(session_id)) save
/// into the session's dedicated screenshots folder; canvas runs use the app data directory.
pub async fn capture_screen(session_id: Option<&str>) -> Result<Screenshot, String> {
    let path = png_path(session_id)?;

    // 1. grim (Wayland) — fully silent, no GUI.
    if have("grim") {
        match run("grim", &[&path]) {
            Ok(()) => return finish(path, "grim"),
            Err(_) => { /* fall through: some compositors lack the capture protocol */ }
        }
    }
    // 2. spectacle (KDE). -b = background mode: captures and exits WITHOUT
    //    showing any GUI or notification (-n). -o takes the filename as its
    //    VALUE; -r means interactive REGION — never pass it.
    if have("spectacle") {
        return match run("spectacle", &["-b", "-n", "-o", &path]) {
            Ok(()) => finish(path, "spectacle"),
            Err(e) => Err(format!("spectacle: {e}")),
        };
    }
    // 3. import (ImageMagick, X11)
    if have("import") {
        return match run("import", &["-window", "root", "-silent", &path]) {
            Ok(()) => finish(path, "import"),
            Err(e) => Err(format!("import: {e}")),
        };
    }
    // 4. scrot (X11)
    if have("scrot") {
        return match run("scrot", &[&path]) {
            Ok(()) => finish(path, "scrot"),
            Err(e) => Err(format!("scrot: {e}")),
        };
    }
    Err(
        "No screen capture tool found. Install one of:\n\
         • Wayland: sudo apt install grim\n\
         • X11: sudo apt install scrot or imagemagick\n\
         • KDE: sudo apt install spectacle".to_string(),
    )
}

fn finish(path: String, method: &str) -> Result<Screenshot, String> {
    let meta = std::fs::metadata(&path)
        .map_err(|e| format!("Capture produced no file: {e}"))?;
    if meta.len() == 0 {
        let _ = std::fs::remove_file(&path);
        return Err("Capture produced an empty file".to_string());
    }
    Ok(Screenshot {
        path,
        method: method.to_string(),
        bytes: meta.len(),
    })
}

