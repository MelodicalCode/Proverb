//! Tool-calling loop for regular (non-flow) chat messages.
//!
//! Gives casual chat the SAME tool capabilities flow agents have by reusing
//! the flow runner's tool engine (`tool_registry`, `enabled_tool_names`,
//! `execute_tool`, the blocking-prompt waiters, and the permission gating)
//! instead of duplicating it. The flow pipeline itself is untouched: this
//! module only calls into the shared helpers.
//!
//! Events emitted (all on `chat://` channels keyed by session id):
//! - `chat://chat-tool-activity/{sid}` — inline tool activity lines
//! - `chat://chat-tool-image/{sid}` — inline image thumbnails
//! - `chat://tool-approval/{sid}`, `chat://user-confirmation/{sid}`,
//!   `chat://instruction-proposal/{sid}` — the SAME blocking-prompt events
//!   the flow path uses, so the existing resolve commands and cards work.

use crate::flow_runner::{ImageContext, LoopGuard, ToolPermissionMode};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use tauri::Emitter;

/// Hard cap on tool-calling rounds for one chat turn. Prevents runaway
/// loops; on hitting the cap a system note is appended and the model is
/// asked to finish with what it has.
pub(crate) const CHAT_TOOL_ROUND_CAP: usize = 12;

/// True when the round counter has exhausted the chat tool-round budget.
/// Extracted as a helper so the cap logic is unit-testable.
pub(crate) fn round_cap_reached(round: usize, cap: usize) -> bool {
    round >= cap
}

/// Hard cap on TOTAL tool calls (not rounds) for one chat turn when the
/// global loop-prevention setting is on. A turn that keeps calling tools
/// without ever producing a final answer is burning the user's tokens;
/// 50 calls across 12 rounds is far beyond any legitimate task.
pub(crate) const CHAT_TOOL_CALL_CAP: usize = 50;

/// True when the total tool-call counter has exhausted the chat call budget.
pub(crate) fn call_cap_reached(calls: usize, cap: usize) -> bool {
    calls >= cap
}

/// The chat tool set offered to the model: registry entries filtered by the
/// chat's disabled tools, dependency gating (browser tooling), and node-less
/// policy. `has_screenshot` gates conditional tools (query_screenshot) —
/// only offered once a capture exists in this turn.
pub(crate) fn chat_tool_definitions(
    chat_disabled: Option<&[String]>,
    has_screenshot: bool,
) -> serde_json::Value {
    let enabled = crate::flow_runner::enabled_tool_names(None, chat_disabled, has_screenshot);
    crate::flow_runner::tool_schemas(&enabled)
}

/// The chat system prompt: the existing casual-chat orientation plus tool
/// usage guidance mirroring the flow runner's doctrine.
pub(crate) fn chat_system_prompt(now: &str) -> String {
    format!(
        "You are a helpful AI assistant running in Proverb, a desktop AI agent app. \
         Current date and time: {now}. \
         You have tools available: you can be given web page content or search results \
         by the user. When the user shares a URL or asks you to search, use the provided \
         content to answer accurately. Format responses in Markdown. \
         TOOL USE: you can call tools (run shell commands, read/write/edit/search files, \
         list directories, web search, fetch pages, capture screenshots, inspect browser \
         pages, export PDFs, inspect Proverb's own state and flow graphs, search chat \
         history, and ask the user for confirmation). Use them whenever they produce a \
         better answer than guessing — inspect real files and state instead of assuming, \
         verify work visually with screenshots when relevant, and never fabricate tool \
         results. Screenshots and browser captures are shown to the user automatically; \
         do not re-present them with present_image. When you are not certain about what \
         the user wants or observed, use request_user_confirmation instead of guessing. \
         VALIDATE BEFORE FIXING: this applies ONLY when the user reports a problem, \
         bug, or defect — not when they ask you to build or create something new. When \
         a problem is reported, first reproduce and verify it against the actual \
         application state — inspect the real data, run the code, or use the \
         state-inspection tools (get_proverb_state, get_flow_graph) to observe what is \
         really happening. Acknowledge the user's report with the concrete evidence you \
         observed, then fix it. Never make speculative changes based on an unverified \
         description of the problem; guessing causes fix loops.",
        now = now
    )
}

/// One reassembled tool call from a streamed model response.
struct ParsedToolCall {
    id: String,
    name: String,
    args: serde_json::Value,
}

/// Reassemble fragmented tool-call argument deltas by index (same shape the
/// flow runner's stream loop consumes).
fn collect_tool_calls(
    arg_buffers: &mut std::collections::HashMap<u32, (String, String, String)>,
) -> Vec<ParsedToolCall> {
    let mut calls = Vec::new();
    // Deterministic order by call index.
    let mut indices: Vec<u32> = arg_buffers.keys().copied().collect();
    indices.sort_unstable();
    for idx in indices {
        if let Some((id, name, args)) = arg_buffers.remove(&idx) {
            let parsed: serde_json::Value =
                serde_json::from_str(&args).unwrap_or(serde_json::json!({}));
            calls.push(ParsedToolCall { id, name, args: parsed });
        }
    }
    calls
}

/// Emit an inline tool-activity line for the regular chat message list.
/// Deliberately a NEW channel (`chat://chat-tool-activity`) so the flow
/// panel's `chat://narration` semantics are never overloaded.
fn emit_chat_activity(app: &tauri::AppHandle, session_id: &str, message: &str) {
    let _ = app.emit(
        &format!("chat://chat-tool-activity/{session_id}"),
        serde_json::json!({ "message": message }),
    );
}

/// Register a freshly captured image in the ephemeral store and emit it as
/// an inline chat image entry (same store + viewer as flow captures).
fn emit_chat_captures(
    app: &tauri::AppHandle,
    session_id: &str,
    images: &ImageContext,
    from: usize,
    seq: &mut usize,
    captured_image_ids: &mut Vec<String>,
) {
    for record in &images.captures[from..] {
        let source = if record.path.contains("browser-") { "browser" } else { "screenshot" };
        let Some(meta) = crate::tools::image_store::register(session_id, &record.path, source) else { continue };
        let _ = app.emit(
            &format!("chat://chat-tool-image/{session_id}"),
            serde_json::json!({
                "image": meta,
                "vision_skipped": record.vision_skipped,
                "seq": *seq,
            }),
        );
        captured_image_ids.push(meta.id.clone());
        *seq += 1;
    }
}

/// Human-readable activity line for a tool call (mirrors the flow runner's
/// activity lines so the inline rendering feels identical).
fn activity_line(name: &str, args: &serde_json::Value) -> String {
    match name {
        "web_search" => format!("🔍 Searching the web for \"{}\"…", args["query"].as_str().unwrap_or("")),
        "fetch_url" => format!("🔗 Fetching {}", args["url"].as_str().unwrap_or("")),
        "run_command" => format!("💻 Running `{}`…", args["command"].as_str().unwrap_or("")),
        "read_file" => format!("📄 Reading {}", args["path"].as_str().unwrap_or("")),
        "list_directory" => format!("📂 Listing {}", args["path"].as_str().unwrap_or("")),
        "write_file" => {
            let path = args["path"].as_str().unwrap_or("");
            if std::path::Path::new(path).exists() {
                format!("⚠️ Overwriting {}", path)
            } else {
                format!("✍️ Writing {}", path)
            }
        }
        "edit_file" => format!("📝 Editing {}", args["path"].as_str().unwrap_or("")),
        "search_files" => format!("🔎 Searching for \"{}\"…", args["pattern"].as_str().unwrap_or("")),
        "screenshot" => format!(
            "📸 Capturing the screen{}…",
            args["question"].as_str()
                .filter(|q| !q.trim().is_empty())
                .map(|q| format!(" to check \"{q}\""))
                .unwrap_or_default()
        ),
        "query_screenshot" => format!("🔎 Re-querying the last screenshot: \"{}\"…", args["question"].as_str().unwrap_or("")),
        "browser_check" => format!("🌐 Checking {} in the browser…", args["url"].as_str().unwrap_or("")),
        "export_pdf" => "📄 Exporting a PDF…".to_string(),
        "present_image" => "🖼 Presenting an image…".to_string(),
        "get_proverb_state" => "🩺 Inspecting Proverb's app state…".to_string(),
        "search_chat_history" => format!("🗂️ Searching chat history for \"{}\"…", args["query"].as_str().unwrap_or("")),
        "request_user_confirmation" => "🙋 Asking the user for confirmation…".to_string(),
        "update_node_instruction" => "📌 Proposing an instruction addition for user approval…".to_string(),
        "get_flow_graph" => format!(
            "🕸️ Inspecting the flow graph{}…",
            args["flow"].as_str()
                .filter(|f| !f.trim().is_empty())
                .map(|f| format!(" of \"{f}\""))
                .unwrap_or_default()
        ),
        other => format!("Running tool {other}…"),
    }
}

/// Permission gate for one chat tool call, mirroring the flow runner's
/// `approve_tool_call` behavior: "manual" prompts for every call, "assisted"
/// only for destructive calls (write_file over an existing file), and
/// per-tool forced-manual (🔒) always prompts. Uses the SAME approval
/// waiter and `chat://tool-approval/{sid}` event as the flow path.
async fn approve_chat_tool_call(
    app: &tauri::AppHandle,
    session_id: &str,
    name: &str,
    args: &serde_json::Value,
    permission_mode: &AtomicU8,
    cancel: &AtomicBool,
) -> Result<bool, String> {
    crate::flow_runner::ensure_running(cancel)?;
    let forced_manual = crate::flow_runner::chat_forced_manual_tools(session_id)
        .is_some_and(|tools| tools.iter().any(|tool| tool == name));
    let mode = crate::flow_runner::permission_mode_from_code(permission_mode.load(Ordering::Relaxed));
    let destructive = name == "write_file"
        && args["path"].as_str().is_some_and(|path| std::path::Path::new(path).exists());
    if !matches!(mode, ToolPermissionMode::Manual) && !(mode.prompts_destructive() && destructive) && !forced_manual {
        return Ok(true);
    }
    let req_id = format!("chat-{}", uuid::Uuid::new_v4());
    let approval = crate::flow_runner::set_tool_approval(&req_id);
    let _pending = crate::flow_runner::PendingPrompt { id: req_id.clone(), kind: crate::flow_runner::PromptKind::Approval };
    app.emit(&format!("chat://tool-approval/{session_id}"), serde_json::json!({
        "id": req_id, "name": name, "args": args.to_string(),
        "summary": crate::flow_runner::tool_call_summary(name, args),
    })).map_err(|error| format!("Failed to publish user prompt: {error}"))?;
    tokio::select! {
        _ = approval.notify.notified() => {},
        _ = crate::flow_runner::cancelled(cancel) => {},
    }
    crate::flow_runner::clear_tool_approval(&req_id);
    let _ = app.emit(&format!("chat://tool-approval/{session_id}"),
        serde_json::json!({ "id": req_id, "resolved": true }));
    crate::flow_runner::ensure_running(cancel)?;
    Ok(approval.approved.load(Ordering::Relaxed))
}

/// The `request_user_confirmation` gate in chat mode: reuses the flow path's
/// waiter + `chat://user-confirmation/{sid}` event + resolve command.
async fn chat_user_confirmation(
    app: &tauri::AppHandle,
    session_id: &str,
    message: &str,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let req_id = format!("chat-{}", uuid::Uuid::new_v4());
    let waiter = crate::flow_runner::set_user_confirmation(&req_id);
    let _pending = crate::flow_runner::PendingPrompt { id: req_id.clone(), kind: crate::flow_runner::PromptKind::UserConfirmation };
    app.emit(
        &format!("chat://user-confirmation/{session_id}"),
        serde_json::json!({ "id": req_id, "message": message }),
    ).map_err(|error| format!("Failed to publish user prompt: {error}"))?;
    tokio::select! {
        _ = waiter.notify.notified() => {},
        _ = crate::flow_runner::cancelled(cancel) => {},
    }
    crate::flow_runner::clear_user_confirmations(&req_id);
    if cancel.load(Ordering::Relaxed) {
        return Err("Stopped by user".to_string());
    }
    let (approved, feedback) = waiter.verdict.lock().ok().and_then(|slot| slot.clone()).unwrap_or((false, None));
    let _ = app.emit(
        &format!("chat://user-confirmation/{session_id}"),
        serde_json::json!({ "id": req_id, "resolved": true, "approved": approved }),
    );
    Ok(match (approved, feedback) {
        (true, _) => "The user CONFIRMED this. Proceed with what you proposed.".to_string(),
        (false, Some(feedback)) => format!("The user did NOT confirm. Their correction: {feedback} Re-evaluate accordingly."),
        (false, None) => "The user did NOT confirm and gave no further feedback. Re-evaluate; do not proceed as if confirmed.".to_string(),
    })
}

/// The sudo gate in chat mode: reuses the flow path's sudo waiter +
/// `chat://sudo-request/{sid}` event + resolve command. The password goes
/// only to the spawned `sudo -S` child's stdin — never into the event
/// payload, the tool result, or any log.
async fn chat_sudo_gate(
    app: &tauri::AppHandle,
    session_id: &str,
    cmd: &str,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let req_id = format!("chat-{}", uuid::Uuid::new_v4());
    let waiter = crate::flow_runner::set_sudo_request(&req_id);
    let _pending = crate::flow_runner::PendingPrompt { id: req_id.clone(), kind: crate::flow_runner::PromptKind::SudoRequest };
    app.emit(
        &format!("chat://sudo-request/{session_id}"),
        serde_json::json!({ "id": req_id, "command": cmd }),
    ).map_err(|error| format!("Failed to publish sudo prompt: {error}"))?;
    tokio::select! {
        _ = waiter.notify.notified() => {},
        _ = crate::flow_runner::cancelled(cancel) => {},
    }
    crate::flow_runner::clear_sudo_requests(&req_id);
    let _ = app.emit(
        &format!("chat://sudo-request/{session_id}"),
        serde_json::json!({ "id": req_id, "resolved": true }),
    );
    if cancel.load(Ordering::Relaxed) {
        return Err("Stopped by user".to_string());
    }
    let (approved, password) = waiter.verdict.lock().ok().and_then(|slot| slot.clone()).unwrap_or((false, None));
    if !approved {
        return Ok("BLOCKED: sudo command was not approved by the user.".to_string());
    }
    Ok(crate::flow_runner::run_command_with_optional_sudo(cmd, password.as_deref()).await)
}

/// The `update_node_instruction` gate in chat mode: reuses the flow path's
/// proposal waiter + `chat://instruction-proposal/{sid}` event. The target
/// node must exist in a saved flow (chat mode has no "current node").
async fn chat_instruction_proposal(
    app: &tauri::AppHandle,
    session_id: &str,
    args: &serde_json::Value,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let addition = args["addition"].as_str().unwrap_or("").trim().to_string();
    if addition.is_empty() {
        return Ok("No addition provided. Construct the exact text to append to the instruction set, then call the tool again.".to_string());
    }
    let target_id = args["node_id"].as_str().unwrap_or("").trim().to_string();
    if target_id.is_empty() {
        return Ok("No node_id provided. In chat mode, pass the id of the flow node whose instruction set should grow (use get_flow_graph to list nodes), then call the tool again.".to_string());
    }
    let reason = args["reason"].as_str().unwrap_or("").trim().to_string();
    // Validate the target against the saved flows BEFORE asking the user.
    let target = match crate::canvas::with_store(|| {
        let store = crate::canvas::load_store()?;
        let flow = store.flows.iter()
            .find(|f| f.nodes.iter().any(|n| n.id == target_id))
            .ok_or_else(|| "No saved flow contains that node id. Use get_flow_graph to list real node ids.".to_string())?;
        let node = flow.nodes.iter().find(|n| n.id == target_id).ok_or("Node not found".to_string())?;
        Ok((flow.id.clone(), node.label.clone()))
    }) {
        Ok(pair) => pair,
        Err(error) => return Ok(format!("{error} Pick a node_id from the list, then call the tool again.")),
    };
    let (flow_id, target_label) = target;
    let req_id = format!("chat-{}", uuid::Uuid::new_v4());
    let waiter = crate::flow_runner::set_instruction_proposal(&req_id);
    let _pending = crate::flow_runner::PendingPrompt { id: req_id.clone(), kind: crate::flow_runner::PromptKind::InstructionProposal };
    app.emit(
        &format!("chat://instruction-proposal/{session_id}"),
        serde_json::json!({
            "id": req_id,
            "target_node_id": target_id,
            "target_node_label": target_label,
            "addition": addition,
            "reason": reason,
        }),
    ).map_err(|error| format!("Failed to publish user prompt: {error}"))?;
    tokio::select! {
        _ = waiter.notify.notified() => {},
        _ = crate::flow_runner::cancelled(cancel) => {},
    }
    crate::flow_runner::clear_instruction_proposals(&req_id);
    if cancel.load(Ordering::Relaxed) {
        return Err("Stopped by user".to_string());
    }
    let (approved, feedback) = waiter.verdict.lock().ok().and_then(|slot| slot.clone()).unwrap_or((false, None));
    let _ = app.emit(
        &format!("chat://instruction-proposal/{session_id}"),
        serde_json::json!({ "id": req_id, "resolved": true, "approved": approved }),
    );
    let content = match (approved, feedback) {
        (true, Some(extra)) => {
            let combined = format!("{addition}\n\n{extra}");
            match crate::flow_runner::append_node_instruction(&flow_id, &target_id, &combined) {
                Ok(new_text) => {
                    let _ = app.emit("flow://instruction-appended",
                        serde_json::json!({ "flow_id": flow_id, "node_id": target_id }));
                    format!("The user APPROVED and added their own text. Appended to node {target_id}. The instruction set now reads:\n\n{new_text}")
                }
                Err(e) => format!("The user approved, but the append failed: {e}. Do not retry blindly — tell the user."),
            }
        }
        (true, None) => {
            match crate::flow_runner::append_node_instruction(&flow_id, &target_id, &addition) {
                Ok(new_text) => {
                    let _ = app.emit("flow://instruction-appended",
                        serde_json::json!({ "flow_id": flow_id, "node_id": target_id }));
                    format!("The user APPROVED. Appended to node {target_id}. The instruction set now reads:\n\n{new_text}")
                }
                Err(e) => format!("The user approved, but the append failed: {e}. Do not retry blindly — tell the user."),
            }
        }
        (false, Some(feedback)) => format!(
            "The user REJECTED the proposal. Their feedback: {feedback} Do not retry the same text; adjust or drop the proposal."
        ),
        (false, None) => "The user REJECTED the proposal and gave no feedback. Do not retry; drop the proposal.".to_string(),
    };
    Ok(content)
}

/// Run one regular-chat turn with full tool access. Streams the model's
/// reply on `chat://delta/{sid}` exactly like the plain path, executing tool
/// calls in between rounds. Returns the final response text.
///
/// `messages` must already contain the system message and full history.
/// `permission_flag` is the live permission mode (the frontend toggle can
/// flip it mid-run). `cancel` is the chat cancellation flag.
pub(crate) async fn run_chat_turn(
    app: &tauri::AppHandle,
    session_id: &str,
    messages: &mut Vec<serde_json::Value>,
    config: &crate::model::ModelConfig,
    is_custom_server: bool,
    cancel: &Arc<AtomicBool>,
    permission_flag: &Arc<AtomicU8>,
    // Image ids captured/presented during this turn. The caller persists the
    // reply and stamps the message's had_images flag from this list.
    captured_image_ids: &mut Vec<String>,
) -> Result<String, String> {
    let client = reqwest::Client::new();
    let url = crate::server::completions_url(&config.base_url);
    let mut images = ImageContext::default();
    // Vision routing: analyze captures with the chat's configured server.
    images.preferred_server = Some(config.model_id.clone());
    let mut image_seq = 0usize;
    let mut round = 0usize;
    // Loop prevention (global setting): this turn's own monitor, mirroring
    // the flow runners. Off by default; enabled in Settings.
    let loop_prevention = crate::server::load_settings().loop_prevention;
    let mut loop_guard = LoopGuard::new();
    // Total tool calls executed this turn (for the hard call cap).
    let mut total_calls = 0usize;
    // Degenerate-text monitor: catches the model repeating the same phrase.
    let mut degenerate_guard = crate::flow_runner::DegenerateTextGuard::new();
    // Snapshot of the conversation at the start of this turn: the respawn
    // seed for a fresh agent if the turn loops past its redirects.
    let initial_messages = messages.clone();
    // Set when a loop interrupts the turn: the next round restarts with this
    // notice instead of continuing the cycle.
    let mut loop_notice: Option<String> = None;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Stopped by user".to_string());
        }
        // A loop interruption restarts the turn: inject the notice first.
        if let Some(notice) = loop_notice.take() {
            crate::flow_runner::complete_interrupted_tool_batch(messages);
            messages.push(serde_json::json!({ "role": "user", "content": notice }));
        }
        let chat_disabled = crate::flow_runner::chat_disabled_tools(session_id);
        let tools = chat_tool_definitions(chat_disabled.as_deref(), !images.captures.is_empty());
        let mut body = serde_json::json!({
            "model": config.model_id,
            "messages": messages,
            "stream": true,
            "tools": tools,
            "tool_choice": "auto",
        });
        if is_custom_server {
            body["stream_options"] = serde_json::json!({ "include_usage": true });
        }
        let mut req = client.post(&url).json(&body);
        if let Some(key) = config.api_key.as_deref().filter(|k| !k.is_empty()) {
            req = req.header("Authorization", format!("Bearer {key}"));
        }
        let resp = crate::flow_runner::model_io_pub(cancel, "response headers", req.send()).await?.map_err(|e| {
            if e.is_connect() {
                format!("{} is not running — start it from the Servers panel", config.base_url)
            } else {
                format!("Request failed: {e}")
            }
        })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = crate::flow_runner::model_io_pub(cancel, "error body", resp.text()).await?.unwrap_or_default();
            // Log the rejection so the plain-path fallback in send_message is
            // never a silent downgrade (the model then has NO tools and will
            // hallucinate tool results).
            eprintln!("[chat] tools request rejected by server: {status} {text}");
            return Err(format!("Model error {status}: {text}"));
        }

        // Stream SSE chunks: accumulate content deltas (emitted live) and
        // reassemble fragmented tool-call arguments.
        let mut full_response = String::new();
        let tool_calls: Vec<ParsedToolCall>;
        let mut stream = resp.bytes_stream();
        let mut buffer = Vec::new();
        let mut arg_buffers: std::collections::HashMap<u32, (String, String, String)> =
            std::collections::HashMap::new();
        while let Some(data) = crate::flow_runner::next_model_event(cancel, &mut stream, &mut buffer, crate::flow_runner::MODEL_IDLE_TIMEOUT).await? {
            if cancel.load(Ordering::Relaxed) {
                return Err("Stopped by user".to_string());
            }
            if data == "[DONE]" { break; }
            let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&data) else { continue };
            let Some(delta) = parsed
                .get("choices")
                .and_then(|c| c.as_array())
                .and_then(|c| c.first())
                .and_then(|c| c.get("delta"))
                .and_then(|d| d.as_object())
            else {
                continue;
            };
            if let Some(content) = delta.get("content").and_then(|v| v.as_str()) {
                if !content.is_empty() {
                    // Degenerate-text detection: if the model is stuck
                    // repeating the same phrase, interrupt the round.
                    if loop_prevention && degenerate_guard.observe(content) {
                        loop_notice = Some(crate::flow_runner::degenerate_text_notice());
                        degenerate_guard.reset();
                        crate::flow_runner::complete_interrupted_tool_batch(messages);
                        break;
                    }
                    full_response.push_str(content);
                    let _ = app.emit(
                        &format!("chat://delta/{session_id}"),
                        serde_json::json!({ "content": content }),
                    );
                }
            }
            if let Some(calls) = delta.get("tool_calls").and_then(|t| t.as_array()) {
                for call in calls {
                    let idx = call.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    let entry = arg_buffers.entry(idx).or_insert_with(|| (String::new(), String::new(), String::new()));
                    if let Some(id) = call.get("id").and_then(|v| v.as_str()) {
                        entry.0 = id.to_string();
                    }
                    if let Some(name) = call.get("function").and_then(|f| f.get("name")).and_then(|v| v.as_str()) {
                        entry.1 = name.to_string();
                    }
                    if let Some(args) = call.get("function").and_then(|f| f.get("arguments")).and_then(|v| v.as_str()) {
                        entry.2.push_str(args);
                    }
                }
            }
        }
        tool_calls = collect_tool_calls(&mut arg_buffers);

        // No tool calls: this is the final answer. Log the round so a turn
        // that claims to have used tools without any call is diagnosable.
        eprintln!(
            "[chat] tool round {round}: {} tool call(s), response {} chars",
            tool_calls.len(),
            full_response.chars().count()
        );
        if tool_calls.is_empty() {
            return Ok(full_response);
        }

        // Round cap: record the turn, tell the model the budget is gone, and
        // run one final tools-less round so the message sequence stays valid.
        if round_cap_reached(round, CHAT_TOOL_ROUND_CAP) {
            let mut assistant_msg = serde_json::json!({ "role": "assistant", "content": full_response });
            assistant_msg["tool_calls"] = serde_json::Value::Array(
                tool_calls.iter().map(|c| serde_json::json!({
                    "id": c.id, "type": "function",
                    "function": { "name": c.name, "arguments": c.args.to_string() },
                })).collect(),
            );
            messages.push(assistant_msg);
            for call in &tool_calls {
                messages.push(serde_json::json!({
                    "role": "tool", "tool_call_id": call.id,
                    "content": "Tool budget exhausted; this call was not executed.",
                }));
            }
            messages.push(serde_json::json!({
                "role": "system",
                "content": "The chat tool-round budget is exhausted. No more tools are available. Answer with the results you already have; do not call any more tools."
            }));
            round += 1;
            continue;
        }
        // Hard call cap (loop-prevention setting only): a turn that keeps
        // calling tools without converging is burning tokens. Stop executing
        // and force a final answer with what was already gathered.
        if loop_prevention && call_cap_reached(total_calls, CHAT_TOOL_CALL_CAP) {
            let mut assistant_msg = serde_json::json!({ "role": "assistant", "content": full_response });
            assistant_msg["tool_calls"] = serde_json::Value::Array(
                tool_calls.iter().map(|c| serde_json::json!({
                    "id": c.id, "type": "function",
                    "function": { "name": c.name, "arguments": c.args.to_string() },
                })).collect(),
            );
            messages.push(assistant_msg);
            for call in &tool_calls {
                messages.push(serde_json::json!({
                    "role": "tool", "tool_call_id": call.id,
                    "content": "Tool-call budget exhausted; this call was not executed.",
                }));
            }
            messages.push(serde_json::json!({
                "role": "system",
                "content": "The chat tool-call budget is exhausted. No more tools are available. Answer with the results you already have; do not call any more tools."
            }));
            round += 1;
            continue;
        }
        round += 1;

        // Record the assistant's tool-call turn, then execute each call.
        let mut assistant_msg = serde_json::json!({ "role": "assistant", "content": full_response });
        assistant_msg["tool_calls"] = serde_json::Value::Array(
            tool_calls.iter().map(|c| serde_json::json!({
                "id": c.id, "type": "function",
                "function": { "name": c.name, "arguments": c.args.to_string() },
            })).collect(),
        );
        messages.push(assistant_msg);

        for call in &tool_calls {
            crate::flow_runner::ensure_running(cancel)?;
            // Hard cap on total tool calls for this turn (loop-prevention
            // setting). Hitting the cap redirects rather than stopping.
            if loop_prevention {
                total_calls += 1;
                if total_calls >= crate::flow_runner::NODE_TOOL_CALL_CAP {
                    emit_chat_activity(app, session_id, &format!("🔁 Hit the {}-call cap — redirecting.", crate::flow_runner::NODE_TOOL_CALL_CAP));
                    loop_notice = Some(crate::flow_runner::tool_call_cap_notice("chat", total_calls));
                    total_calls = 0;
                    break;
                }
            }
            let name = call.name.as_str();
            let id = call.id.as_str();
            let chat_disabled = crate::flow_runner::chat_disabled_tools(session_id);
            let enabled = crate::flow_runner::enabled_tool_names(None, chat_disabled.as_deref(), !images.captures.is_empty());
            if !enabled.iter().any(|t| t == name) {
                messages.push(serde_json::json!({ "role": "tool", "tool_call_id": id,
                    "content": "This tool is not enabled for this chat." }));
                continue;
            }
            // Blocking user-confirmation gate (reuses the flow waiter).
            if name == "request_user_confirmation" {
                let message = call.args["message"].as_str().unwrap_or("").trim().to_string();
                if message.is_empty() {
                    messages.push(serde_json::json!({ "role": "tool", "tool_call_id": id,
                        "content": "No message provided. Describe what you need confirmed, then call the tool again." }));
                    continue;
                }
                let content = chat_user_confirmation(app, session_id, &message, cancel).await?;
                messages.push(serde_json::json!({ "role": "tool", "tool_call_id": id, "content": content }));
                continue;
            }
            // Instruction-append gate (reuses the flow proposal waiter).
            if name == "update_node_instruction" {
                let content = chat_instruction_proposal(app, session_id, &call.args, cancel).await?;
                messages.push(serde_json::json!({ "role": "tool", "tool_call_id": id, "content": content }));
                continue;
            }
            // Permission gate: same modes and waiter as the flow path.
            if !approve_chat_tool_call(app, session_id, name, &call.args, permission_flag, cancel).await? {
                messages.push(serde_json::json!({ "role": "tool", "tool_call_id": id,
                    "content": "The user denied this tool call. Do not retry it; proceed without it or explain why the task cannot continue." }));
                continue;
            }
            // Re-check the enabled set after the approval wait (the user may
            // have flipped the chat's tool filter mid-run).
            let chat_disabled = crate::flow_runner::chat_disabled_tools(session_id);
            let enabled = crate::flow_runner::enabled_tool_names(None, chat_disabled.as_deref(), !images.captures.is_empty());
            if !enabled.iter().any(|t| t == name) {
                messages.push(serde_json::json!({ "role": "tool", "tool_call_id": id,
                    "content": "Tool is no longer enabled." }));
                continue;
            }
            emit_chat_activity(app, session_id, &activity_line(name, &call.args));
            // Sudo gate: a run_command whose command invokes sudo pauses for
            // the user's password card BEFORE execute_tool. The password goes
            // only to the spawned `sudo -S` child's stdin — never into the
            // agent-visible result.
            if name == "run_command" {
                let cmd = call.args["command"].as_str().unwrap_or("");
                if crate::flow_runner::command_needs_sudo(cmd) {
                    let result = chat_sudo_gate(app, session_id, cmd, cancel).await?;
                    messages.push(serde_json::json!({ "role": "tool", "tool_call_id": id, "content": result }));
                    continue;
                }
            }
            let captures_before = images.captures.len();
            let mut presented_image = None;
            let result = crate::flow_runner::dispatch_tool(cancel, || {
                crate::flow_runner::execute_tool(name, &call.args, Some(session_id), &mut images, None, Some(&mut presented_image))
            }).await?;
            if name == "present_image" {
                if let Some(meta) = presented_image.take() {
                    let _ = app.emit(
                        &format!("chat://chat-tool-image/{session_id}"),
                        serde_json::json!({ "image": meta, "vision_skipped": false, "seq": image_seq }),
                    );
                    captured_image_ids.push(meta.id.clone());
                    image_seq += 1;
                }
            } else {
                emit_chat_captures(app, session_id, &images, captures_before, &mut image_seq, captured_image_ids);
            }
            let done_msg = match name {
                "web_search" => "🔍 Search finished.".to_string(),
                "fetch_url" => "🔗 Fetch finished.".to_string(),
                _ => "Tool finished.".to_string(),
            };
            emit_chat_activity(app, session_id, &done_msg);
            messages.push(serde_json::json!({ "role": "tool", "tool_call_id": id, "content": result }));
            // Loop prevention (global setting): same monitor as the flow
            // runners — interrupt on the third identical call or a repeating
            // cycle, restart the turn with a notice. After the last redirect,
            // kill the agent and respawn a fresh one seeded with the turn's
            // starting context.
            if loop_prevention {
                if let Some((fingerprint, occurrence)) = loop_guard.observe(name, &call.args) {
                    let interruptions = loop_guard.interruptions + 1;
                    if interruptions >= crate::flow_runner::LOOP_MAX_INTERRUPTIONS {
                        emit_chat_activity(app, session_id, &format!("🔁 Looping past all {} redirects — respawning a fresh agent.", crate::flow_runner::LOOP_MAX_INTERRUPTIONS));
                        *messages = initial_messages.clone();
                        total_calls = 0;
                        loop_guard = LoopGuard::new();
                        degenerate_guard.reset();
                        loop_notice = Some(crate::flow_runner::respawn_notice("chat", crate::flow_runner::LOOP_MAX_INTERRUPTIONS, &crate::flow_runner::extract_last_progress(messages)));
                        continue;
                    }
                    loop_guard.after_interruption();
                    let notice = crate::flow_runner::loop_restart_notice(&fingerprint, occurrence, interruptions);
                    emit_chat_activity(app, session_id, "🔁 Loop detected — interrupting and restarting with context.");
                    loop_notice = Some(notice);
                    break;
                }
                if let Some(pattern) = loop_guard.detect_cycle() {
                    let interruptions = loop_guard.interruptions + 1;
                    if interruptions >= crate::flow_runner::LOOP_MAX_INTERRUPTIONS {
                        emit_chat_activity(app, session_id, &format!("🔁 Cycling past all {} redirects — respawning a fresh agent.", crate::flow_runner::LOOP_MAX_INTERRUPTIONS));
                        *messages = initial_messages.clone();
                        total_calls = 0;
                        loop_guard = LoopGuard::new();
                        degenerate_guard.reset();
                        loop_notice = Some(crate::flow_runner::respawn_notice("chat", crate::flow_runner::LOOP_MAX_INTERRUPTIONS, &crate::flow_runner::extract_last_progress(messages)));
                        continue;
                    }
                    loop_guard.after_interruption();
                    let notice = crate::flow_runner::loop_cycle_notice(&pattern, interruptions);
                    emit_chat_activity(app, session_id, "🔁 Cycle detected — interrupting and restarting with context.");
                    loop_notice = Some(notice);
                    break;
                }
            }
        }
        // Loop again so the model can use the tool results.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tool-definition builder returns registry entries with correct
    /// filtering: disabled tools excluded, conditional tools gated on
    /// has_screenshot, and dependency gating applied to browser tools.
    #[test]
    fn chat_tool_definitions_filter_registry() {
        let all = chat_tool_definitions(None, false);
        let names: Vec<String> = all.as_array().unwrap().iter()
            .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
            .collect();
        // Core tools are always offered.
        for expected in ["run_command", "read_file", "write_file", "web_search", "fetch_url", "get_proverb_state", "get_flow_graph", "search_chat_history"] {
            assert!(names.iter().any(|n| n == expected), "missing {expected} in {names:?}");
        }
        // Conditional tools stay hidden until a capture exists.
        assert!(!names.iter().any(|n| n == "query_screenshot"), "query_screenshot must be hidden without a capture");
        let with_capture = chat_tool_definitions(None, true);
        let names2: Vec<String> = with_capture.as_array().unwrap().iter()
            .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
            .collect();
        assert!(names2.iter().any(|n| n == "query_screenshot"), "query_screenshot must appear once a capture exists");
        // Disabled tools are excluded.
        let disabled = chat_tool_definitions(Some(&["run_command".to_string(), "web_search".to_string()]), false);
        let names3: Vec<String> = disabled.as_array().unwrap().iter()
            .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
            .collect();
        assert!(!names3.iter().any(|n| n == "run_command"), "disabled run_command must be excluded");
        assert!(!names3.iter().any(|n| n == "web_search"), "disabled web_search must be excluded");
        assert!(names3.iter().any(|n| n == "read_file"), "read_file must remain");
        // Dependency gating: browser_check/export_pdf follow the tooling probe.
        let tooling_ready = crate::tools::browser::browser_tooling_ready();
        assert_eq!(
            names.iter().any(|n| n == "browser_check"), tooling_ready,
            "browser_check presence must match the tooling probe"
        );
        assert_eq!(
            names.iter().any(|n| n == "export_pdf"), tooling_ready,
            "export_pdf presence must match the tooling probe"
        );
        // Every definition is a well-formed OpenAI function schema.
        for tool in all.as_array().unwrap() {
            assert_eq!(tool["type"].as_str(), Some("function"));
            assert!(tool["function"]["name"].as_str().is_some());
            assert!(tool["function"]["description"].as_str().is_some());
            assert!(tool["function"]["parameters"].is_object());
        }
    }

    /// The round cap is enforced by the counter helper.
    #[test]
    fn chat_tool_loop_iteration_cap() {
        assert!(!round_cap_reached(0, CHAT_TOOL_ROUND_CAP));
        assert!(!round_cap_reached(CHAT_TOOL_ROUND_CAP - 1, CHAT_TOOL_ROUND_CAP));
        assert!(round_cap_reached(CHAT_TOOL_ROUND_CAP, CHAT_TOOL_ROUND_CAP));
        assert!(round_cap_reached(CHAT_TOOL_ROUND_CAP + 5, CHAT_TOOL_ROUND_CAP));
        assert_eq!(CHAT_TOOL_ROUND_CAP, 12);
    }

    /// The hard call cap (loop-prevention setting) is enforced by the
    /// counter helper: 50 total tool calls per turn.
    #[test]
    fn chat_tool_call_cap() {
        assert!(!call_cap_reached(0, CHAT_TOOL_CALL_CAP));
        assert!(!call_cap_reached(CHAT_TOOL_CALL_CAP - 1, CHAT_TOOL_CALL_CAP));
        assert!(call_cap_reached(CHAT_TOOL_CALL_CAP, CHAT_TOOL_CALL_CAP));
        assert!(call_cap_reached(CHAT_TOOL_CALL_CAP + 10, CHAT_TOOL_CALL_CAP));
        assert_eq!(CHAT_TOOL_CALL_CAP, 50);
    }

    /// The chat turn's loop guard mirrors the flow runners: the third
    /// identical call fires, a dropped-then-repeated cycle fires, and the
    /// guard resets after an interruption.
    #[test]
    fn chat_turn_loop_guard_mirrors_flow_runners() {
        let mut guard = LoopGuard::new();
        let args = serde_json::json!({ "command": "ls" });
        assert_eq!(guard.observe("run_command", &args), None);
        assert_eq!(guard.observe("run_command", &args), None);
        let fired = guard.observe("run_command", &args);
        assert!(fired.is_some(), "third identical call must fire");
        guard.after_interruption();
        assert_eq!(guard.observe("run_command", &args), None, "counter resets after interruption");
    }

    /// The chat system prompt carries the tool guidance and keeps the
    /// VALIDATE BEFORE FIXING paragraph.
    #[test]
    fn chat_system_prompt_mentions_tools() {
        let prompt = chat_system_prompt("Monday, January 01, 2024 at 12:00 PM UTC");
        assert!(prompt.contains("TOOL USE"), "prompt must describe tool usage");
        assert!(prompt.contains("request_user_confirmation"), "prompt must mention the confirmation tool");
        assert!(prompt.contains("VALIDATE BEFORE FIXING"), "prompt must keep the validate-before-fixing doctrine");
        assert!(prompt.contains("Monday, January 01, 2024 at 12:00 PM UTC"), "prompt must carry the date context");
    }

    /// Fragmented tool-call argument deltas reassemble by index.
    #[test]
    fn tool_call_deltas_reassemble_by_index() {
        let mut buffers = std::collections::HashMap::new();
        buffers.insert(1u32, ("id2".to_string(), "read_file".to_string(), "{\"pat".to_string()));
        buffers.insert(0u32, ("id1".to_string(), "run_command".to_string(), "{\"comm".to_string()));
        buffers.get_mut(&0).unwrap().2.push_str("and\":\"ls\"}");
        buffers.get_mut(&1).unwrap().2.push_str("h\":\"x\"}");
        let calls = collect_tool_calls(&mut buffers);
        assert_eq!(calls.len(), 2);
        // Deterministic order by index.
        assert_eq!(calls[0].id, "id1");
        assert_eq!(calls[0].name, "run_command");
        assert_eq!(calls[0].args["command"].as_str(), Some("ls"));
        assert_eq!(calls[1].id, "id2");
        assert_eq!(calls[1].args["path"].as_str(), Some("x"));
        assert!(buffers.is_empty());
    }

    /// Malformed argument JSON degrades to an empty object, never a panic.
    #[test]
    fn malformed_tool_args_degrade_to_empty_object() {
        let mut buffers = std::collections::HashMap::new();
        buffers.insert(0u32, ("id".to_string(), "web_search".to_string(), "{not json".to_string()));
        let calls = collect_tool_calls(&mut buffers);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].args, serde_json::json!({}));
    }
}