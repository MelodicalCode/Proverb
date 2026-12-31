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
mod canvas;
mod flow_runner;
mod chat_tools;
mod coverage;
#[cfg(all(test, target_os = "linux"))]
mod diagnose_integration_tests;
#[cfg(all(test, target_os = "linux"))]
mod pipeline_integration_tests;
mod desktop;
mod window_state;

use tauri::Manager;

/// Set up panic logging to capture Rust panics in production.
fn setup_panic_logger() {
    std::panic::set_hook(Box::new(|panic_info| {
        let location = panic_info.location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());

        let message = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
            *s
        } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
            s.as_str()
        } else {
            "unknown panic"
        };

        let log_line = format!(
            "[PANIC] {} at {}\n",
            message, location
        );

        // Write to log file in app data directory
        if let Some(data_dir) = dirs::data_dir() {
            let log_dir = data_dir.join("proverb").join("logs");
            let _ = std::fs::create_dir_all(&log_dir);
            let log_file = log_dir.join(format!("panic-{}.log", chrono::Local::now().format("%Y%m%d-%H%M%S")));
            let _ = std::fs::write(&log_file, &log_line);
        }

        // Also print to stderr for dev mode
        eprintln!("{}", log_line);
    }));
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    setup_panic_logger();
    #[cfg(target_os = "linux")]
    let desktop_integration = desktop::integrate_appimage();

    let session_state = std::sync::Arc::new(session::SessionState::new().expect("failed to init session db"));
    // Register the session store process-wide so the flow runner's tool engine
    // (search_chat_history) can read chat history without Tauri state.
    session::init_global_session_state(std::sync::Arc::clone(&session_state));
    tauri::Builder::default()
        .manage(monitor::MonitorState::new())
        .manage(terminal::TerminalState::new())
        .manage(server::ServerState::new())
        .manage(session_state)
        .manage(model::ModelState::new())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_log::Builder::new()
            .target(tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::LogDir {
                file_name: Some("proverb".to_string()),
            }))
            .target(tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::Webview))
            .level(log::LevelFilter::Info)
            .build())
        .setup(move |app| {
            log::info!("Proverb app starting up");
            #[cfg(target_os = "linux")]
            if let Err(error) = desktop_integration {
                log::warn!("Could not integrate AppImage desktop icon: {error}");
            }

            // Set the window icon explicitly so the title bar / taskbar shows
            // the app icon even in dev mode (where the bundled icon may not
            // be picked up by the window manager).
            if let Some(win) = app.get_webview_window("main") {
                if let Ok(icon) = tauri::image::Image::from_bytes(include_bytes!("../icons/128x128.png")) {
                    let _ = win.set_icon(icon);
                }
            }
            window_state::install(app)?;

            // Sweep screenshot folders orphaned by previous crashes: any
            // session folder not backed by a database row is stale.
            {
                let state = app.state::<std::sync::Arc<session::SessionState>>();
                let known = state.all_session_ids();
                tools::screenshot::cleanup_orphaned_screenshots(&known);
            }

            // Dev-only: Tauri webviews on Linux don't get browser-style
            // reload shortcuts (Ctrl+R / F5), so register them explicitly.
            #[cfg(debug_assertions)]
            {
                use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut, ShortcutState};
                use tauri_plugin_global_shortcut::GlobalShortcutExt;
                let reload = |app: &tauri::AppHandle| {
                    if let Some(win) = app.get_webview_window("main") {
                        let _ = win.eval("location.reload()");
                    }
                };
                let handler = move |app: &tauri::AppHandle, _shortcut: &Shortcut, event: tauri_plugin_global_shortcut::ShortcutEvent| {
                    if event.state == ShortcutState::Pressed {
                        reload(app);
                    }
                };
                app.global_shortcut()
                    .on_shortcut(Shortcut::new(Some(Modifiers::CONTROL), Code::KeyR), handler)?;
                app.global_shortcut()
                    .on_shortcut(Shortcut::new(None, Code::F5), handler)?;
            }
            Ok(())
        })
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            tools::browser::browser_readiness,
            tools::browser::setup_browser_dependencies,
            tools::browser::cancel_browser_setup,
            // PDF export (headless Chromium via the browser tooling stack)
            tools::pdf::export_message_pdf,
            tools::pdf::export_session_pdf,
            // Ephemeral chat image presentation
            tools::image_store::list_session_images,
            tools::image_store::read_session_image,
            tools::image_store::save_session_image,
            tools::image_store::write_image_file,
            // Session commands
            session::create_session,
            session::list_sessions,
            session::get_session_messages,
            session::send_message,
            session::delete_message,
            session::forward_message,
            session::get_session_context_usage,
            session::compress_session,
            session::set_session_repo,
            session::set_session_server,
            session::set_session_flow,
            session::set_session_disabled_tools,
            session::set_session_forced_manual_tools,
            session::get_session_flow,
            session::rename_session,
            session::close_session,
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
            server::list_custom_server_models,
            server::server_log,
            server::list_server_models,
            server::get_server_model,
            server::switch_server_model,
            server::download_server_model,
            server::install_server,
            server::update_server,
            server::get_server_update_log,
            server::fetch_available_models,
            server::get_server_config,
            server::save_server_config,
            server::save_server_config_as_new,
            server::list_basalt_configs,
            server::get_basalt_config_models,
            server::get_active_basalt_config_name,
            server::set_basalt_config,
            server::get_custom_server_config,
            server::add_custom_server,
            server::update_custom_server,
            server::remove_custom_server,
            server::resolve_chat_server,
            server::get_default_server,
            server::save_default_server,
            server::get_stt_endpoint,
            server::save_stt_endpoint,
            server::get_agent_canvas_settings,
            server::save_agent_canvas_settings,
            server::check_server_available,
            // System monitor
            monitor::get_system_stats,
            // Agent canvas flows
            canvas::list_flows,
            canvas::load_flow,
            canvas::save_flow,
            canvas::create_flow,
            canvas::delete_flow,
            canvas::set_active_flow,
            canvas::get_active_flow_id,
            canvas::export_flow,
            canvas::import_flow,
            // Flow execution engine
            flow_runner::list_tool_definitions,
            flow_runner::run_flow,
            flow_runner::stop_flow,
            flow_runner::stop_chat,
            flow_runner::resolve_tool_limit_prompt,
            flow_runner::coverage_gate::resolve_coverage_decision,
            flow_runner::resolve_tool_approval,
            flow_runner::set_tool_permission,
            flow_runner::set_chat_disabled_tools,
            flow_runner::set_chat_forced_manual_tools,
            flow_runner::resolve_plan_questions,
            flow_runner::resolve_plan_feedback,
            flow_runner::resolve_plan_approval,
            flow_runner::resolve_user_confirmation,
            flow_runner::resolve_instruction_proposal,
            flow_runner::resolve_sudo_request,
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
            git::git_working_diff,
            git::git_stage,
            git::git_unstage,
            git::git_commit,
            git::git_unpushed_count,
            git::git_push,
            git::git_stash,
            git::git_stash_pop,
            git::git_undo_commit,
            git::git_amend,
            git::git_pull_rebase,
            git::git_conflicted_files,
            git::git_conflict_side,
            git::git_resolve_file,
            git::git_continue_merge,
            git::git_abort_merge,
            git::git_log,
            git::list_github_repos,
            git::git_branches,
            git::git_current_branch,
            git::git_checkout,
            git::git_fetch_branches,
            git::git_create_branch,
            git::git_list_remote_branches,
            git::get_home_dir,
            git::list_subdirectories,
            git::git_clone_repo,
            git::git_graph_log,
            git::git_delete_branch,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // Kill servers started by Proverb when the app exits;
            // externally-started servers are left running. In dev builds with
            // dev mode enabled, the servers Proverb started are ALSO left
            // running, so an external dev session (e.g. `npm run tauri dev`)
            // can take over without restarting them. Dev mode is debug-only
            // and never present in production builds.
            if matches!(event, tauri::RunEvent::Exit | tauri::RunEvent::ExitRequested { .. }) {
                #[cfg(debug_assertions)]
                let dev_mode = server::load_settings().dev_mode;
                #[cfg(not(debug_assertions))]
                let dev_mode = false;
                if !dev_mode {
                    let state = app.state::<server::ServerState>();
                    state.shutdown_all();
                }
                app.state::<terminal::TerminalState>().shutdown(app);
            }
        });
}
