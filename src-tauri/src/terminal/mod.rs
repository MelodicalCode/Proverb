use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::io::Write as _;
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Listener, State};

pub struct TerminalState {
    masters: Mutex<HashMap<String, Arc<Mutex<Box<dyn MasterPty + Send>>>>>,
    writers: Mutex<HashMap<String, Arc<Mutex<Box<dyn Write + Send>>>>>,
}

impl TerminalState {
    pub fn new() -> Self {
        Self {
            masters: Mutex::new(HashMap::new()),
            writers: Mutex::new(HashMap::new()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub id: String,
    pub shell: String,
}

#[tauri::command]
pub async fn spawn_terminal(
    app: tauri::AppHandle,
    state: State<'_, TerminalState>,
    cols: Option<u16>,
    rows: Option<u16>,
) -> Result<TerminalInfo, String> {
    let id = uuid::Uuid::new_v4().to_string();

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: rows.unwrap_or(24),
            cols: cols.unwrap_or(80),
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())?;

    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string());
    let mut cmd = CommandBuilder::new(&shell);
    cmd.env("TERM", "xterm-256color");
    // Start the shell in the app's working directory so the prompt shows a real path
    if let Ok(cwd) = std::env::current_dir() {
        cmd.cwd(cwd);
    }

    let mut child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
    drop(pair.slave);

    let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;

    let master: Arc<Mutex<Box<dyn MasterPty + Send>>> = Arc::new(Mutex::new(pair.master));
    let writer: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(master.lock().unwrap().take_writer().map_err(|e| e.to_string())?));
    state
        .masters
        .lock()
        .unwrap()
        .insert(id.clone(), master.clone());
    state
        .writers
        .lock()
        .unwrap()
        .insert(id.clone(), writer.clone());

    // Reader thread: PTY output -> emit events to frontend
    let app_for_output = app.clone();
    let id_for_output = id.clone();
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let _ = app_for_output.emit(
                        &format!("terminal://output/{id_for_output}"),
                        String::from_utf8_lossy(&buf[..n]).to_string(),
                    );
                }
                Err(_) => break,
            }
        }
        let _ = child.wait();
        let _ = app_for_output.emit(&format!("terminal://exit/{id_for_output}"), ());
    });

    // Input listener: forwards frontend input events to the PTY writer
    let writer_for_listener = writer.clone();
    app.listen(format!("terminal://input/{id}"), move |msg: tauri::Event| {
        if let Ok(data) = serde_json::from_str::<String>(msg.payload()) {
            let mut w = writer_for_listener.lock().unwrap();
            let _ = w.write_all(data.as_bytes());
            let _ = w.flush();
        }
    });

    Ok(TerminalInfo { id, shell })
}

#[tauri::command]
pub async fn write_terminal(
    state: State<'_, TerminalState>,
    id: String,
    data: String,
) -> Result<(), String> {
    let writers = state.writers.lock().unwrap();
    let writer = writers.get(&id).ok_or("Terminal not found")?;
    let mut writer = writer.lock().unwrap();
    writer.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn resize_terminal(
    state: State<'_, TerminalState>,
    id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let masters = state.masters.lock().unwrap();
    let master = masters.get(&id).ok_or("Terminal not found")?;
    master
        .lock()
        .unwrap()
        .resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn kill_terminal(state: State<'_, TerminalState>, id: String) -> Result<(), String> {
    let mut masters = state.masters.lock().unwrap();
    let mut writers = state.writers.lock().unwrap();
    masters.remove(&id);
    writers.remove(&id);
    Ok(())
}