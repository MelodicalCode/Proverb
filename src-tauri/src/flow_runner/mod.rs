//! Backend execution engine for Agent Canvas flows.
//!
//! Walks a flow graph from the Start ("input") node, sends each node's
//! instruction to the AI (streaming deltas to the frontend), and routes
//! through decision nodes by matching the AI's reply to an edge label.

use crate::canvas::{CanvasEdge, CanvasNode, Flow};
use futures::StreamExt;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tauri::Emitter;

/// Hard cap on visited nodes so a mis-wired graph can't loop forever.
const MAX_STEPS: usize = 20;

/// Result of a completed flow run.
#[derive(Debug, Clone, Serialize)]
pub struct FlowRunResult {
    pub nodes_visited: usize,
    pub steps: Vec<FlowStepResult>,
    pub final_response: String,
}

/// Per-node outcome recorded during a run.
#[derive(Debug, Clone, Serialize)]
pub struct FlowStepResult {
    pub node_id: String,
    pub node_label: String,
    pub node_type: String,
    pub agent: String,
    pub response: String,
}

/// Cancellation flags for in-flight runs, keyed by flow id. `stop_flow`
/// flips the flag; the run loop checks it between steps.
static RUNNING_FLOWS: Mutex<Option<HashMap<String, Arc<AtomicBool>>>> = Mutex::new(None);

/// Tool-limit extension requests for in-flight runs, keyed by flow id. When
/// a step hits its tool-call limit, the runner waits here for the user to
/// choose: extend the limit or end the step.
static TOOL_LIMIT_WAITERS: Mutex<Option<HashMap<String, Arc<tokio::sync::Notify>>>> =
    Mutex::new(None);

enum ToolLimitChoice {
    Extend,
    Stop,
}

fn set_tool_limit_waiter(flow_id: &str) -> Arc<tokio::sync::Notify> {
    let n = Arc::new(tokio::sync::Notify::new());
    if let Ok(mut map) = TOOL_LIMIT_WAITERS.lock() {
        map.get_or_insert_with(HashMap::new).insert(flow_id.to_string(), n.clone());
    }
    n
}

fn clear_tool_limit_waiter(flow_id: &str) {
    if let Ok(mut map) = TOOL_LIMIT_WAITERS.lock() {
        if let Some(m) = map.as_mut() {
            m.remove(flow_id);
        }
    }
}

/// Resolve a pending tool-limit prompt. Returns false if no prompt is pending.
fn resolve_tool_limit(flow_id: &str, extend: bool) -> bool {
    let notify = {
        let Ok(map) = TOOL_LIMIT_WAITERS.lock() else { return false };
        let Some(m) = map.as_ref() else { return false };
        match m.get(flow_id) {
            Some(n) => n.clone(),
            None => return false,
        }
    };
    if extend {
        EXTEND_TOOL_LIMIT.store(true, Ordering::Relaxed);
    }
    notify.notify_one();
    true
}

/// Set by `extend_tool_limit`; the runner checks and resets it.
static EXTEND_TOOL_LIMIT: AtomicBool = AtomicBool::new(false);

fn set_cancel_flag(flow_id: &str) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    if let Ok(mut map) = RUNNING_FLOWS.lock() {
        map.get_or_insert_with(HashMap::new).insert(flow_id.to_string(), flag.clone());
    }
    flag
}

fn clear_cancel_flag(flow_id: &str) {
    if let Ok(mut map) = RUNNING_FLOWS.lock() {
        if let Some(m) = map.as_mut() {
            m.remove(flow_id);
        }
    }
}

/// Cancellation flags for in-flight direct chat messages (no flow), keyed by
/// session id. `stop_chat` flips the flag; the streaming loop checks it.
static CHAT_CANCELS: Mutex<Option<HashMap<String, Arc<AtomicBool>>>> = Mutex::new(None);

/// Running total of streamed output tokens for in-flight chat flow runs,
/// keyed by session id. Every delta emitted during a chat-mode flow adds to
/// it so the stats footer reflects the whole flow, not just the final reply.
static FLOW_TOKEN_TOTALS: Mutex<Option<HashMap<String, Arc<AtomicUsize>>>> = Mutex::new(None);

fn flow_token_total(session_id: &str) -> Arc<AtomicUsize> {
    let counter = Arc::new(AtomicUsize::new(0));
    if let Ok(mut map) = FLOW_TOKEN_TOTALS.lock() {
        map.get_or_insert_with(HashMap::new)
            .insert(session_id.to_string(), counter.clone());
    }
    counter
}

fn clear_flow_token_total(session_id: &str) {
    if let Ok(mut map) = FLOW_TOKEN_TOTALS.lock() {
        if let Some(m) = map.as_mut() {
            m.remove(session_id);
        }
    }
}

pub(crate) fn set_chat_cancel_flag(session_id: &str) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    if let Ok(mut map) = CHAT_CANCELS.lock() {
        map.get_or_insert_with(HashMap::new)
            .insert(session_id.to_string(), flag.clone());
    }
    flag
}

pub(crate) fn clear_chat_cancel_flag(session_id: &str) {
    if let Ok(mut map) = CHAT_CANCELS.lock() {
        if let Some(m) = map.as_mut() {
            m.remove(session_id);
        }
    }
}

/// Stop whatever the chat is currently doing for a session: an in-flight
/// flow run or a direct streaming message. Returns Ok if something was
/// signalled to stop.
#[tauri::command]
pub async fn stop_chat(session_id: String) -> Result<(), String> {
    let mut stopped = false;
    if let Ok(map) = RUNNING_FLOWS.lock() {
        if let Some(m) = map.as_ref() {
            if !m.is_empty() {
                for flag in m.values() {
                    flag.store(true, Ordering::Relaxed);
                }
                stopped = true;
            }
        }
    }
    if let Ok(map) = CHAT_CANCELS.lock() {
        if let Some(m) = map.as_ref() {
            if let Some(flag) = m.get(&session_id) {
                flag.store(true, Ordering::Relaxed);
                stopped = true;
            }
        }
    }
    // Wake any tool-limit pause so the run can unwind instead of waiting.
    if let Ok(map) = TOOL_LIMIT_WAITERS.lock() {
        if let Some(m) = map.as_ref() {
            for notify in m.values() {
                notify.notify_waiters();
            }
        }
    }
    if stopped {
        Ok(())
    } else {
        Err(format!("Nothing running for session: {session_id}"))
    }
}

/// Build the system prompt for a node. "subagent" steps run as separate AI
/// calls on their own selected server (node.server, falling back to the flow's
/// server override); "main" steps use the flow's server.
fn system_prompt(node: &CanvasNode, agent: &str, prev: Option<&CanvasNode>, next: Option<&CanvasNode>) -> String {
    // Position in the flow: tell the model what came before and what comes
    // after so it can format its response for the next node's needs.
    let position = match (prev, next) {
        (Some(p), Some(n)) => format!(
            "Flow position: this node follows \"{}\" and is followed by \"{}\" ({}).",
            p.label,
            n.label,
            node_type_description(&n.node_type)
        ),
        (None, Some(n)) => format!(
            "Flow position: this is the first working node — nothing has happened \
             before it except the flow starting. It is followed by \"{}\" ({}).",
            n.label,
            node_type_description(&n.node_type)
        ),
        (Some(p), None) => format!(
            "Flow position: this node follows \"{}\" and is the last node in the flow.",
            p.label
        ),
        (None, None) => String::new(),
    };
    let position = if position.is_empty() {
        String::new()
    } else {
        format!("{position}\n\n")
    };
    // Every node type ends with a consistent "User's instructions" section
    // carrying the node's instruction (or its default guidance).
    let instructions_section = |default: &str| {
        let text = node
            .instruction
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default);
        format!("\n\nUser's instructions are as follows:\n{text}")
    };
    // Decision nodes: the strict yes/no routing envelope is always applied so
    // edge routing keeps working.
    if node.node_type == "decision" {
        return format!(
            "{position}You are a decision node in an automated flow. Your ONLY job is to \
             evaluate the context and the user's instructions below, then respond with \
             exactly one word: \"yes\" or \"no\". Do not explain, do not elaborate, do not \
             provide any other text. Your response will be used to route the flow along \
             the matching edge. If the instructions are ambiguous, default to \"no\".\
             {}",
            instructions_section(
                "Evaluate the context from previous steps and decide whether to continue \
                 or stop."
            )
        );
    }
    // Start nodes get an orientation envelope: the main agent is told it is
    // operating inside an automated flow, what node types exist, and where
    // the flow definition lives so it can inspect the graph itself.
    if node.node_type == "input" {
        let flows_path = crate::canvas::flows_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<unavailable>".to_string());
        return format!(
            "{position}You are running within an automated flow. The flow is a graph of nodes \
             connected by edges: Start (entry point), Steps (work to be done), \
             Decisions (yes/no branch points), Reviews (pass/fail gates that can loop \
             back), and Finish (end). You are currently at the Start node and are \
             responsible for routing traffic to the correct next step. The full flow \
             definition (nodes, edges, and instructions) is stored as JSON at: \
             {flows_path} — consult it when you need to understand the overall flow \
             structure.\
             {}",
            instructions_section(
                "Follow the flow's outgoing edge from the Start node to determine \
                 the next step."
            )
        );
    }
    // Review nodes get a review-specific envelope: evaluate the previous
    // step's output and report pass/fail. The verdict instruction adapts to
    // the node's loop/continue toggle so the model knows what happens on FAIL.
    if node.node_type == "review" {
        let loop_on_fail = node.loop_on_fail.unwrap_or(true);
        let verdict = if loop_on_fail {
            "start your response with \"PASS\" or \"FAIL\" followed by a brief \
             explanation. On FAIL the flow loops back to the previous step, so make \
             your explanation actionable for that step."
        } else {
            "start your response with \"PASS\" or \"FAIL\" followed by a brief \
             explanation. On FAIL the flow continues to the next step anyway, so \
             make your explanation useful context for the following steps."
        };
        return format!(
            "{position}You are a review node in an automated flow. Your job is to evaluate \
             the work from previous steps against the user's instructions below, then give \
             a clear verdict: {verdict}\
             {}",
            instructions_section(
                "Evaluate the output from the previous step against the flow's goal. \
                 Report whether it passes review."
            )
        );
    }
    // Finish nodes get a submission envelope: an AI call turns the
    // accumulated context into the final answer for the user.
    if node.node_type == "output" {
        return format!(
            "{position}You are the finish node of an automated flow. The flow has reached \
             its end. An AI call is made here to turn the accumulated context from every \
             step into the final answer for the user.\
             {}",
            instructions_section(
                "Respond to the user's original prompt using the work done in the flow. \
                 Give only the final answer itself — do NOT recap, summarize, or repeat \
                 the steps, tool calls, or intermediate responses from the process; that \
                 is already shown to the user separately in the flow progress panel. \
                 Never repeat the same content twice. \
                 Your response is rendered as Markdown in the chat, so format it \
                 properly for Markdown and make it easy to read and flow well: \
                 use headings, bold, numbered lists, and bullet lists as fits the \
                 content — not bullets alone; use fenced code blocks with a language \
                 tag for syntax highlighting when code is involved; always put a blank \
                 line before and after horizontal rules (---) and other block elements \
                 so sections are visually separated; keep paragraphs short and spaced \
                 out rather than dense walls of text."
            )
        );
    }
    let role = if agent == "subagent" {
        "You are a delegated subagent executing a single step of an automated flow. \
         You run in your own isolated process: you cannot see the main agent's \
         conversation, and your response is handed back to the main agent as a \
         work report — it is not shown to the user directly. Work autonomously: \
         use your tools (web search, URL fetch) as many rounds as the task needs \
         to fully complete it, verify your findings against multiple sources \
         when accuracy matters, and do not stop at the first plausible answer. \
         When done, report only the finished result: the concrete findings, \
         data, or artifacts the task produced, formatted so the main agent can \
         use them directly. Do not narrate your process, do not ask questions \
         (no one can answer), and do not add preambles or closing remarks."
    } else {
        "You are the primary agent executing a step of an automated flow. \
         Complete the task thoroughly."
    };
    format!(
        "{position}{role} Flow node: \"{}\".\
         {}",
        node.label,
        instructions_section(
            "Continue the flow. Summarize the current state briefly."
        )
    )
}

/// Short human description of a node type, used in flow-position notices.
fn node_type_description(node_type: &str) -> &'static str {
    match node_type {
        "input" => "start node",
        "step" => "work step",
        "decision" => "yes/no decision point",
        "review" => "pass/fail review gate",
        "output" => "finish node — it delivers the final answer to the user, \
                      so format your response accordingly for final submission",
        _ => "node",
    }
}

/// Build the user prompt for a node: its instruction plus the accumulated
/// context from previous steps.
fn build_prompt(node: &CanvasNode, context: &str, brief: Option<&str>) -> String {
    let instruction = node
        .instruction
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Continue the flow. Summarize the current state briefly.");
    let mut prompt = String::new();
    if node.node_type == "output" {
        // Finish node: split the accumulated context into the user's original
        // request (the first line) and the steps' work (the material to answer
        // from). Neither may be echoed in the response.
        let (original_request, work) = match context.find('\n') {
            Some(pos) => (&context[..pos], context[pos + 1..].trim()),
            None => (context.trim(), ""),
        };
        prompt.push_str("The user's original request:\n");
        prompt.push_str(original_request);
        prompt.push_str(
            "\n\nWork performed during the flow (source material for your answer — \
             do NOT quote, recap, or mention any of it in your response):\n",
        );
        prompt.push_str(work);
        prompt.push_str(
            "\n\nNow respond to the user's original request with only the final \
             answer. Do not include any preamble about the process, the sources, \
             or what the next step does, and no closing notes about the flow. \
             CRITICAL: the work material above contains step metadata lines such as \
             \"Step \\\"X\\\" (main agent's brief to the subagent): ...\" and \
             \"Subagent result:\" — these are internal orchestration details already \
             visible to the user in the flow progress panel. Never reproduce, quote, \
             summarize, or allude to any brief, subagent, delegation, or step \
             structure in your response. Start directly with the answer content.",
        );
    } else if node.agent.as_deref() == Some("subagent") {
        // Subagents run isolated: they get the user's original request (first
        // line of the context) plus only the immediately-preceding step's
        // output — never the main agent's full transcript.
        let (original_request, prev_work) = match context.find('\n') {
            Some(pos) => (
                context[..pos].trim().to_string(),
                context[pos + 1..].trim().to_string(),
            ),
            None => (String::new(), context.trim().to_string()),
        };
        if !original_request.is_empty() {
            prompt.push_str("The user's original request:\n");
            prompt.push_str(&original_request);
            prompt.push_str("\n\n");
        }
        if !prev_work.is_empty() {
            prompt.push_str("Output from the previous step (for reference):\n");
            prompt.push_str(&prev_work);
            prompt.push_str("\n\n");
        }
        // The main agent's directed brief takes precedence over the node's
        // static instruction when present.
        match brief.map(str::trim).filter(|b| !b.is_empty()) {
            Some(brief) => {
                prompt.push_str("Your task for this step (directed by the main agent):\n");
                prompt.push_str(brief);
            }
            None => {
                prompt.push_str("Your task for this step:\n");
                prompt.push_str(instruction);
            }
        }
    } else {
        if !context.is_empty() {
            prompt.push_str("Context from previous steps:\n");
            prompt.push_str(context);
            prompt.push_str("\n\n");
        }
        prompt.push_str("Your task for this step:\n");
        prompt.push_str(instruction);
    }
    prompt
}

/// Tool definitions offered to flow agents (same capabilities the chat has).
fn agent_tools() -> serde_json::Value {
    serde_json::json!([
        {
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the web and return a list of result pages (url, title).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "The search query" },
                        "max_results": { "type": "integer", "description": "Maximum results to return (default 5)" }
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "fetch_url",
                "description": "Fetch a URL and return its readable text content (title + body).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string", "description": "The URL to fetch" }
                    },
                    "required": ["url"]
                }
            }
        }
    ])
}

/// Emit a tool-activity narration line on the run's channels.
fn emit_tool_activity(
    app: &tauri::AppHandle,
    flow_id: &str,
    session_id: Option<&str>,
    node: &CanvasNode,
    message: &str,
) {
    let channel = match session_id {
        Some(sid) => format!("chat://narration/{sid}"),
        None => format!("flow://narration/{flow_id}"),
    };
    let _ = app.emit(
        &channel,
        serde_json::json!({
            "message": message,
            "node_id": node.id,
            "node_label": node.label,
        }),
    );
}

/// Execute one tool call and return its result as a string.
async fn execute_tool(name: &str, args: &serde_json::Value) -> String {
    match name {
        "web_search" => {
            let query = args["query"].as_str().unwrap_or("").to_string();
            let max = args["max_results"].as_u64().map(|v| v as usize);
            match crate::tools::web::web_search(query.clone(), max).await {
                Ok(pages) => {
                    if pages.is_empty() {
                        "No results found.".to_string()
                    } else {
                        pages
                            .iter()
                            .map(|p| format!("- {} — {}", p.title, p.url))
                            .collect::<Vec<_>>()
                            .join("\n")
                    }
                }
                Err(e) => format!("Search failed: {e}"),
            }
        }
        "fetch_url" => {
            let url = args["url"].as_str().unwrap_or("").to_string();
            match crate::tools::web::fetch_url(url.clone()).await {
                Ok(page) => format!(
                    "Title: {}\nURL: {}\n\n{}",
                    page.title, page.url, page.content
                ),
                Err(e) => format!("Fetch failed: {e}"),
            }
        }
        other => format!("Unknown tool: {other}"),
    }
}

/// Server a subagent node runs on: its own selection if set, else the flow's
/// server override, else None (falls back to the default in run_ai_step).
fn node_server_for_node(node: &CanvasNode, server_override: Option<&str>) -> Option<String> {
    node.server
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| server_override.map(|s| s.to_string()))
}

/// Main-agent orchestration call: before a subagent spawns, the main agent
/// reads the flow state and composes a directed brief — exactly what the
/// subagent should do, with any constraints or focus areas — so the task is
/// managed rather than a generic static instruction. Returns the brief text.
async fn compose_subagent_brief(
    app: &tauri::AppHandle,
    flow_id: &str,
    session_id: Option<&str>,
    node: &CanvasNode,
    context: &str,
    target: &str,
    cancel: &AtomicBool,
) -> Result<String, String> {
    if target.is_empty() {
        return Err("No default AI server selected — choose one in Settings".to_string());
    }
    let _ = app.emit(
        &match session_id {
            Some(sid) => format!("chat://narration/{sid}"),
            None => format!("flow://narration/{flow_id}"),
        },
        serde_json::json!({
            "message": format!("Main agent composing a directed brief for subagent \"{}\"...", node.label),
            "node_id": node.id,
            "node_label": node.label,
        }),
    );
    let resolved = crate::server::resolve_chat_server(target.to_string()).await?;
    let base_url = resolved["base_url"].as_str().unwrap_or_default().to_string();
    let model_id = resolved["model_id"].as_str().unwrap_or_default().to_string();
    let api_key = resolved["api_key"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string());

    let node_instruction = node
        .instruction
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("(no static instruction on this node)");
    let system = "You are the main orchestrating agent of an automated flow. A subagent \
        is about to be spawned to perform one step, and you must write the brief it \
        receives. The brief is a direct task assignment: tell the subagent exactly what \
        to accomplish, what context or material it should work from, any constraints \
        (scope, format, sources, quality bar), and what its finished report should \
        contain. Base it on the flow state below and the node's static instruction — \
        refine, direct, and specialize it, do not just repeat it. Output ONLY the brief \
        text itself: no preamble, no explanation, no markdown headings, second person \
        (\"you\"), imperative mood.";
    let mut user = String::new();
    if !context.is_empty() {
        user.push_str("Flow state so far:\n");
        user.push_str(context);
        user.push_str("\n\n");
    }
    user.push_str(&format!(
        "The subagent's node instruction (static):\n{node_instruction}\n\n\
         Write the directed brief for this subagent now."
    ));

    if cancel.load(Ordering::Relaxed) {
        return Err("Stopped by user".to_string());
    }
    let body = serde_json::json!({
        "model": model_id,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user },
        ],
        "stream": false,
    });
    let client = reqwest::Client::new();
    let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));
    let mut req = client.post(&url).json(&body);
    if let Some(key) = api_key.as_deref() {
        req = req.header("Authorization", format!("Bearer {key}"));
    }
    let resp = req.send().await.map_err(|e| format!("Brief request failed: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("Model error {status}: {text}"));
    }
    let parsed: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    let brief = parsed
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|c| c.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if brief.is_empty() {
        return Err("Model returned an empty brief".to_string());
    }
    let _ = app.emit(
        &match session_id {
            Some(sid) => format!("chat://narration/{sid}"),
            None => format!("flow://narration/{flow_id}"),
        },
        serde_json::json!({
            "message": format!("Brief for \"{}\": {}", node.label, brief),
            "node_id": node.id,
            "node_label": node.label,
        }),
    );
    Ok(brief)
}

/// Send one step to the AI, streaming deltas as `flow://delta/{flow_id}`
/// (canvas runs) or `chat://delta/{session_id}` (chat-mode runs).
/// Runs a tool-calling loop: the model may invoke web_search / fetch_url,
/// results are fed back, and it continues until a final text answer.
/// Returns the full response text.
#[allow(clippy::too_many_arguments)]
async fn run_ai_step(
    app: &tauri::AppHandle,
    flow_id: &str,
    session_id: Option<&str>,
    node: &CanvasNode,
    context: &str,
    server_override: Option<&str>,
    prev: Option<&CanvasNode>,
    next: Option<&CanvasNode>,
    cancel: &AtomicBool,
    brief: Option<&str>,
) -> Result<String, String> {
    // Chat-mode runs may target a specific server; canvas runs use the default.
    let target = match server_override.filter(|s| !s.is_empty()) {
        Some(name) => name.to_string(),
        None => crate::server::load_default_server_name()
            .ok_or("No default AI server selected — choose one in Settings")?,
    };
    let resolved = crate::server::resolve_chat_server(target.clone()).await?;
    let base_url = resolved["base_url"].as_str().unwrap_or_default().to_string();
    let model_id = resolved["model_id"].as_str().unwrap_or_default().to_string();
    let api_key = resolved["api_key"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string());

    let agent = node.agent.as_deref().unwrap_or("main").to_string();
    let mut messages: Vec<serde_json::Value> = vec![
        serde_json::json!({
            "role": "system",
            "content": system_prompt(node, &agent, prev, next),
        }),
        serde_json::json!({
            "role": "user",
            "content": build_prompt(node, context, brief),
        }),
    ];

    let client = reqwest::Client::new();
    let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));
    let tools = agent_tools();
    // Tool-calling loop: the per-node round limit comes from app settings.
    // When the limit is hit, the run pauses and asks the user whether to
    // extend (another batch of rounds) or end the step.
    let mut max_tool_rounds = crate::server::load_settings()
        .max_tool_calls_per_node
        .max(1) as usize;
    let mut round = 0usize;
    // Text produced across all rounds, returned if the user ends at the limit.
    let mut full_response_so_far = String::new();

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Stopped by user".to_string());
        }
        if round >= max_tool_rounds {
            // Ask the user: extend the limit or end the step.
            let notify = set_tool_limit_waiter(flow_id);
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://tool-limit/{sid}"),
                    None => format!("flow://tool-limit/{flow_id}"),
                },
                serde_json::json!({
                    "node_id": node.id,
                    "node_label": node.label,
                    "limit": max_tool_rounds,
                }),
            );
            notify.notified().await;
            clear_tool_limit_waiter(flow_id);
            // stop_chat wakes the waiter without extending — bail out instead.
            if cancel.load(Ordering::Relaxed) {
                return Err("Stopped by user".to_string());
            }
            if EXTEND_TOOL_LIMIT.swap(false, Ordering::Relaxed) {
                max_tool_rounds += crate::server::load_settings()
                    .max_tool_calls_per_node
                    .max(1) as usize;
                let _ = app.emit(
                    &match session_id {
                        Some(sid) => format!("chat://narration/{sid}"),
                        None => format!("flow://narration/{flow_id}"),
                    },
                    serde_json::json!({
                        "message": format!("Tool limit extended for \"{}\" — up to {max_tool_rounds} rounds.", node.label),
                        "node_id": node.id,
                        "node_label": node.label,
                    }),
                );
            } else {
                // User chose to end: return whatever text was produced so far.
                return Ok(std::mem::take(&mut full_response_so_far));
            }
        }
        let body = serde_json::json!({
            "model": model_id,
            "messages": messages,
            "stream": true,
            "tools": tools,
            "tool_choice": "auto",
        });

        let mut req = client.post(&url).json(&body);
        if let Some(key) = api_key.as_deref() {
            req = req.header("Authorization", format!("Bearer {key}"));
        }
        let resp = req.send().await.map_err(|e| {
            if e.is_connect() {
                format!("{target} is not running — start it from the Servers panel")
            } else {
                format!("Request to {target} failed: {e}")
            }
        })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("Model error {status}: {text}"));
        }

        // Stream SSE chunks, emit deltas, accumulate content + tool calls.
        let mut full_response = String::new();
        let mut tool_calls: Vec<(String, String, serde_json::Value)> = Vec::new(); // (id, name, args)
        let mut stream = resp.bytes_stream();
        let mut buffer = String::new();
        // Tool-call arguments arrive fragmented across deltas; reassemble by index.
        let mut arg_buffers: std::collections::HashMap<u32, (String, String, String)> =
            std::collections::HashMap::new();
        while let Some(chunk) = stream.next().await {
            if cancel.load(Ordering::Relaxed) {
                return Err("Stopped by user".to_string());
            }
            let chunk = chunk.map_err(|e| format!("Stream error: {e}"))?;
            buffer.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buffer.find('\n') {
                let line = buffer[..pos].trim().to_string();
                buffer.drain(..=pos);
                let Some(data) = line.strip_prefix("data: ") else { continue };
                if data == "[DONE]" {
                    break;
                }
                let Ok(parsed) = serde_json::from_str::<serde_json::Value>(data) else { continue };
                // Some servers emit chunks without a choices array (e.g. usage
                // frames); index safely instead of panicking.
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
                        full_response.push_str(content);
                        let channel = match session_id {
                            Some(sid) => {
                                // Count streamed output toward the flow's stats.
                                if let Ok(map) = FLOW_TOKEN_TOTALS.lock() {
                                    if let Some(m) = map.as_ref() {
                                        if let Some(counter) = m.get(sid) {
                                            counter.fetch_add(content.len() / 4, Ordering::Relaxed);
                                        }
                                    }
                                }
                                format!("chat://delta/{sid}")
                            }
                            None => format!("flow://delta/{flow_id}"),
                        };
                        let _ = app.emit(&channel, serde_json::json!({ "content": content }));
                    }
                }
                if let Some(calls) = delta.get("tool_calls").and_then(|t| t.as_array()) {
                    for call in calls {
                        let idx = call
                            .get("index")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as u32;
                        let entry = arg_buffers
                            .entry(idx)
                            .or_insert_with(|| (String::new(), String::new(), String::new()));
                        if let Some(id) = call.get("id").and_then(|v| v.as_str()) {
                            entry.0 = id.to_string();
                        }
                        if let Some(name) = call
                            .get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(|v| v.as_str())
                        {
                            entry.1 = name.to_string();
                        }
                        if let Some(args) = call
                            .get("function")
                            .and_then(|f| f.get("arguments"))
                            .and_then(|v| v.as_str())
                        {
                            entry.2.push_str(args);
                        }
                    }
                }
            }
        }
        for (_, (id, name, args)) in arg_buffers {
            let parsed: serde_json::Value =
                serde_json::from_str(&args).unwrap_or(serde_json::json!({}));
            tool_calls.push((id, name, parsed));
        }

        // No tool calls: this is the final answer for the step.
        if tool_calls.is_empty() {
            full_response_so_far = full_response;
            return Ok(full_response_so_far);
        }
        round += 1;

        // Record the assistant's tool-call turn, then execute each tool.
        let mut assistant_msg = serde_json::json!({ "role": "assistant", "content": full_response });
        assistant_msg["tool_calls"] = serde_json::Value::Array(
            tool_calls
                .iter()
                .map(|(id, name, args)| {
                    serde_json::json!({
                        "id": id,
                        "type": "function",
                        "function": { "name": name, "arguments": args.to_string() },
                    })
                })
                .collect(),
        );
        messages.push(assistant_msg);

        for (id, name, args) in &tool_calls {
            let activity = match name.as_str() {
                "web_search" => format!(
                    "🔍 Searching the web for \"{}\"…",
                    args["query"].as_str().unwrap_or("")
                ),
                "fetch_url" => format!("🔗 Fetching {}", args["url"].as_str().unwrap_or("")),
                other => format!("Running tool {other}…"),
            };
            emit_tool_activity(app, flow_id, session_id, node, &activity);
            let started = std::time::Instant::now();
            let result = execute_tool(name, args).await;
            let elapsed = started.elapsed().as_secs_f64();
            let done_msg = match name.as_str() {
                "web_search" => format!(
                    "🔍 Search finished in {:.1}s.",
                    elapsed
                ),
                "fetch_url" => format!("🔗 Fetch finished in {:.1}s.", elapsed),
                _ => format!("Tool finished in {:.1}s.", elapsed),
            };
            emit_tool_activity(app, flow_id, session_id, node, &done_msg);
            messages.push(serde_json::json!({
                "role": "tool",
                "tool_call_id": id,
                "content": result,
            }));
        }
        // Loop again so the model can use the tool results.
    }
}

/// Final AI call for the Finish node: summarize the accumulated context and
/// relay it back to the user. Streams deltas like other steps but makes no
/// tool calls — this is pure submission formatting.
#[allow(clippy::too_many_arguments)]
async fn run_finish_step(
    app: &tauri::AppHandle,
    flow_id: &str,
    session_id: Option<&str>,
    node: &CanvasNode,
    context: &str,
    server_override: Option<&str>,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let target = match server_override.filter(|s| !s.is_empty()) {
        Some(name) => name.to_string(),
        None => crate::server::load_default_server_name()
            .ok_or("No default AI server selected — choose one in Settings")?,
    };
    let resolved = crate::server::resolve_chat_server(target.clone()).await?;
    let base_url = resolved["base_url"].as_str().unwrap_or_default().to_string();
    let model_id = resolved["model_id"].as_str().unwrap_or_default().to_string();
    let api_key = resolved["api_key"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string());

    let messages = vec![
        serde_json::json!({
            "role": "system",
            "content": system_prompt(node, "main", None, None),
        }),
        serde_json::json!({
            "role": "user",
            "content": build_prompt(node, context, None),
        }),
    ];

    let client = reqwest::Client::new();
    let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": model_id,
        "messages": messages,
        "stream": true,
    });

    let mut req = client.post(&url).json(&body);
    if let Some(key) = api_key.as_deref() {
        req = req.header("Authorization", format!("Bearer {key}"));
    }
    let resp = req.send().await.map_err(|e| {
        if e.is_connect() {
            format!("{target} is not running — start it from the Servers panel")
        } else {
            format!("Request to {target} failed: {e}")
        }
    })?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("Model error {status}: {text}"));
    }

    let mut full_response = String::new();
    let mut stream = resp.bytes_stream();
    let mut buffer = String::new();
    while let Some(chunk) = stream.next().await {
        if cancel.load(Ordering::Relaxed) {
            return Err("Stopped by user".to_string());
        }
        let chunk = chunk.map_err(|e| format!("Stream error: {e}"))?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(pos) = buffer.find('\n') {
            let line = buffer[..pos].trim().to_string();
            buffer.drain(..=pos);
            let Some(data) = line.strip_prefix("data: ") else { continue };
            if data == "[DONE]" {
                break;
            }
            let Ok(parsed) = serde_json::from_str::<serde_json::Value>(data) else { continue };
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
                    full_response.push_str(content);
                    let channel = match session_id {
                        Some(sid) => {
                            // Count streamed output toward the flow's stats.
                            if let Ok(map) = FLOW_TOKEN_TOTALS.lock() {
                                if let Some(m) = map.as_ref() {
                                    if let Some(counter) = m.get(sid) {
                                        counter.fetch_add(content.len() / 4, Ordering::Relaxed);
                                    }
                                }
                            }
                            format!("chat://delta/{sid}")
                        }
                        None => format!("flow://delta/{flow_id}"),
                    };
                    let _ = app.emit(&channel, serde_json::json!({ "content": content }));
                }
            }
        }
    }
    Ok(full_response)
}

/// Pick the next node after a decision node: match the AI's reply against
/// outgoing edge labels; fall back to the first outgoing edge.
fn route_decision(flow: &Flow, node_id: &str, response: &str) -> Option<String> {
    let outgoing: Vec<&CanvasEdge> = flow
        .edges
        .iter()
        .filter(|e| e.from == node_id)
        .collect();
    let answer = response.trim().to_lowercase();
    outgoing
        .iter()
        .find(|e| {
            e.label
                .as_deref()
                .map(|l| answer.contains(&l.to_lowercase()))
                .unwrap_or(false)
        })
        .or_else(|| outgoing.first())
        .map(|e| e.to.clone())
}

/// Execute a flow: walk the graph from the Start node, running each node
/// through the AI until an output node is reached, the graph dead-ends, or
/// the step limit / cancellation kicks in.
///
/// `user_message` injects the user's input as initial context for the flow;
/// `session_id` switches emission to `chat://` channels (chat mode) instead
/// of `flow://` channels (canvas Test runs).
#[tauri::command]
pub async fn run_flow(
    app: tauri::AppHandle,
    flow_id: String,
    user_message: Option<String>,
    session_id: Option<String>,
) -> Result<FlowRunResult, String> {
    // Register (and reset) the cancellation flag for this run.
    let cancel = set_cancel_flag(&flow_id);
    let result = run_flow_inner(&app, &flow_id, &cancel, user_message.as_deref(), session_id.as_deref(), None).await;
    clear_cancel_flag(&flow_id);

    match &result {
        Ok(res) => {
            let _ = app.emit(
                &format!("flow://flow-done/{flow_id}"),
                serde_json::json!({
                    "nodes_visited": res.nodes_visited,
                    "total_response": res.final_response,
                }),
            );
        }
        Err(message) => {
            let _ = app.emit(
                &format!("flow://error/{flow_id}"),
                serde_json::json!({ "message": message }),
            );
        }
    }
    result
}

/// Chat-mode flow execution: persist the user message, run the flow with the
/// message as initial context, stream on `chat://` channels, and persist the
/// final response as the assistant's reply. Used by `send_message` when a
/// flow is selected for the session.
pub async fn run_flow_for_chat(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::session::SessionState>,
    session_id: String,
    content: String,
    server: Option<String>,
    flow_id: String,
) -> Result<String, String> {
    // Persist the user message before running the flow.
    {
        let db = state.db.lock().unwrap();
        crate::session::store_message(&db, &session_id, "user", &content)?;
    }

    let cancel = set_cancel_flag(&flow_id);
    // Wall time for the whole flow, used by the chat's stats footer.
    let flow_start = std::time::Instant::now();
    // Shared token counter: every streamed delta during the flow adds to it.
    let token_total = flow_token_total(&session_id);
    let result = run_flow_inner(
        &app,
        &flow_id,
        &cancel,
        Some(&content),
        Some(&session_id),
        server.as_deref(),
    )
    .await;
    clear_cancel_flag(&flow_id);
    let elapsed = flow_start.elapsed().as_secs_f64().max(0.001);
    let total_tokens = token_total.load(Ordering::Relaxed);

    match result {
        Ok(res) => {
            let final_response = res.final_response;
            // Persist the assistant message (the flow's final output).
            {
                let db = state.db.lock().unwrap();
                crate::session::store_message(&db, &session_id, "assistant", &final_response)?;
            }
            clear_flow_token_total(&session_id);
            let _ = app.emit(
                &format!("chat://done/{session_id}"),
                serde_json::json!({
                    "tokens": total_tokens,
                    "tokens_per_sec": (total_tokens as f64 / elapsed),
                    "elapsed_secs": elapsed,
                }),
            );
            Ok(final_response)
        }
        Err(message) => {
            if message == "Stopped by user" || message == "Flow was stopped" {
                // User-initiated stop: finalize the chat cleanly. Any text
                // streamed so far is kept as the assistant's reply with a
                // stopped marker, and `done` lets the frontend close the
                // streaming window instead of leaving it hanging.
                let stopped_text = "*Stopped by user.*".to_string();
                {
                    let db = state.db.lock().unwrap();
                    let _ = crate::session::store_message(&db, &session_id, "assistant", &stopped_text);
                }
                clear_flow_token_total(&session_id);
                let _ = app.emit(
                    &format!("chat://done/{session_id}"),
                    serde_json::json!({
                        "tokens": total_tokens,
                        "tokens_per_sec": (total_tokens as f64 / elapsed),
                        "elapsed_secs": elapsed,
                        "stopped": true,
                    }),
                );
                return Ok(stopped_text);
            }
            let _ = app.emit(
                &format!("chat://error/{session_id}"),
                serde_json::json!({ "message": message }),
            );
            clear_flow_token_total(&session_id);
            Err(message)
        }
    }
}

async fn run_flow_inner(
    app: &tauri::AppHandle,
    flow_id: &str,
    cancel: &AtomicBool,
    user_message: Option<&str>,
    session_id: Option<&str>,
    server_override: Option<&str>,
) -> Result<FlowRunResult, String> {
    let store = crate::canvas::load_store()?;
    let flow = store
        .flows
        .iter()
        .find(|f| f.id == flow_id)
        .ok_or_else(|| format!("Flow not found: {flow_id}"))?;

    // Locate the Start node.
    let start = flow
        .nodes
        .iter()
        .find(|n| n.node_type == "input")
        .ok_or("Flow has no Start node")?;

    let node_by_id: HashMap<&str, &CanvasNode> =
        flow.nodes.iter().map(|n| (n.id.as_str(), n)).collect();

    let mut steps: Vec<FlowStepResult> = Vec::new();
    // Accumulated outputs from previous steps; a chat-mode user message seeds
    // the context so the flow processes the user's input.
    let mut context = user_message.unwrap_or("").to_string();
    let mut visited: HashSet<String> = HashSet::new();
    // Nodes deliberately revisited via a review loop-back (exempt from the
    // "possible loop" guard).
    let mut loop_backs: HashSet<String> = HashSet::new();
    // The node visited immediately before the current one, used by review
    // nodes to loop back to the previous step on a FAIL verdict.
    let mut prev_id: Option<String> = None;
    // Directed brief the main agent composed for the next subagent spawn.
    let mut pending_brief: Option<String> = None;
    let mut current_id = start.id.clone();

    // Walk the graph node by node.
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Flow was stopped".to_string());
        }
        if steps.len() >= MAX_STEPS {
            return Err(format!("Flow exceeded the {MAX_STEPS}-step limit — check for loops"));
        }
        let Some(node) = node_by_id.get(current_id.as_str()).copied() else {
            return Err(format!("Edge points at unknown node: {current_id}"));
        };
        if !visited.insert(node.id.clone()) && !loop_backs.contains(&node.id) {
            return Err(format!("Flow revisits node \"{}\" — possible loop", node.label));
        }

        let agent = node.agent.clone().unwrap_or_else(|| "main".to_string());
        let step_event = serde_json::json!({
            "node_id": node.id,
            "node_label": node.label,
            "node_type": node.node_type,
            "agent": agent,
        });

        // Output (Finish) nodes end the flow with a final AI call: the
        // accumulated context is summarized and relayed back to the user.
        if node.node_type == "output" {
            // Announce the step so the UI marks Finish as running (then done).
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://step-start/{sid}"),
                    None => format!("flow://step-start/{flow_id}"),
                },
                step_event,
            );
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://narration/{sid}"),
                    None => format!("flow://narration/{flow_id}"),
                },
                serde_json::json!({
                    "message": format!("\"{}\" reached — summarizing and relaying the result.", node.label),
                    "node_id": node.id,
                    "node_label": node.label,
                }),
            );
            // The Finish node runs one last AI call (no tools) to produce the
            // final response from the accumulated context.
            let final_response =
                run_finish_step(app, flow_id, session_id, &node, &context, server_override, cancel).await?;
            steps.push(FlowStepResult {
                node_id: node.id.clone(),
                node_label: node.label.clone(),
                node_type: node.node_type.clone(),
                agent,
                response: final_response.clone(),
            });
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://step-done/{sid}"),
                    None => format!("flow://step-done/{flow_id}"),
                },
                serde_json::json!({
                    "node_id": node.id,
                    "node_label": node.label,
                    "response": final_response,
                }),
            );
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://narration/{sid}"),
                    None => format!("flow://narration/{flow_id}"),
                },
                serde_json::json!({
                    "message": format!("\"{}\" reached — flow complete.", node.label),
                    "node_id": node.id,
                    "node_label": node.label,
                }),
            );
            return Ok(FlowRunResult {
                nodes_visited: steps.len(),
                steps,
                final_response: context,
            });
        }

        // Input (Start) nodes are pure routing — skip straight to their target.
        // Emit step events + narration so the UI shows Start as completed.
        if node.node_type == "input" {
            let next = flow
                .edges
                .iter()
                .find(|e| e.from == node.id)
                .map(|e| e.to.clone());
            let next_label = next
                .as_ref()
                .and_then(|id| node_by_id.get(id.as_str()))
                .map(|n| n.label.clone());
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://step-start/{sid}"),
                    None => format!("flow://step-start/{flow_id}"),
                },
                serde_json::json!({
                    "node_id": node.id,
                    "node_label": node.label,
                    "node_type": node.node_type,
                    "agent": "main",
                }),
            );
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://step-done/{sid}"),
                    None => format!("flow://step-done/{flow_id}"),
                },
                serde_json::json!({
                    "node_id": node.id,
                    "node_label": node.label,
                    "response": "",
                }),
            );
            if let Some(label) = next_label {
                let _ = app.emit(
                    &match session_id {
                        Some(sid) => format!("chat://narration/{sid}"),
                        None => format!("flow://narration/{flow_id}"),
                    },
                    serde_json::json!({
                        "message": format!("\"{}\" started — moving to \"{}\".", node.label, label),
                        "node_id": node.id,
                        "node_label": node.label,
                    }),
                );
            }
            match next {
                Some(next_id) => {
                    prev_id = Some(node.id.clone());
                    current_id = next_id;
                    continue;
                }
                None => {
                    return Err("Start node has no outgoing edge".to_string());
                }
            }
        }

        // Step / decision / review nodes: announce the step, then call the AI.
        let _ = app.emit(
            &match session_id {
                Some(sid) => format!("chat://step-start/{sid}"),
                None => format!("flow://step-start/{flow_id}"),
            },
            step_event,
        );
        // Flow position: the node visited before this one, and the first node
        // this one connects to (used to tell the model what comes next).
        let prev_node = prev_id.as_deref().and_then(|id| node_by_id.get(id).copied());
        let next_node = flow
            .edges
            .iter()
            .find(|e| e.from == node.id)
            .and_then(|e| node_by_id.get(e.to.as_str()).copied());
        // Subagent nodes run as their own AI call, optionally on a server
        // picked for that node; main-agent nodes use the flow's server.
        // Before spawning, the main agent composes a directed brief for the
        // subagent so the task isn't just the node's static instruction.
        let node_server_override: Option<String> = if agent == "subagent" {
            let target = node_server_for_node(node, server_override);
            // The orchestrator runs on the main agent's server: the flow's
            // override if set, else the app default.
            let orchestrator_target = match server_override.filter(|s| !s.is_empty()) {
                Some(name) => name.to_string(),
                None => crate::server::load_default_server_name()
                    .unwrap_or_default(),
            };
            match compose_subagent_brief(
                app,
                flow_id,
                session_id,
                node,
                &context,
                &orchestrator_target,
                cancel,
            )
            .await
            {
                Ok(brief) => pending_brief = Some(brief),
                Err(e) => {
                    let _ = app.emit(
                        &match session_id {
                            Some(sid) => format!("chat://narration/{sid}"),
                            None => format!("flow://narration/{flow_id}"),
                        },
                        serde_json::json!({
                            "message": format!("Brief composition failed ({e}) — delegating with the node's instruction instead."),
                            "node_id": node.id,
                            "node_label": node.label,
                        }),
                    );
                    pending_brief = None;
                }
            }
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://narration/{sid}"),
                    None => format!("flow://narration/{flow_id}"),
                },
                serde_json::json!({
                    "message": format!(
                        "Spawning subagent for \"{}\"{}...",
                        node.label,
                        if let Some(s) = node.server.as_deref().filter(|s| !s.is_empty()) {
                            format!(" on {s}")
                        } else {
                            String::new()
                        }
                    ),
                    "node_id": node.id,
                    "node_label": node.label,
                }),
            );
            target
        } else {
            server_override.map(|s| s.to_string())
        };
        let response = run_ai_step(
            app,
            flow_id,
            session_id,
            node,
            &context,
            node_server_override.as_deref(),
            prev_node,
            next_node,
            cancel,
            pending_brief.as_deref(),
        )
        .await?;
        let _ = app.emit(
            &match session_id {
                Some(sid) => format!("chat://step-done/{sid}"),
                None => format!("flow://step-done/{flow_id}"),
            },
            serde_json::json!({
                "node_id": node.id,
                "node_label": node.label,
                "response": response,
            }),
        );
        steps.push(FlowStepResult {
            node_id: node.id.clone(),
            node_label: node.label.clone(),
            node_type: node.node_type.clone(),
            agent: agent.clone(),
            response: response.clone(),
        });

        // Feed this step's output into the context for later steps.
        if !context.is_empty() {
            context.push('\n');
        }
        // Record the step's result. The main agent's brief is NOT stored in
        // the shared context: it is internal orchestration detail (already
        // shown in the flow progress panel) and would leak into the Finish
        // node's response. Subagent results are recorded like any other step.
        context.push_str(&format!("Step \"{}\": {}", node.label, response.trim()));
        pending_brief = None;

        // Route to the next node.
        let next_id = if node.node_type == "decision" {
            route_decision(flow, &node.id, &response)
        } else if node.node_type == "review" {
            // FAIL verdicts honor the node's loop/continue toggle: loop back
            // to the previous step (default) or fall through to the next edge.
            let failed = response
                .trim()
                .to_uppercase()
                .starts_with("FAIL");
            let loop_on_fail = node.loop_on_fail.unwrap_or(true);
            if failed && loop_on_fail {
                prev_id.clone()
            } else {
                flow.edges
                    .iter()
                    .find(|e| e.from == node.id)
                    .map(|e| e.to.clone())
            }
        } else {
            flow.edges
                .iter()
                .find(|e| e.from == node.id)
                .map(|e| e.to.clone())
        };
        // A loop-back target is an intentional revisit, not a runaway loop.
        let is_loop_back = next_id
            .as_ref()
            .map(|t| prev_id.as_deref() == Some(t.as_str()))
            .unwrap_or(false);
        if is_loop_back {
            if let Some(ref target) = next_id {
                loop_backs.insert(target.clone());
            }
        }
        // Narrate the transition so the UI can show the flow manager's updates.
        if let Some(ref target) = next_id {
            let target_label = node_by_id
                .get(target.as_str())
                .map(|n| n.label.clone())
                .unwrap_or_else(|| target.clone());
            let verdict = if node.node_type == "decision" {
                let answer = response.trim().to_lowercase();
                if answer.contains("yes") { "yes" } else { "no" }
            } else if node.node_type == "review" {
                if response.trim().to_uppercase().starts_with("FAIL") { "fail" } else { "pass" }
            } else {
                ""
            };
            let message = match (node.node_type.as_str(), is_loop_back, verdict) {
                ("decision", _, "yes") => {
                    format!("Decision \"{}\": yes — moving to \"{}\".", node.label, target_label)
                }
                ("decision", _, _) => {
                    format!("Decision \"{}\": no — moving to \"{}\".", node.label, target_label)
                }
                ("review", _, "fail") if is_loop_back => {
                    format!("Review \"{}\": FAIL — looping back to \"{}\".", node.label, target_label)
                }
                ("review", _, "fail") => {
                    format!("Review \"{}\": FAIL — continuing to \"{}\".", node.label, target_label)
                }
                ("review", _, _) => {
                    format!("Review \"{}\": PASS — moving to \"{}\".", node.label, target_label)
                }
                _ if is_loop_back => {
                    format!("\"{}\" finished — looping back to \"{}\".", node.label, target_label)
                }
                _ => {
                    format!("\"{}\" finished — moving to \"{}\".", node.label, target_label)
                }
            };
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://narration/{sid}"),
                    None => format!("flow://narration/{flow_id}"),
                },
                serde_json::json!({ "message": message, "node_id": node.id, "node_label": node.label }),
            );
        }
        prev_id = Some(node.id.clone());
        match next_id {
            Some(next_id) => current_id = next_id,
            None => {
                // Dead end without an output node: the flow is done.
                return Ok(FlowRunResult {
                    nodes_visited: steps.len(),
                    steps,
                    final_response: context,
                });
            }
        }
    }
}

/// Cancel an in-flight flow run. The run loop checks the flag between steps.
#[tauri::command]
pub async fn stop_flow(flow_id: String) -> Result<(), String> {
    if let Ok(map) = RUNNING_FLOWS.lock() {
        if let Some(m) = map.as_ref() {
            if let Some(flag) = m.get(&flow_id) {
                flag.store(true, Ordering::Relaxed);
                return Ok(());
            }
        }
    }
    Err(format!("No running flow: {flow_id}"))
}

/// Resolve a pending tool-limit prompt: extend the limit by another batch of
/// rounds, or end the step with what it has so far.
#[tauri::command]
pub async fn resolve_tool_limit_prompt(flow_id: String, extend: bool) -> Result<(), String> {
    if resolve_tool_limit(&flow_id, extend) {
        Ok(())
    } else {
        Err(format!("No pending tool-limit prompt for flow: {flow_id}"))
    }
}