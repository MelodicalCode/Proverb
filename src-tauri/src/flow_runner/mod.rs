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

#[derive(Clone)]
struct VisionRoute {
    server: String,
    base_url: String,
    model: String,
    api_key: Option<String>,
}

struct CaptureRecord {
    path: String,
    route: Option<VisionRoute>,
}

#[derive(Default)]
struct ImageContext {
    captures: Vec<CaptureRecord>,
    preferred_server: Option<String>,
    verified_this_step: bool,
    error: Option<String>,
}

#[derive(Debug, PartialEq)]
enum ReviewVerdict { Pass, Fail, Blocked }

fn review_verdict(response: &str) -> ReviewVerdict {
    match response.trim().split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("") {
        "PASS" => ReviewVerdict::Pass,
        "FAIL" => ReviewVerdict::Fail,
        _ => ReviewVerdict::Blocked,
    }
}

fn final_review_response(node: &CanvasNode, images: &ImageContext, response: String) -> String {
    if node.node_type == "review" && node.screenshot == Some(true)
        && (!images.verified_this_step || images.error.is_some()) {
        return "BLOCKED: Required screenshot verification was not completed; result is unverified.".into();
    }
    response
}

#[derive(Debug, PartialEq)]
enum ReviewAction { Continue, Retry(String), StopUnverified }

fn review_action(node: &CanvasNode, response: &str, previous: Option<&str>, retries: &mut ReviewRetries, visited: &mut HashSet<String>) -> Result<ReviewAction, String> {
    match review_verdict(response) {
        ReviewVerdict::Blocked => Ok(ReviewAction::StopUnverified),
        ReviewVerdict::Fail if node.loop_on_fail.unwrap_or(true) =>
            retries.retry(&node.id, previous, visited).map(ReviewAction::Retry),
        _ => Ok(ReviewAction::Continue),
    }
}

#[derive(Default)]
struct ReviewRetries { counts: HashMap<String, usize> }

impl ReviewRetries {
    fn retry(&mut self, review: &str, previous: Option<&str>, visited: &mut HashSet<String>) -> Result<String, String> {
        let target = previous.filter(|id| *id != review).ok_or("FAIL: No previous work step to retry; not approved")?;
        let count = self.counts.entry(review.to_string()).or_default();
        if *count >= 3 { return Err("FAIL: Review retry limit reached; work remains unapproved".into()); }
        *count += 1;
        // Permit exactly the intentional Work -> Review retry traversal.
        visited.remove(target);
        visited.remove(review);
        Ok(target.to_string())
    }
}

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

/// Signal every in-flight run to stop and wait briefly for them to unwind.
/// Used when a chat tab closes: without this, a still-running flow can keep
/// writing screenshots (recreating the session's screenshot directory) after
/// the cleanup that close_session performs. Returns the number of runs that
/// were signalled.
pub async fn stop_all_runs_and_wait(timeout: std::time::Duration) -> usize {
    let flags: Vec<Arc<AtomicBool>> = RUNNING_FLOWS
        .lock()
        .map(|mut m| {
            m.get_or_insert_with(HashMap::new)
                .values()
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    for flag in &flags {
        flag.store(true, Ordering::Relaxed);
    }
    if flags.is_empty() {
        return 0;
    }
    // Poll until every run has cleared its cancel flag (i.e. finished
    // unwinding) or the timeout expires.
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        let still_running = RUNNING_FLOWS
            .lock()
            .map(|m| m.as_ref().map(|map| !map.is_empty()).unwrap_or(false))
            .unwrap_or(false);
        if !still_running {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    flags.len()
}

/// Cancellation flags for in-flight direct chat messages (no flow), keyed by
/// session id. `stop_chat` flips the flag; the streaming loop checks it.
static CHAT_CANCELS: Mutex<Option<HashMap<String, Arc<AtomicBool>>>> = Mutex::new(None);

/// Pending tool-approval requests (manual permission mode), keyed by request
/// id. Each entry holds the notify to wake when the user answers, plus the
/// verdict slot. `resolve_tool_approval` fills the verdict and notifies.
static TOOL_APPROVALS: Mutex<Option<HashMap<String, Arc<ToolApprovalState>>>> = Mutex::new(None);

struct ToolApprovalState {
    notify: tokio::sync::Notify,
    approved: AtomicBool,
}

/// Pending plan-node question requests, keyed by request id. Each entry holds
/// the notify to wake when the user answers, plus the answer slot.
/// `resolve_plan_questions` fills the answer and notifies.
static PLAN_QUESTIONS: Mutex<Option<HashMap<String, Arc<PlanQuestionState>>>> = Mutex::new(None);

struct PlanQuestionState {
    notify: tokio::sync::Notify,
    answer: Mutex<Option<String>>,
}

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

/// Register a pending tool-approval request and return its state. The caller
/// emits `chat://tool-approval/{session_id}` with the request id, then awaits
/// the notify; `resolve_tool_approval` (the frontend's Approve/Deny button)
/// fills the verdict and wakes it.
pub(crate) fn set_tool_approval(id: &str) -> Arc<ToolApprovalState> {
    let state = Arc::new(ToolApprovalState {
        notify: tokio::sync::Notify::new(),
        approved: AtomicBool::new(false),
    });
    if let Ok(mut map) = TOOL_APPROVALS.lock() {
        map.get_or_insert_with(HashMap::new)
            .insert(id.to_string(), state.clone());
    }
    state
}

pub(crate) fn clear_tool_approval(id: &str) {
    if let Ok(mut map) = TOOL_APPROVALS.lock() {
        if let Some(m) = map.as_mut() {
            m.remove(id);
        }
    }
}

/// Live tool-permission flags for in-flight chat flow runs, keyed by session
/// id. The tool loop re-checks the flag before every approval prompt, so the
/// user can flip the chat's Manual/Allow-all toggle mid-run and the change
/// takes effect on the next tool call.
static MANUAL_PERMISSIONS: Mutex<Option<HashMap<String, Arc<AtomicBool>>>> = Mutex::new(None);

pub(crate) fn set_manual_permission(session_id: &str, manual: bool) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(manual));
    if let Ok(mut map) = MANUAL_PERMISSIONS.lock() {
        map.get_or_insert_with(HashMap::new)
            .insert(session_id.to_string(), flag.clone());
    }
    flag
}

pub(crate) fn clear_manual_permission(session_id: &str) {
    if let Ok(mut map) = MANUAL_PERMISSIONS.lock() {
        if let Some(m) = map.as_mut() {
            m.remove(session_id);
        }
    }
}

/// Update the live permission mode for an in-flight chat run: true = manual
/// (prompt for every tool call), false = allow all. Returns false if no run
/// is in flight for the session.
#[tauri::command]
pub async fn set_tool_permission(session_id: String, manual: bool) -> Result<(), String> {
    let flag = {
        let Ok(map) = MANUAL_PERMISSIONS.lock() else { return Err("No running flow".to_string()) };
        let Some(m) = map.as_ref() else { return Err("No running flow".to_string()) };
        match m.get(&session_id) {
            Some(f) => f.clone(),
            None => return Err(format!("No running flow for session: {session_id}")),
        }
    };
    flag.store(manual, Ordering::Relaxed);
    Ok(())
}

/// Per-chat tool filter: tools the chat has disabled via its toolbar selector,
/// keyed by session id. Read at each AI step so mid-run changes apply to the
/// next step. Canvas runs never register here (no chat filter).
static CHAT_DISABLED_TOOLS: Mutex<Option<HashMap<String, Vec<String>>>> = Mutex::new(None);

fn chat_disabled_tools(session_id: &str) -> Option<Vec<String>> {
    let map = CHAT_DISABLED_TOOLS.lock().ok()?;
    map.as_ref()?.get(session_id).cloned()
}

/// Set or clear the per-chat tool filter for a session. An empty list clears
/// it (all tools allowed, subject to global settings and node selection).
#[tauri::command]
pub async fn set_chat_disabled_tools(session_id: String, disabled: Vec<String>) -> Result<(), String> {
    if let Ok(mut map) = CHAT_DISABLED_TOOLS.lock() {
        let m = map.get_or_insert_with(HashMap::new);
        if disabled.is_empty() {
            m.remove(&session_id);
        } else {
            m.insert(session_id, disabled);
        }
    }
    Ok(())
}

/// Register a pending plan-questions request and return its state. The caller
/// emits `chat://plan-questions/{session_id}` with the request id, then awaits
/// the notify; `resolve_plan_questions` (the frontend's answer buttons) fills
/// the answer and wakes it.
pub(crate) fn set_plan_questions(id: &str) -> Arc<PlanQuestionState> {
    let state = Arc::new(PlanQuestionState {
        notify: tokio::sync::Notify::new(),
        answer: Mutex::new(None),
    });
    if let Ok(mut map) = PLAN_QUESTIONS.lock() {
        map.get_or_insert_with(HashMap::new)
            .insert(id.to_string(), state.clone());
    }
    state
}

pub(crate) fn clear_plan_questions(id: &str) {
    if let Ok(mut map) = PLAN_QUESTIONS.lock() {
        if let Some(m) = map.as_mut() {
            m.remove(id);
        }
    }
}

/// Answer a pending plan-questions request with the user's response text.
#[tauri::command]
pub async fn resolve_plan_questions(id: String, answer: String) -> Result<(), String> {
    let state = {
        let Ok(map) = PLAN_QUESTIONS.lock() else { return Err("No pending plan questions".to_string()) };
        let Some(m) = map.as_ref() else { return Err("No pending plan questions".to_string()) };
        match m.get(&id) {
            Some(s) => s.clone(),
            None => return Err(format!("No pending plan questions: {id}")),
        }
    };
    if let Ok(mut slot) = state.answer.lock() {
        *slot = Some(answer);
    }
    state.notify.notify_one();
    Ok(())
}

/// Answer a pending tool-approval request: true = approve, false = deny.
#[tauri::command]
pub async fn resolve_tool_approval(id: String, approve: bool) -> Result<(), String> {
    let state = {
        let Ok(map) = TOOL_APPROVALS.lock() else { return Err("No pending approvals".to_string()) };
        let Some(m) = map.as_ref() else { return Err("No pending approvals".to_string()) };
        match m.get(&id) {
            Some(s) => s.clone(),
            None => return Err(format!("No pending tool approval: {id}")),
        }
    };
    state.approved.store(approve, Ordering::Relaxed);
    state.notify.notify_one();
    Ok(())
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
    // Wake any plan-questions pause so the run can unwind instead of waiting.
    if let Ok(map) = PLAN_QUESTIONS.lock() {
        if let Some(m) = map.as_ref() {
            for state in m.values() {
                state.notify.notify_waiters();
            }
        }
    }
    // Wake any pending tool-approval pause. The waiter re-checks the cancel
    // flag after waking and bails, so Stop works even while an Approve/Deny
    // prompt is on screen (the frontend clears the prompt on stop).
    if let Ok(map) = TOOL_APPROVALS.lock() {
        if let Some(m) = map.as_ref() {
            for state in m.values() {
                state.notify.notify_waiters();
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
    // Plan nodes: the strict JSON-questions envelope is always applied so the
    // run loop can parse the model's clarifying questions.
    if node.node_type == "plan" {
        return format!(
            "{position}You are a planning node in an automated flow. Your job is to scan \
             the user's request and the context so far, then probe the user with short \
             clarifying questions ONLY where the answer would materially change what the \
             next nodes do — never ask questions that are merely interesting or tangential. \
             Ask up to 10 questions, but only as many as genuinely needed (often zero). \
             Respond ONLY with a JSON array (no prose, no markdown fences): \
             [{{\"question\": \"...\", \"options\": [\"...\", \"...\"], \"recommended\": 0}}] \
             where each question has 2-4 short options and \"recommended\" is the 0-based \
             index of the option you recommend. If no clarification is genuinely needed, \
             respond with an empty array [].\
             {}",
            instructions_section(
                "Scan the user's request and ask any clarifying questions needed before \
                 the flow proceeds."
            )
        );
    }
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
        let screenshot_note = if node.screenshot == Some(true) {
            " Use screenshot to verify the current work before giving a verdict. You receive only \
             a vision description, not image pixels. Use query_screenshot for follow-up questions \
             about the SAME image without capturing again. If capture or vision is unavailable, \
             report BLOCKED, never PASS. A blank-looking image alone is not infrastructure failure; \
             evaluate whether it is a real work defect."
        } else {
            " Screenshot verification is off; do not capture or query images."
        };
        let verdict = if loop_on_fail {
            "Start the FINAL answer with PASS (verified success), FAIL (actual work defect with \
             actionable feedback), or BLOCKED (cannot verify). FAIL retries the previous step; \
             BLOCKED or INCONCLUSIVE stops the flow, unverified. Finish all tool/analysis rounds first."
        } else {
            "Start the FINAL answer with PASS (verified success), FAIL (actual work defect), or \
             BLOCKED (cannot verify). FAIL continues with feedback; BLOCKED stops, unverified."
        };
        return format!(
            "{position}You are a review node in an automated flow. Your job is to evaluate \
             the work from previous steps against the user's instructions below, then give \
             a clear verdict: {verdict}{screenshot_note}\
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

/// Human-friendly one-line description of a tool call for the approval
/// prompt: plain text instead of raw JSON arguments.
fn tool_call_summary(name: &str, args: &serde_json::Value) -> String {
    match name {
        "web_search" => {
            let q = args["query"].as_str().unwrap_or("");
            format!("search the web for \"{q}\"")
        }
        "fetch_url" => {
            let url = args["url"].as_str().unwrap_or("");
            format!("fetch the page at {url}")
        }
        "run_command" => {
            let cmd = args["command"].as_str().unwrap_or("");
            format!("run the terminal command \"{cmd}\"")
        }
        "read_file" => {
            let path = args["path"].as_str().unwrap_or("");
            format!("read the file {path}")
        }
        "list_directory" => {
            let path = args["path"].as_str().unwrap_or("");
            format!("list the directory {path}")
        }
        "screenshot" => match args["question"].as_str() {
            Some(q) if !q.trim().is_empty() => {
                format!("take a screenshot of the desktop to check: {q}")
            }
            _ => "take a screenshot of the desktop".to_string(),
        },
        "query_screenshot" => match args["question"].as_str() {
            Some(q) if !q.trim().is_empty() => {
                format!("re-query the last screenshot: {q}")
            }
            _ => "re-query the last screenshot".to_string(),
        },
        other => format!("run {other}"),
    }
}

/// Short human description of a node type, used in flow-position notices.
fn node_type_description(node_type: &str) -> &'static str {
    match node_type {
        "input" => "start node",
        "step" => "work step",
        "plan" => "planning node — probes the user with clarifying questions",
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

/// One entry in the tool registry: metadata plus the OpenAI function schema.
struct ToolDef {
    name: &'static str,
    description: &'static str,
    category: &'static str, // "web" | "terminal" | "filesystem"
    dangerous: bool,
    schema: serde_json::Value,
    /// Tools only offered when the flow graph qualifies (e.g. query_screenshot
    /// requires an earlier capture in this run).
    conditional: bool,
}

/// The full tool registry. Order here is the order shown in the UI.
fn tool_registry() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "web_search",
            description: "Search the web and return a list of result pages (url, title).",
            category: "web",
            dangerous: false,
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "The search query" },
                    "max_results": { "type": "integer", "description": "Maximum results to return (default 5)" }
                },
                "required": ["query"]
            }),
            conditional: false,
        },
        ToolDef {
            name: "fetch_url",
            description: "Fetch a URL and return its readable text content (title + body).",
            category: "web",
            dangerous: false,
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "The URL to fetch" }
                },
                "required": ["url"]
            }),
            conditional: false,
        },
        ToolDef {
            name: "run_command",
            description: "Run a shell command and return its combined stdout/stderr output with the exit code.",
            category: "terminal",
            dangerous: true,
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "The shell command to run" }
                },
                "required": ["command"]
            }),
            conditional: false,
        },
        ToolDef {
            name: "read_file",
            description: "Read a UTF-8 text file and return its contents (truncated). Only paths inside the user's home directory or /tmp are allowed.",
            category: "filesystem",
            dangerous: false,
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to the file to read" }
                },
                "required": ["path"]
            }),
            conditional: false,
        },
        ToolDef {
            name: "list_directory",
            description: "List the entries of a directory (name, whether it is a directory, and file size). Only paths inside the user's home directory or /tmp are allowed.",
            category: "filesystem",
            dangerous: false,
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to the directory to list" }
                },
                "required": ["path"]
            }),
            conditional: false,
        },
        ToolDef {
            name: "screenshot",
            description: "Capture the user's desktop screen to a PNG file and return its path plus a description of what is visible. Use this to visually verify the result of work — e.g. after launching an app, screenshot it to check the feature actually renders. Image analysis is routed separately; read_file does not provide image pixels to the reviewer.",
            category: "desktop",
            dangerous: false,
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "question": { "type": "string", "description": "Optional: what to look for in the screenshot (e.g. 'is the login form visible?'). Used to focus the visual analysis." }
                },
                "required": []
            }),
            conditional: false,
        },
        ToolDef {
            name: "query_screenshot",
            description: "Ask a follow-up question about a screenshot captured earlier in this flow (by the screenshot tool). The saved image is re-sent to the vision model with your question, so you get a fresh, focused description of what is visible — e.g. 'is the login form visible in the screenshot?' or 'what text is shown in the window?'. Only available when a screenshot was captured earlier in the flow.",
            category: "desktop",
            dangerous: false,
            schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "question": { "type": "string", "description": "The follow-up question to answer about the screenshot" }
                },
                "required": ["question"]
            }),
            conditional: true,
        },
    ]
}

/// Registry metadata for the frontend (tool panel + settings allow-list).
#[tauri::command]
pub async fn list_tool_definitions() -> Vec<serde_json::Value> {
    tool_registry()
        .iter()
        .map(|t| {
            serde_json::json!({
                "name": t.name,
                "description": t.description,
                "category": t.category,
                "dangerous": t.dangerous,
            })
        })
        .collect()
}

/// Tool names enabled for a node: the global allow-list (settings) intersected
/// with the node's per-node selection (None = all globally-allowed tools).
/// `has_screenshot` gates conditional tools (query_screenshot) — they are only
/// offered when a screenshot was captured earlier in the flow.
fn enabled_tool_names(
    node: Option<&CanvasNode>,
    chat_disabled: Option<&[String]>,
    has_screenshot: bool,
) -> Vec<String> {
    let disabled = crate::server::load_settings().disabled_tools;
    filter_tool_names(node, chat_disabled, has_screenshot, &disabled)
}

fn filter_tool_names(node: Option<&CanvasNode>, chat_disabled: Option<&[String]>, has_screenshot: bool, disabled: &[String]) -> Vec<String> {
    let registry: Vec<String> = tool_registry()
        .into_iter()
        .filter(|t| !t.conditional || has_screenshot)
        .map(|t| t.name.to_string())
        .collect();
    let global: Vec<String> = registry
        .into_iter()
        .filter(|name| !disabled.iter().any(|d| d == name))
        .collect();
    // Per-chat filter (the chat toolbar's tool selector) narrows further.
    let global: Vec<String> = match chat_disabled {
        Some(cd) => global
            .into_iter()
            .filter(|name| !cd.iter().any(|d| d == name))
            .collect(),
        None => global,
    };
    let enabled: Vec<String> = match node.and_then(|n| n.tools.as_ref()) {
        Some(selected) => global
            .into_iter()
            .filter(|name| selected.iter().any(|s| s == name))
            .collect(),
        None => global,
    };
    enabled.into_iter().filter(|name| {
        !matches!(node, Some(n) if n.node_type == "review" && n.screenshot != Some(true))
            || (name != "screenshot" && name != "query_screenshot")
    }).collect()
}

/// Tool definitions offered to flow agents, filtered by the global allow-list
/// and the node's per-node selection.
fn agent_tools(
    node: Option<&CanvasNode>,
    chat_disabled: Option<&[String]>,
    has_screenshot: bool,
) -> serde_json::Value {
    let enabled = enabled_tool_names(node, chat_disabled, has_screenshot);
    tool_schemas(&enabled)
}

fn tool_schemas(enabled: &[String]) -> serde_json::Value {
    serde_json::Value::Array(
        tool_registry()
            .into_iter()
            .filter(|t| enabled.iter().any(|n| n == t.name))
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.schema,
                    }
                })
            })
            .collect(),
    )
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
async fn execute_tool(
    name: &str,
    args: &serde_json::Value,
    session_id: Option<&str>,
    images: &mut ImageContext,
    vision_server: Option<&str>,
) -> String {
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
        "run_command" => {
            let cmd = args["command"].as_str().unwrap_or("").to_string();
            if cmd.trim().is_empty() {
                return "No command provided.".to_string();
            }
            let child = tokio::process::Command::new("sh")
                .arg("-c")
                .arg(&cmd)
                .output();
            match tokio::time::timeout(std::time::Duration::from_secs(30), child).await {
                Err(_) => "Command timed out after 30s.".to_string(),
                Ok(Err(e)) => format!("Command failed to start: {e}"),
                Ok(Ok(out)) => {
                    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    if !stderr.trim().is_empty() {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(&stderr.trim_end());
                    }
                    let code = out.status.code().unwrap_or(-1);
                    const LIMIT: usize = 8000;
                    let truncated = text.chars().count() > LIMIT;
                    let mut head: String = text.chars().take(LIMIT).collect();
                    if truncated {
                        head.push_str("\n… [output truncated]");
                    }
                    if head.trim().is_empty() {
                        head = "(no output)".to_string();
                    }
                    format!("{head}\n[exit code {code}]")
                }
            }
        }
        "read_file" => {
            let path = args["path"].as_str().unwrap_or("").to_string();
            match fs_path_allowed(&path) {
                Ok(canonical) => match std::fs::read_to_string(&canonical) {
                    Ok(content) => {
                        const LIMIT: usize = 12000;
                        if content.chars().count() <= LIMIT {
                            content
                        } else {
                            let head: String = content.chars().take(LIMIT).collect();
                            format!("{head}\n… [file truncated at {LIMIT} characters]")
                        }
                    }
                    Err(e) => format!("Could not read file: {e}"),
                },
                Err(e) => e,
            }
        }
        "list_directory" => {
            let path = args["path"].as_str().unwrap_or("").to_string();
            match fs_path_allowed(&path) {
                Ok(canonical) => match std::fs::read_dir(&canonical) {
                    Ok(entries) => {
                        let mut lines = Vec::new();
                        let mut truncated = false;
                        for entry in entries.flatten() {
                            if lines.len() >= 200 {
                                truncated = true;
                                break;
                            }
                            let name = entry.file_name().to_string_lossy().to_string();
                            let meta = entry.metadata().ok();
                            let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                            if is_dir {
                                lines.push(format!("{name}/ (dir)"));
                            } else {
                                lines.push(format!("{name} ({size} bytes)"));
                            }
                        }
                        if lines.is_empty() {
                            lines.push("(empty directory)".to_string());
                        }
                        if truncated {
                            lines.push("… [listing truncated at 200 entries]".to_string());
                        }
                        lines.join("\n")
                    }
                    Err(e) => format!("Could not list directory: {e}"),
                },
                Err(e) => e,
            }
        }
        "screenshot" => {
            let question = args["question"].as_str().unwrap_or("");
            match crate::tools::screenshot::capture_screen(session_id).await {
                Ok(shot) => {
                    eprintln!("[screenshot capture] method={} bytes={} path={}", shot.method, shot.bytes, shot.path.chars().take(300).collect::<String>());
                    let mut record = CaptureRecord { path: shot.path, route: None };
                    let result = describe_screenshot(&mut record, question, vision_server, images.preferred_server.as_deref()).await;
                    let path = record.path.clone();
                    images.captures.push(record);
                    match result {
                        Ok(description) => {
                            images.verified_this_step = true;
                            images.error = None;
                            format!("Screenshot at {path}. Visual analysis (not review verdict):\n{description}")
                        }
                        Err(e) => {
                            images.error = Some(e.clone());
                            format!("BLOCKED: Screenshot at {path} could not be analyzed: {e}. Do not guess its contents.")
                        }
                    }
                }
                Err(e) => {
                    images.error = Some(e.clone());
                    format!("BLOCKED: Capture unavailable: {e}")
                }
            }
        }
        "query_screenshot" => {
            let question = args["question"].as_str().unwrap_or("");
            if question.trim().is_empty() {
                return "No question provided.".to_string();
            }
            let Some(record) = images.captures.last_mut() else {
                return "No screenshot captured in this run.".to_string();
            };
            // Follow-ups must never silently change the backend/model used for this image.
            if record.route.is_none() {
                images.error = Some("No resolved vision backend for this image".into());
                return "BLOCKED: No resolved vision backend for this image.".into();
            }
            match describe_screenshot(record, question, vision_server, images.preferred_server.as_deref()).await {
                Ok(description) => format!("Same-image visual analysis (not review verdict):\n{description}"),
                Err(e) => {
                    images.error = Some(e.clone());
                    format!("BLOCKED: Image query unavailable: {e}")
                }
            }
        }
        other => format!("Unknown tool: {other}"),
    }
}

/// Only the selected model's metadata can confirm or deny image support.
fn reported_vision(data: &serde_json::Value, model_id: &str) -> Option<bool> {
    let model = data["data"].as_array()?.iter().find(|m| m["id"].as_str() == Some(model_id))?;
    let modalities = model.pointer("/architecture/input_modalities")
        .or_else(|| model.pointer("/meta/architecture/input_modalities"))
        .or_else(|| model.get("input_modalities"))?.as_array()?;
    Some(modalities.iter().any(|m| m.as_str() == Some("image")))
}

fn known_vision_model(model: &str) -> bool {
    let name = model.to_ascii_lowercase();
    ["llava", "bakllava", "moondream", "minicpm-v", "qwen2-vl", "qwen2.5-vl", "qwen3-vl", "internvl"]
        .iter().any(|marker| name.contains(marker))
}

async fn vision_capability(route: &VisionRoute) -> Option<bool> {
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(5)).build().ok()?;
    let mut req = client.get(format!("{}/v1/models", route.base_url.trim_end_matches('/')));
    if let Some(key) = &route.api_key { req = req.bearer_auth(key); }
    let response = req.send().await.ok()?;
    if !response.status().is_success() { return None; }
    reported_vision(&response.json().await.ok()?, &route.model)
}

fn vision_request(model: &str, question: &str, bytes: &[u8]) -> serde_json::Value {
    use base64::Engine;
    let data_url = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes));
    serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": if question.trim().is_empty() { "Describe the visible desktop and application state." } else { question }},
            {"type": "image_url", "image_url": {"url": data_url}}
        ]}],
        "stream": false
    })
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" { return None; }
    Some((u32::from_be_bytes(bytes[16..20].try_into().ok()?), u32::from_be_bytes(bytes[20..24].try_into().ok()?)))
}

async fn request_vision(route: &VisionRoute, question: &str, bytes: &[u8]) -> Result<String, String> {
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(120)).build().map_err(|e| e.to_string())?;
    let mut req = client.post(format!("{}/v1/chat/completions", route.base_url.trim_end_matches('/')))
        .json(&vision_request(&route.model, question, bytes));
    if let Some(key) = &route.api_key { req = req.bearer_auth(key); }
    let resp = req.send().await.map_err(|_| "Vision server unavailable".to_string())?;
    let status = resp.status();
    if !status.is_success() { return Err(format!("Vision server rejected image request ({status})")); }
    let parsed: serde_json::Value = resp.json().await.map_err(|_| "Invalid vision response".to_string())?;
    let text = parsed["choices"][0]["message"]["content"].as_str().unwrap_or("").trim();
    use base64::Engine;
    let mut diagnostic = text.replace(&base64::engine::general_purpose::STANDARD.encode(bytes), "[image omitted]");
    if let Some(key) = route.api_key.as_deref().filter(|k| !k.is_empty()) { diagnostic = diagnostic.replace(key, "[credential omitted]"); }
    eprintln!("[vision raw response; NOT review output] server={} model={} {}", route.server.chars().take(80).collect::<String>(), route.model.chars().take(160).collect::<String>(), diagnostic.chars().take(2000).collect::<String>());
    if text.is_empty() { Err("Empty vision response".into()) } else { Ok(text.to_string()) }
}

fn vision_candidates(explicit: Option<&str>, preferred: Option<&str>) -> Vec<String> {
    if let Some(name) = explicit { return vec![name.to_string()]; }
    // Auto may use the selected reasoning endpoint and local backends only.
    // Never discover a new remote Custom endpoint for private screenshots.
    let mut candidates = preferred.map(|s| vec![s.to_string()]).unwrap_or_default();
    for local in ["Basalt", "Ollama"] {
        if !candidates.iter().any(|n| n == local) { candidates.push(local.into()); }
    }
    candidates
}

async fn describe_screenshot(record: &mut CaptureRecord, question: &str, server: Option<&str>, preferred_server: Option<&str>) -> Result<String, String> {
    let bytes = std::fs::read(&record.path).map_err(|_| "Captured image is not readable".to_string())?;
    let (width, height) = png_dimensions(&bytes).ok_or("Capture is not a PNG image")?;
    if let Some(route) = &record.route {
        eprintln!("[vision delivery] path={} dimensions={}x{} bytes={} server={} model={} same-image", record.path.chars().take(300).collect::<String>(), width, height, bytes.len(), route.server.chars().take(80).collect::<String>(), route.model.chars().take(160).collect::<String>());
        return request_vision(route, question, &bytes).await;
    }
    let explicit = server.filter(|s| !s.is_empty());
    let candidates = vision_candidates(explicit, preferred_server);
    let mut last_error = "No available vision-capable backend".to_string();
    for name in candidates {
        let resolved = match crate::server::resolve_chat_server(name.clone()).await {
            Ok(r) => r,
            Err(_) => { eprintln!("[vision selection] {name}: unavailable"); continue; }
        };
        let route = VisionRoute {
            server: name,
            base_url: resolved["base_url"].as_str().unwrap_or_default().into(),
            model: resolved["model_id"].as_str().unwrap_or_default().into(),
            api_key: resolved["api_key"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
        };
        let capable = vision_capability(&route).await.unwrap_or_else(|| known_vision_model(&route.model));
        if !capable {
            last_error = format!("{} / {}: image support not confirmed", route.server, route.model);
            eprintln!("[vision selection] {last_error}");
            continue;
        }
        eprintln!("[vision delivery] path={} dimensions={}x{} bytes={} server={} model={}", record.path.chars().take(300).collect::<String>(), width, height, bytes.len(), route.server.chars().take(80).collect::<String>(), route.model.chars().take(160).collect::<String>());
        record.route = Some(route.clone());
        match request_vision(&route, question, &bytes).await {
            Ok(text) => { return Ok(text); }
            Err(e) => {
                last_error = format!("{} / {}: {e}", route.server, route.model);
                eprintln!("[vision selection] {last_error}; {}", if explicit.is_some() { "explicit selection: no fallback" } else { "trying next allowed local backend" });
            }
        }
    }
    Err(last_error)
}

/// Resolve a filesystem path and reject anything outside the user's home
/// directory or /tmp. Returns the canonicalized path when allowed.
fn fs_path_allowed(path: &str) -> Result<std::path::PathBuf, String> {
    if path.trim().is_empty() {
        return Err("No path provided.".to_string());
    }
    let candidate = std::fs::canonicalize(path).map_err(|e| format!("Path not accessible: {e}"))?;
    let home = dirs::home_dir().ok_or("Cannot determine the home directory")?;
    let home = std::fs::canonicalize(&home).unwrap_or(home);
    let tmp = std::fs::canonicalize("/tmp").unwrap_or_else(|_| std::path::PathBuf::from("/tmp"));
    let under = |root: &std::path::Path| candidate == root || candidate.starts_with(root);
    if under(&home) || under(&tmp) {
        Ok(candidate)
    } else {
        Err("Access denied: only paths inside the home directory or /tmp are allowed.".to_string())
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
    let system =
        "You are the main orchestrating agent of an automated flow. A subagent \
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
    manual_permissions: &AtomicBool,
    images: &mut ImageContext,
) -> Result<String, String> {
    // Reset per-review verification, retaining run-local captures for same-image queries.
    // Tool schemas and execution permissions are refreshed each round/call.
    images.verified_this_step = false;
    images.error = None;
    let vision_server = if node.node_type == "review" { node.server.as_deref() } else { None };
    // Chat-mode runs may target a specific server; canvas runs use the default.
    let target = match server_override.filter(|s| !s.is_empty()) {
        Some(name) => name.to_string(),
        None => crate::server::load_default_server_name()
            .ok_or("No default AI server selected — choose one in Settings")?,
    };
    images.preferred_server = Some(target.clone());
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
    // Per-chat tool filter: the chat's toolbar selector narrows the tool set
    // for this session's runs (canvas runs pass None = no chat filter).
    let chat_disabled: Option<Vec<String>> = session_id.and_then(chat_disabled_tools);
    let chat_disabled_ref = chat_disabled.as_deref();
    if node.node_type == "review" && node.screenshot == Some(true)
        && !enabled_tool_names(Some(node), chat_disabled_ref, !images.captures.is_empty()).iter().any(|t| t == "screenshot") {
        return Ok("BLOCKED: Screenshot verification is required but capture is denied by tool permissions; result is unverified.".into());
    }
    // Start and Finish nodes never get tools: Start is pure routing and
    // Finish only relays the final answer.
    let node_has_tools = !matches!(node.node_type.as_str(), "input" | "output");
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
        let final_review_round = node.node_type == "review" && round >= max_tool_rounds;
        if final_review_round {
            messages.push(serde_json::json!({
                "role": "system",
                "content": "The tool budget is exhausted. No more tools are available. Assess the results already received and issue your final PASS, FAIL, or BLOCKED verdict now. If evidence is insufficient or contradictory, use BLOCKED and explain what remains unverified. Do not invent evidence or assume X11 window-listing commands are authoritative on Wayland."
            }));
        }
        if round >= max_tool_rounds && !final_review_round {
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
        let current_chat_disabled = session_id.and_then(chat_disabled_tools);
        let tools = if node_has_tools && !final_review_round {
            agent_tools(Some(node), current_chat_disabled.as_deref(), !images.captures.is_empty())
        } else { serde_json::json!([]) };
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
            return Ok(final_review_response(node, images, full_response));
        }
        if final_review_round {
            return Ok("BLOCKED: Reviewer requested more tools after its budget was exhausted; result remains unverified.".into());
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
            // Disabled or hallucinated tool: refuse instead of executing.
            let current_chat_disabled = session_id.and_then(chat_disabled_tools);
            let enabled_tools = enabled_tool_names(Some(node), current_chat_disabled.as_deref(), !images.captures.is_empty());
            if !node_has_tools || !enabled_tools.iter().any(|t| t == name) {
                if node.node_type == "review" && node.screenshot == Some(true) && matches!(name.as_str(), "screenshot" | "query_screenshot") {
                    return Ok("BLOCKED: Required image tool is not enabled; result is unverified.".into());
                }
                messages.push(serde_json::json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "content": "This tool is not enabled for this node.",
                }));
                continue;
            }
            // Manual permission mode: pause and ask the user to approve or
            // deny this specific tool call before running it. The flag is
            // re-checked per call so a mid-run switch to "allow all" (the
            // user flipping the toolbar toggle) takes effect immediately
            // without waiting for the next prompt.
            if manual_permissions.load(Ordering::Relaxed) {
                if let Some(sid) = session_id {
                    let req_id = format!("{flow_id}:{id}");
                    let approval = set_tool_approval(&req_id);
                    let _ = app.emit(
                        &format!("chat://tool-approval/{sid}"),
                        serde_json::json!({
                            "id": req_id,
                            "name": name,
                            "args": args.to_string(),
                            "summary": tool_call_summary(name, args),
                            "node_id": node.id,
                            "node_label": node.label,
                        }),
                    );
                    approval.notify.notified().await;
                    clear_tool_approval(&req_id);
                    if cancel.load(Ordering::Relaxed) {
                        return Err("Stopped by user".to_string());
                    }
                    if !approval.approved.load(Ordering::Relaxed) {
                        if node.node_type == "review" && matches!(name.as_str(), "screenshot" | "query_screenshot") {
                            return Ok("BLOCKED: User denied image verification; result is unverified.".into());
                        }
                        let _ = app.emit(
                            &format!("chat://tool-approval/{sid}"),
                            serde_json::json!({ "id": req_id, "resolved": true }),
                        );
                        messages.push(serde_json::json!({
                            "role": "tool",
                            "tool_call_id": id,
                            "content": "The user denied this tool call. Do not retry it; proceed without it or explain why the task cannot continue.",
                        }));
                        continue;
                    }
                    let _ = app.emit(
                        &format!("chat://tool-approval/{sid}"),
                        serde_json::json!({ "id": req_id, "resolved": true }),
                    );
                }
            }
            let current_chat_disabled = session_id.and_then(chat_disabled_tools);
            if !enabled_tool_names(Some(node), current_chat_disabled.as_deref(), !images.captures.is_empty()).iter().any(|t| t == name) {
                if node.node_type == "review" {
                    return Ok("BLOCKED: Tool permissions changed during review; result is unverified.".into());
                }
                messages.push(serde_json::json!({"role": "tool", "tool_call_id": id, "content": "Tool is no longer enabled."}));
                continue;
            }
            let activity = match name.as_str() {
                "web_search" => format!(
                    "🔍 Searching the web for \"{}\"…",
                    args["query"].as_str().unwrap_or("")
                ),
                "fetch_url" => format!("🔗 Fetching {}", args["url"].as_str().unwrap_or("")),
                "run_command" => format!(
                    "💻 Running `{}`…",
                    args["command"].as_str().unwrap_or("")
                ),
                "read_file" => format!(
                    "📄 Reading {}",
                    args["path"].as_str().unwrap_or("")
                ),
                "list_directory" => format!(
                    "📂 Listing {}",
                    args["path"].as_str().unwrap_or("")
                ),
                "screenshot" => format!(
                    "📸 Capturing the screen{}…",
                    args["question"].as_str()
                        .filter(|q| !q.trim().is_empty())
                        .map(|q| format!(" to check \"{q}\""))
                        .unwrap_or_default()
                ),
                "query_screenshot" => format!(
                    "🔎 Re-querying the last screenshot: \"{}\"…",
                    args["question"].as_str().unwrap_or("")
                ),
                other => format!("Running tool {other}…"),
            };
            emit_tool_activity(app, flow_id, session_id, node, &activity);
            let started = std::time::Instant::now();
            let result = execute_tool(name, args, session_id, images, vision_server).await;
            if node.node_type == "review" {
                if let Some(error) = &images.error { return Ok(format!("BLOCKED: {error}. Review is unverified; flow stopped.")); }
            }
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
    // Canvas Test runs always allow all tools (no chat permission bar there).
    let allow_all = Arc::new(AtomicBool::new(true));
    let result = run_flow_inner(&app, &flow_id, &cancel, user_message.as_deref(), session_id.as_deref(), None, &allow_all).await;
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
    manual_permissions: bool,
) -> Result<String, String> {
    // Live permission flag: the frontend can flip the toolbar toggle to
    // "allow all" mid-run; set_tool_permission updates this so the tool loop
    // stops prompting without waiting for the next approval.
    let manual_flag = set_manual_permission(&session_id, manual_permissions);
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
        &manual_flag,
    )
    .await;
    clear_cancel_flag(&flow_id);
    clear_manual_permission(&session_id);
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
                    // The final response may be composed WITHOUT streaming
                    // (e.g. a BLOCKED review verdict), so the frontend needs
                    // it here — otherwise the reply never appears in the chat.
                    "response": final_response,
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
    manual_permissions: &AtomicBool,
) -> Result<FlowRunResult, String> {
    let store = crate::canvas::load_store()?;
    let flow = store
        .flows
        .iter()
        .find(|f| f.id == flow_id)
        .ok_or_else(|| format!("Flow not found: {flow_id}"))?;

    if flow.nodes.iter().any(|n| n.node_type == "screenshot") {
        let mut checked = flow.clone();
        crate::canvas::migrate_screenshots(&mut checked)?;
        return Err("Legacy screenshot migration requires reloading this flow before execution".into());
    }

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
    let mut review_retries = ReviewRetries::default();
    // The node visited immediately before the current one, used by review
    // nodes to loop back to the previous step on a FAIL verdict.
    let mut prev_id: Option<String> = None;
    // Screenshots captured during this run (newest last). Once non-empty,
    // nodes get the query_screenshot tool so they can re-probe the image.
    let mut images = ImageContext::default();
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
        if !visited.insert(node.id.clone()) {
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
            let final_response_out =
                run_finish_step(app, flow_id, session_id, &node, &context, server_override, cancel).await?;
            steps.push(FlowStepResult {
                node_id: node.id.clone(),
                node_label: node.label.clone(),
                node_type: node.node_type.clone(),
                agent,
                response: final_response_out.clone(),
            });
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://step-done/{sid}"),
                    None => format!("flow://step-done/{flow_id}"),
                },
                serde_json::json!({
                    "node_id": node.id,
                    "node_label": node.label,
                    "response": final_response_out,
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
                // The Finish node's output is the chat's assistant reply —
                // not the raw accumulated context (which is step metadata).
                final_response: final_response_out,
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

        // Plan nodes: one non-streaming AI call produces clarifying questions,
        // which are shown to the user in the chat. The flow pauses until the
        // user answers, then continues along the single outgoing edge.
        if node.node_type == "plan" {
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://step-start/{sid}"),
                    None => format!("flow://step-start/{flow_id}"),
                },
                step_event,
            );
            let prev_node = prev_id.as_deref().and_then(|id| node_by_id.get(id).copied());
            let next_node = flow
                .edges
                .iter()
                .find(|e| e.from == node.id)
                .and_then(|e| node_by_id.get(e.to.as_str()).copied());
            let target = match server_override.filter(|s| !s.is_empty()) {
                Some(name) => name.to_string(),
                None => crate::server::load_default_server_name()
                    .ok_or("No default AI server selected — choose one in Settings")?,
            };
            let resolved = crate::server::resolve_chat_server(target).await?;
            let base_url = resolved["base_url"].as_str().unwrap_or_default().to_string();
            let model_id = resolved["model_id"].as_str().unwrap_or_default().to_string();
            let api_key = resolved["api_key"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string());
            let body = serde_json::json!({
                "model": model_id,
                "messages": [
                    { "role": "system", "content": system_prompt(node, &agent, prev_node, next_node) },
                    { "role": "user", "content": build_prompt(node, &context, None) },
                ],
                "stream": false,
            });
            let client = reqwest::Client::new();
            let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));
            let mut req = client.post(&url).json(&body);
            if let Some(key) = api_key.as_deref() {
                req = req.header("Authorization", format!("Bearer {key}"));
            }
            let resp = req.send().await.map_err(|e| format!("Plan request failed: {e}"))?;
            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(format!("Model error {status}: {text}"));
            }
            let parsed: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
            let raw = parsed
                .get("choices")
                .and_then(|c| c.as_array())
                .and_then(|c| c.first())
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("content"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            // Tolerate markdown fences and stray prose around the JSON array.
            let raw = raw.trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
            let questions: Vec<serde_json::Value> = match (raw.find('['), raw.rfind(']')) {
                (Some(start), Some(end)) if end > start => {
                    serde_json::from_str(&raw[start..=end]).unwrap_or_default()
                }
                _ => Vec::new(),
            };
            if questions.is_empty() {
                let _ = app.emit(
                    &match session_id {
                        Some(sid) => format!("chat://narration/{sid}"),
                        None => format!("flow://narration/{flow_id}"),
                    },
                    serde_json::json!({
                        "message": format!("Plan \"{}\": no clarifying questions — proceeding.", node.label),
                        "node_id": node.id,
                        "node_label": node.label,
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
                steps.push(FlowStepResult {
                    node_id: node.id.clone(),
                    node_label: node.label.clone(),
                    node_type: node.node_type.clone(),
                    agent: agent.clone(),
                    response: String::new(),
                });
                if !context.is_empty() {
                    context.push('\n');
                }
                context.push_str(&format!("Step \"{}\": (no questions)", node.label));
                let next_id = flow
                    .edges
                    .iter()
                    .find(|e| e.from == node.id)
                    .map(|e| e.to.clone());
                prev_id = Some(node.id.clone());
                match next_id {
                    Some(next_id) => current_id = next_id,
                    None => {
                        return Ok(FlowRunResult {
                            nodes_visited: steps.len(),
                            steps,
                            final_response: context,
                        });
                    }
                }
                continue;
            }
            // Register the waiter, show the questions in the chat, and pause.
            let req_id = format!("{flow_id}:{}", node.id);
            let state = set_plan_questions(&req_id);
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://plan-questions/{sid}"),
                    None => format!("flow://plan-questions/{flow_id}"),
                },
                serde_json::json!({
                    "id": req_id,
                    "node_id": node.id,
                    "node_label": node.label,
                    "questions": questions,
                }),
            );
            state.notify.notified().await;
            clear_plan_questions(&req_id);
            if cancel.load(Ordering::Relaxed) {
                return Err("Stopped by user".to_string());
            }
            let answer = state
                .answer
                .lock()
                .ok()
                .and_then(|slot| slot.clone())
                .unwrap_or_default();
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://narration/{sid}"),
                    None => format!("flow://narration/{flow_id}"),
                },
                serde_json::json!({
                    "message": format!("Plan \"{}\": user answered — continuing.", node.label),
                    "node_id": node.id,
                    "node_label": node.label,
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
                    "response": answer,
                }),
            );
            steps.push(FlowStepResult {
                node_id: node.id.clone(),
                node_label: node.label.clone(),
                node_type: node.node_type.clone(),
                agent: agent.clone(),
                response: answer.clone(),
            });
            if !context.is_empty() {
                context.push('\n');
            }
            context.push_str(&format!("Step \"{}\": user answered: {}", node.label, answer.trim()));
            let next_id = flow
                .edges
                .iter()
                .find(|e| e.from == node.id)
                .map(|e| e.to.clone());
            if let Some(ref target) = next_id {
                let target_label = node_by_id
                    .get(target.as_str())
                    .map(|n| n.label.clone())
                    .unwrap_or_else(|| target.clone());
                let _ = app.emit(
                    &match session_id {
                        Some(sid) => format!("chat://narration/{sid}"),
                        None => format!("flow://narration/{flow_id}"),
                    },
                    serde_json::json!({
                        "message": format!("\"{}\" finished — moving to \"{}\".", node.label, target_label),
                        "node_id": node.id,
                        "node_label": node.label,
                    }),
                );
            }
            prev_id = Some(node.id.clone());
            match next_id {
                Some(next_id) => current_id = next_id,
                None => {
                    return Ok(FlowRunResult {
                        nodes_visited: steps.len(),
                        steps,
                        final_response: context,
                    });
                }
            }
            continue;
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
        let node_server_override: Option<String> = if agent == "subagent" && node.node_type != "review" {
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
            // Confirm what the subagent will receive: its system prompt role,
            // the node's own user instruction, and (when composed) the main
            // agent's directed brief — all sent together in one call.
            let node_instruction = node
                .instruction
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("(node has no user instruction — using the step default)");
            let brief_note = match pending_brief.as_deref().filter(|b| !b.is_empty()) {
                Some(_) => " + the main agent's directed brief (above)",
                None => " (no brief — using the node instruction alone)",
            };
            let _ = app.emit(
                &match session_id {
                    Some(sid) => format!("chat://narration/{sid}"),
                    None => format!("flow://narration/{flow_id}"),
                },
                serde_json::json!({
                    "message": format!(
                        "Spawning subagent for \"{}\"{} — sending its system prompt (delegated-subagent role), the node's user instruction, and{} in one call:\n> {}",
                        node.label,
                        if let Some(s) = node.server.as_deref().filter(|s| !s.is_empty()) {
                            format!(" on {s}")
                        } else {
                            String::new()
                        },
                        brief_note,
                        node_instruction,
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
            manual_permissions,
            &mut images,
        )
        .await.map_err(|e| if node.node_type == "review" { format!("BLOCKED: Review unavailable; result unverified: {e}") } else { e })?;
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
            match review_action(node, &response, prev_id.as_deref(), &mut review_retries, &mut visited)? {
                ReviewAction::StopUnverified => {
                    return Ok(FlowRunResult {
                        nodes_visited: steps.len(), steps,
                        final_response: format!("BLOCKED: Review unverified; flow stopped.\n{response}"),
                    });
                }
                ReviewAction::Retry(target) => Some(target),
                ReviewAction::Continue => flow.edges.iter().find(|e| e.from == node.id).map(|e| e.to.clone()),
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
                // Wake any tool-approval pause for this flow so the run
                // unwinds instead of hanging on the Approve/Deny prompt.
                if let Ok(amap) = TOOL_APPROVALS.lock() {
                    if let Some(am) = amap.as_ref() {
                        for (id, state) in am.iter() {
                            if id.starts_with(&format!("{flow_id}:")) {
                                state.notify.notify_waiters();
                            }
                        }
                    }
                }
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
#[cfg(test)]
mod review_screenshot_tests {
    use super::*;
    use serde_json::json;

    fn node(id: &str, kind: &str) -> CanvasNode {
        serde_json::from_value(json!({"id": id, "type": kind, "label": id, "x": 0, "y": 0})).unwrap()
    }

    #[test]
    fn verdicts_never_implicitly_approve() {
        assert_eq!(review_verdict("PASS: verified"), ReviewVerdict::Pass);
        assert_eq!(review_verdict("FAIL: blank application window"), ReviewVerdict::Fail);
        for response in ["", "Probably fine", "PASSING", "INCONCLUSIVE: unavailable", "BLOCKED", "Analysis: PASS"] {
            assert_eq!(review_verdict(response), ReviewVerdict::Blocked, "{response}");
        }
        let mut review = node("review", "review");
        review.screenshot = Some(true);
        let mut images = ImageContext::default();
        assert_eq!(review_verdict(&final_review_response(&review, &images, "PASS".into())), ReviewVerdict::Blocked);
        images.verified_this_step = true;
        assert_eq!(final_review_response(&review, &images, "FAIL: blank UI is a defect".into()), "FAIL: blank UI is a defect");
        images.error = Some("vision unavailable".into());
        assert_eq!(review_verdict(&final_review_response(&review, &images, "PASS".into())), ReviewVerdict::Blocked);
    }

    #[test]
    fn work_review_multiple_cycles_retain_feedback_and_are_bounded() {
        let work = node("work", "step");
        let mut review = node("review", "review");
        let mut retries = ReviewRetries::default();
        let mut visited = HashSet::from(["start".into(), "work".into(), "review".into()]);
        let mut context = String::new();
        for cycle in 1..=3 {
            context.push_str(&format!("\nReview: FAIL: fix issue {cycle}"));
            assert_eq!(review_action(&review, "FAIL: fix it", Some("work"), &mut retries, &mut visited).unwrap(), ReviewAction::Retry("work".into()));
            assert!(visited.insert("work".into()));
            assert!(build_prompt(&work, &context, None).contains(&format!("fix issue {cycle}")));
            assert!(visited.insert("review".into()));
        }
        assert!(visited.contains("start"));
        assert!(retries.retry("review", Some("work"), &mut visited).is_err());
        assert!(retries.retry("other-review", None, &mut visited).is_err());
        assert_eq!(review_verdict("BLOCKED: capture unavailable"), ReviewVerdict::Blocked);
        assert_eq!(retries.counts["review"], 3);
        let snapshot = visited.clone();
        for response in ["BLOCKED: capture unavailable", "INCONCLUSIVE", "", "unrecognized"] {
            assert_eq!(review_action(&review, response, Some("work"), &mut retries, &mut visited).unwrap(), ReviewAction::StopUnverified);
        }
        assert_eq!(visited, snapshot);
        assert_eq!(review_action(&review, "PASS: verified", Some("work"), &mut retries, &mut visited).unwrap(), ReviewAction::Continue);
        review.loop_on_fail = Some(false);
        assert_eq!(review_action(&review, "FAIL: actual defect", Some("work"), &mut retries, &mut visited).unwrap(), ReviewAction::Continue);
    }

    #[test]
    fn permissions_intersect_and_queries_refresh_after_capture() {
        let mut review = node("review", "review");
        review.screenshot = Some(true);
        let has = |list: &[String], tool: &str| list.iter().any(|s| s == tool);
        let before = filter_tool_names(Some(&review), None, false, &[]);
        assert!(has(&before, "screenshot"));
        assert!(!has(&before, "query_screenshot"));
        let after = filter_tool_names(Some(&review), None, true, &[]);
        assert!(has(&after, "query_screenshot"));
        assert!(!tool_schemas(&before).as_array().unwrap().iter().any(|t| t["function"]["name"] == "query_screenshot"));
        assert!(tool_schemas(&after).as_array().unwrap().iter().any(|t| t["function"]["name"] == "query_screenshot"));
        for tool in ["screenshot", "query_screenshot"] {
            let denial = vec![tool.to_string()];
            assert!(!has(&filter_tool_names(Some(&review), None, true, &denial), tool));
            assert!(!has(&filter_tool_names(Some(&review), Some(&denial), true, &[]), tool));
        }
        review.tools = Some(vec!["read_file".into()]);
        assert!(!has(&filter_tool_names(Some(&review), None, true, &[]), "screenshot"));
        review.tools = None;
        review.screenshot = None;
        let off = filter_tool_names(Some(&review), None, true, &[]);
        assert!(!has(&off, "screenshot"));
        assert!(!has(&off, "query_screenshot"));
        assert!(has(&filter_tool_names(Some(&node("work", "step")), None, false, &[]), "screenshot"));
    }

    #[test]
    fn metadata_matches_selected_model_and_auto_stays_in_scope() {
        let data = json!({"data": [
            {"id": "unrelated", "architecture": {"input_modalities": ["image", "text"]}},
            {"id": "selected", "meta": {"architecture": {"input_modalities": ["text"]}}}
        ]});
        assert_eq!(reported_vision(&data, "selected"), Some(false));
        assert_eq!(reported_vision(&data, "absent"), None);
        assert_eq!(reported_vision(&data, "unrelated"), Some(true));
        assert!(!known_vision_model("qwen-coder"));
        assert!(!known_vision_model("gemma-text"));
        assert!(known_vision_model("qwen2.5-vl:7b"));
        assert_eq!(vision_candidates(Some("Custom"), Some("Basalt")), vec!["Custom"]);
        assert_eq!(vision_candidates(None, Some("Basalt")), vec!["Basalt", "Ollama"]);
        assert_eq!(vision_candidates(None, Some("Custom")), vec!["Custom", "Basalt", "Ollama"]);
        assert!(!vision_candidates(None, Some("Ollama")).contains(&"Custom".into()));
    }

    #[test]
    fn request_preserves_original_png_bytes() {
        use base64::Engine;
        let bytes = b"\x89PNG\r\n\x1a\noriginal unmodified PNG payload";
        let body = vision_request("selected-model", "is the form visible?", bytes);
        assert_eq!(body["model"], "selected-model");
        let url = body["messages"][0]["content"][1]["image_url"]["url"].as_str().unwrap();
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(url.strip_prefix("data:image/png;base64,").unwrap()).unwrap(), bytes);
        assert_eq!(body["messages"][0]["content"][0]["text"], "is the form visible?");
    }

    // A local HTTP stub only: no capture program or external model is invoked.
    async fn mock_http(responses: Vec<(u16, serde_json::Value)>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let mut requests = vec![];
            for (status, body) in responses {
                let (mut stream, _) = tokio::time::timeout(std::time::Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
                let mut request = Vec::new();
                loop {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&buf[..n]);
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        let header = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                        let length = header.lines().find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                        if request.len() >= end + 4 + length { break; }
                    }
                }
                requests.push(String::from_utf8(request).unwrap());
                let body = body.to_string();
                stream.write_all(format!("HTTP/1.1 {status} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
            requests
        });
        (url, handle)
    }

    #[tokio::test]
    async fn authenticated_probe_and_image_request_match_model() {
        let (url, handle) = mock_http(vec![
            (200, json!({"data": [{"id": "other", "architecture": {"input_modalities": ["text"]}}, {"id": "chosen-vl", "architecture": {"input_modalities": ["image"]}}]})),
            (200, json!({"choices": [{"message": {"content": "A blank-looking window"}}]})),
            (400, json!({"error": "image rejected"})),
        ]).await;
        let route = VisionRoute { server: "mock".into(), base_url: url, model: "chosen-vl".into(), api_key: Some("mock-credential".into()) };
        assert_eq!(vision_capability(&route).await, Some(true));
        assert_eq!(request_vision(&route, "describe", b"original PNG bytes").await.unwrap(), "A blank-looking window");
        assert!(request_vision(&route, "again", b"original PNG bytes").await.unwrap_err().contains("400"));
        let requests = handle.await.unwrap();
        assert!(requests.iter().all(|r| r.to_ascii_lowercase().contains("authorization: bearer mock-credential")));
        assert!(requests[0].starts_with("GET /v1/models"));
        assert!(requests[1].contains("chosen-vl"));
    }

    #[tokio::test]
    async fn same_image_followup_pins_route_without_probe_or_recapture() {
        let (url, handle) = mock_http(vec![(200, json!({"choices": [{"message": {"content": "The saved image has a form"}}]}))]).await;
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend_from_slice(&640u32.to_be_bytes());
        bytes.extend_from_slice(&480u32.to_be_bytes());
        let path = format!(".review-test-image-{}.png", uuid::Uuid::new_v4());
        std::fs::write(&path, &bytes).unwrap();
        let mut record = CaptureRecord { path: path.clone(), route: Some(VisionRoute { server: "pinned".into(), base_url: url, model: "original-model".into(), api_key: None }) };
        let result = describe_screenshot(&mut record, "is there a form?", Some("different-server"), Some("other")).await;
        std::fs::remove_file(path).unwrap();
        assert_eq!(result.unwrap(), "The saved image has a form");
        let requests = handle.await.unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].starts_with("POST /v1/chat/completions"));
        assert!(requests[0].contains("original-model"));
        assert_eq!(record.route.unwrap().server, "pinned");
        assert!(ImageContext::default().captures.is_empty());
    }
}
