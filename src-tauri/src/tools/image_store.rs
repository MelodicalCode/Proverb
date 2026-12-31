// Ephemeral, in-memory image store for chat presentation.
//
// Agents capture screenshots (screenshot tool, browser_check) or present
// existing images (present_image tool); the chat shows them as thumbnails.
// Images are NEVER persisted to the session database — they live only for the
// lifetime of the app process, keyed by session. After a reload the frontend
// shows a "not stored" placeholder instead.
//
// The image bytes stay on disk where the capturing tool wrote them (e.g.
// ~/.local/share/proverb/screenshots/); this store only tracks metadata and
// serves bytes to the frontend on demand.

use std::sync::Mutex;
use std::collections::HashMap;

use serde::Serialize;

/// Maximum images kept per session; the oldest are evicted first.
const MAX_IMAGES_PER_SESSION: usize = 50;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageMeta {
    pub id: String,
    pub path: String,
    pub mime: String,
    pub created_at: u64,
    /// Where the image came from: "screenshot", "browser", or "presented".
    pub source: String,
}

struct Store {
    by_session: HashMap<String, Vec<ImageMeta>>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);

fn store() -> std::sync::MutexGuard<'static, Option<Store>> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

fn mime_for(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => "image/png",
    }
}

/// Register a captured/presented image for `session_id`. Returns its metadata.
pub fn register(session_id: &str, path: &str, source: &str) -> Option<ImageMeta> {
    let path_obj = std::path::Path::new(path);
    if !path_obj.is_file() {
        return None;
    }
    let meta = ImageMeta {
        id: uuid::Uuid::new_v4().to_string(),
        path: path.to_string(),
        mime: mime_for(path_obj).to_string(),
        created_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        source: source.to_string(),
    };
    let mut guard = store();
    let slot = guard.get_or_insert_with(|| Store { by_session: HashMap::new() });
    let list = slot.by_session.entry(session_id.to_string()).or_default();
    list.push(meta.clone());
    if list.len() > MAX_IMAGES_PER_SESSION {
        let excess = list.len() - MAX_IMAGES_PER_SESSION;
        list.drain(0..excess);
    }
    Some(meta)
}

/// Metadata for every image currently held for `session_id`, oldest first.
pub fn list(session_id: &str) -> Vec<ImageMeta> {
    store()
        .as_ref()
        .and_then(|s| s.by_session.get(session_id))
        .cloned()
        .unwrap_or_default()
}

/// Read one image's bytes as a base64 data URL. Returns None when the image
/// is unknown to the store or its file has disappeared.
pub fn data_url(session_id: &str, image_id: &str) -> Option<String> {
    use base64::Engine;
    let meta = store()
        .as_ref()
        .and_then(|s| s.by_session.get(session_id))?
        .iter()
        .find(|m| m.id == image_id)?
        .clone();
    let bytes = std::fs::read(&meta.path).ok()?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:{};base64,{}", meta.mime, encoded))
}

/// Drop every image held for `session_id` (called when a session is deleted).
pub fn clear(session_id: &str) {
    if let Some(slot) = store().as_mut() {
        slot.by_session.remove(session_id);
    }
}

// ---- Tauri commands -------------------------------------------------------

/// Metadata for every image currently held for a session (oldest first).
#[tauri::command]
pub fn list_session_images(session_id: String) -> Vec<ImageMeta> {
    list(&session_id)
}

/// Read one session image as a base64 data URL for `<img src>`.
#[tauri::command]
pub fn read_session_image(session_id: String, image_id: String) -> Result<String, String> {
    data_url(&session_id, &image_id)
        .ok_or_else(|| "Image is no longer available (images are not stored across reloads)".into())
}

/// Register an image the user pasted/dropped into the chat (future feature)
/// or any other client-side capture, so it can be listed and read back.
#[tauri::command]
pub fn save_session_image(session_id: String, path: String, source: Option<String>) -> Result<ImageMeta, String> {
    register(&session_id, &path, source.as_deref().unwrap_or("presented"))
        .ok_or_else(|| "The image file does not exist or is not readable".into())
}

/// Write base64-encoded image bytes to `path` (used by the chat's image
/// download button, which picks the destination via the OS save dialog).
#[tauri::command]
pub fn write_image_file(path: String, base64: String) -> Result<(), String> {
    use base64::Engine;
    if path.trim().is_empty() {
        return Err("No output path was chosen".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64.trim())
        .map_err(|e| format!("Invalid base64 image data: {e}"))?;
    std::fs::write(&path, bytes)
        .map_err(|e| format!("Cannot write image file: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("proverb-image-store-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, b"fake png bytes").unwrap();
        path
    }

    #[test]
    fn register_list_and_data_url_round_trip() {
        let path = fixture("round-trip.png");
        let meta = register("session-rt", path.to_str().unwrap(), "screenshot").unwrap();
        assert_eq!(meta.mime, "image/png");
        assert_eq!(meta.source, "screenshot");
        let listed = list("session-rt");
        assert!(listed.iter().any(|m| m.id == meta.id));
        let url = data_url("session-rt", &meta.id).unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        clear("session-rt");
        assert!(list("session-rt").is_empty());
        assert!(data_url("session-rt", &meta.id).is_none());
    }

    #[test]
    fn sessions_are_isolated() {
        let path = fixture("isolation.png");
        let a = register("session-a", path.to_str().unwrap(), "screenshot").unwrap();
        register("session-b", path.to_str().unwrap(), "browser").unwrap();
        assert_eq!(list("session-a").len(), 1);
        assert_eq!(list("session-b").len(), 1);
        assert!(data_url("session-b", &a.id).is_none());
        clear("session-a");
        clear("session-b");
    }

    #[test]
    fn missing_files_are_rejected_and_eviction_bounds_the_list() {
        assert!(register("session-missing", "/nonexistent/image.png", "screenshot").is_none());
        let path = fixture("evict.png");
        for i in 0..(MAX_IMAGES_PER_SESSION + 5) {
            register("session-evict", path.to_str().unwrap(), "screenshot").unwrap();
            let _ = i;
        }
        let listed = list("session-evict");
        assert_eq!(listed.len(), MAX_IMAGES_PER_SESSION);
        clear("session-evict");
    }
}
