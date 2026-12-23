mod session;
mod model;
mod server;
mod tools;
mod git;
mod monitor;
mod voice;
mod vision;
mod automation;

use tauri::State;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_fs::init())
        .invoke_handler(tauri::generate_handler![
            // Session commands
            session::create_session,
            session::list_sessions,
            session::send_message,
            session::compress_session,
            // Model commands
            model::list_models,
            model::set_active_model,
            // Server commands
            server::start_server,
            server::stop_server,
            server::server_status,
            // System monitor
            monitor::get_system_stats,
            // Git commands
            git::git_status,
            git::git_diff,
            git::git_stage,
            git::git_commit,
            git::git_log,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
