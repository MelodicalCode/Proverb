mod session;
mod model;
mod server;
mod tools;
mod git;
mod monitor;
mod voice;
mod vision;
mod automation;
mod terminal;

use tauri::{Manager, State};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let session_state = session::SessionState::new().expect("failed to init session db");
    tauri::Builder::default()
        .manage(monitor::MonitorState::new())
        .manage(terminal::TerminalState::new())
        .manage(server::ServerState::new())
        .manage(session_state)
        .manage(model::ModelState::new())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_fs::init())
        .invoke_handler(tauri::generate_handler![
            // Session commands
            session::create_session,
            session::list_sessions,
            session::get_session_messages,
            session::send_message,
            session::compress_session,
            // Model commands
            model::list_models,
            model::set_active_model,
            model::get_active_model,
            // Server commands
            server::list_servers,
            server::start_server,
            server::stop_server,
            server::server_status,
            server::probe_server_models,
            server::server_log,
            server::list_server_models,
            server::get_server_model,
            server::switch_server_model,
            server::download_server_model,
            server::fetch_available_models,
            server::get_server_config,
            server::save_server_config,
            // System monitor
            monitor::get_system_stats,
            // Terminal
            terminal::spawn_terminal,
            terminal::write_terminal,
            terminal::resize_terminal,
            terminal::kill_terminal,
            // Web tools
            tools::web::fetch_url,
            tools::web::web_search,
            // Speech
            tools::speech::start_recording,
            tools::speech::stop_recording,
            tools::speech::list_input_devices,
            tools::speech::get_input_device,
            tools::speech::set_input_device,
            tools::speech::start_input_level,
            tools::speech::stop_input_level,
            // Git commands
            git::git_status,
            git::git_diff,
            git::git_stage,
            git::git_commit,
            git::git_log,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // Kill servers started by Proverb when the app exits;
            // externally-started servers are left running.
            if matches!(event, tauri::RunEvent::Exit | tauri::RunEvent::ExitRequested { .. }) {
                let state = app.state::<server::ServerState>();
                state.shutdown_all();
            }
        });
}
