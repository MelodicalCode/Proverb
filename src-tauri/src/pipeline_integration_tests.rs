//! Real native pipeline tests (no replacement node executor).
//! Run alone: xvfb-run -a cargo test --manifest-path src-tauri/Cargo.toml --lib
//! pipeline_integration_tests::native_pipeline -- --ignored --exact --nocapture
//! Re-execution isolates HOME, XDG, Git configuration, and all application state.

use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use tauri::{Listener, Manager};

const NAME: &str = "pipeline_integration_tests::native_pipeline";
const CHILD: &str = "PROVERB_PIPELINE_CHILD";
const DESIGN: &str =
    "Fixture design: change only fixture.js and independently measure its changed line.";
const DIAGNOSIS: &str = "REPRODUCED\n## Reported\nFixture mismatch\n## Observed\nWrong fixture value\n## Evidence\nUser confirmed fixture\n## Root cause\nFixture constant\n## Proposed fix\nChange fixture value";

struct Directory(PathBuf);
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "native GTK display required; run alone under xvfb-run"]
fn native_pipeline() {
    if std::env::var_os(CHILD).is_some() {
        child();
        return;
    }
    let root = Directory(
        std::env::current_dir()
            .unwrap()
            .join(format!(".pipeline-native-{}", uuid::Uuid::new_v4())),
    );
    for name in ["home", "data", "config", "cache", "runtime", "tmp"] {
        std::fs::create_dir_all(root.0.join(name)).unwrap();
    }
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        root.0.join("runtime"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let mut process = Command::new("timeout");
    process
        .args(["120s"])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            NAME,
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .env("HOME", root.0.join("home"))
        .env("XDG_DATA_HOME", root.0.join("data"))
        .env("XDG_CONFIG_HOME", root.0.join("config"))
        .env("XDG_CACHE_HOME", root.0.join("cache"))
        .env("XDG_RUNTIME_DIR", root.0.join("runtime"))
        .env("TMPDIR", root.0.join("tmp"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}/no-bus", root.0.display()),
        )
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .stdin(Stdio::null());
    assert!(
        process.status().unwrap().success(),
        "native pipeline child failed or exceeded 120 seconds"
    );
}

#[derive(Clone)]
struct Reply {
    content: String,
    tool: Option<(&'static str, Value)>,
}
fn text(content: impl Into<String>) -> Reply {
    Reply {
        content: content.into(),
        tool: None,
    }
}
fn tool(name: &'static str, args: Value) -> Reply {
    Reply {
        content: String::new(),
        tool: Some((name, args)),
    }
}

struct Fixture {
    url: String,
    replies: Arc<Mutex<VecDeque<Reply>>>,
    requests: Arc<Mutex<Vec<Value>>>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Fixture {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let replies = Arc::new(Mutex::new(VecDeque::<Reply>::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (queue, recorded) = (replies.clone(), requests.clone());
        let worker = thread::spawn(move || {
            for socket in listener.incoming() {
                let mut socket = socket.unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                socket
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let Some(body) = read_request(&mut socket) else {
                    break;
                };
                assert_eq!(body["model"], "pipeline-fixture");
                let reply = queue
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("unexpected model request");
                if let Some((name, _)) = &reply.tool {
                    assert!(
                        body["tools"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|t| t["function"]["name"] == *name),
                        "tool {name} must be offered"
                    );
                }
                let streaming = body["stream"] == true;
                recorded.lock().unwrap().push(body);
                let (mime, response) = if streaming {
                    let deltas = if let Some((name, args)) = reply.tool {
                        let args = args.to_string();
                        let split = args.len() / 2;
                        vec![
                            json!({"tool_calls":[{"index":0,"id":"fixture-tool","type":"function","function":{"name":name,"arguments":&args[..split]}}]}),
                            json!({"tool_calls":[{"index":0,"function":{"arguments":&args[split..]}}]}),
                        ]
                    } else {
                        vec![json!({"content":reply.content})]
                    };
                    let mut sse = String::new();
                    for delta in deltas {
                        sse.push_str(&format!(
                            "data: {}\n\n",
                            json!({"choices":[{"delta":delta}]})
                        ));
                    }
                    sse.push_str("data: {\"choices\":[],\"usage\":{\"completion_tokens\":3}}\n\ndata: [DONE]\n\n");
                    ("text/event-stream", sse)
                } else {
                    ("application/json", json!({"choices":[{"message":{"role":"assistant","content":reply.content}}],"usage":{"completion_tokens":3}}).to_string())
                };
                let _ = write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len());
            }
        });
        Self {
            url,
            replies,
            requests,
            worker: Some(worker),
        }
    }
    fn enqueue(&self, replies: impl IntoIterator<Item = Reply>) {
        assert!(
            self.replies.lock().unwrap().is_empty(),
            "previous scenario left replies unused"
        );
        self.replies.lock().unwrap().extend(replies);
    }
    fn exhausted(&self) {
        assert!(
            self.replies.lock().unwrap().is_empty(),
            "not all model rounds executed"
        );
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let address = self.url.strip_prefix("http://").unwrap();
        if let Ok(mut socket) = TcpStream::connect(address) {
            let _ = socket.write_all(b"STOP\r\n\r\n");
        }
        if let Some(worker) = self.worker.take() {
            if let Err(error) = worker.join() {
                if !thread::panicking() {
                    std::panic::resume_unwind(error);
                }
            }
        }
    }
}
fn read_request(socket: &mut TcpStream) -> Option<Value> {
    let mut bytes = Vec::new();
    let (start, length) = loop {
        let mut buffer = [0; 4096];
        let n = socket.read(&mut buffer).unwrap();
        assert_ne!(n, 0, "incomplete fixture request");
        bytes.extend_from_slice(&buffer[..n]);
        assert!(bytes.len() < 2_000_000);
        if let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&bytes[..end]);
            if headers == "STOP" {
                return None;
            }
            assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1"));
            assert!(!headers.to_ascii_lowercase().contains("authorization:"));
            let length = headers
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            break (end + 4, length);
        }
    };
    while bytes.len() < start + length {
        let mut buffer = [0; 4096];
        let n = socket.read(&mut buffer).unwrap();
        assert_ne!(n, 0);
        bytes.extend_from_slice(&buffer[..n]);
    }
    Some(serde_json::from_slice(&bytes[start..start + length]).unwrap())
}

fn node(id: &str, kind: &str, tools: &[&str]) -> crate::canvas::CanvasNode {
    serde_json::from_value(json!({"id":id,"type":kind,"label":id,"x":0,"y":0,"instruction":format!("Fixture node {id}"),"tools":tools,"coverage_threshold":80})).unwrap()
}
fn flow(
    id: &str,
    nodes: Vec<crate::canvas::CanvasNode>,
    links: &[(&str, &str, Option<&str>)],
) -> crate::canvas::Flow {
    crate::canvas::Flow {
        id: id.into(),
        name: id.into(),
        nodes,
        edges: links
            .iter()
            .enumerate()
            .map(|(i, (from, to, label))| {
                serde_json::from_value(
                    json!({"id":format!("e{i}"),"from":from,"to":to,"label":label}),
                )
                .unwrap()
            })
            .collect(),
    }
}
fn save(flow: crate::canvas::Flow) {
    crate::canvas::save_store(&crate::canvas::FlowsStore {
        flows: vec![flow],
        active_flow_id: None,
    })
    .unwrap();
}

struct Events {
    rx: tokio::sync::mpsc::UnboundedReceiver<(String, Value)>,
    seen: Arc<Mutex<Vec<(String, Value)>>>,
    ids: Vec<tauri::EventId>,
}
impl Events {
    fn listen(app: &tauri::App, prefix: &str, id: &str) -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut ids = Vec::new();
        for kind in [
            "step-start",
            "step-done",
            "plan-questions",
            "plan-approval",
            "user-confirmation",
            "flow-done",
            "done",
            "error",
            "delta",
            "tool-approval",
        ] {
            let (tx, seen, kind) = (tx.clone(), seen.clone(), kind.to_string());
            ids.push(app.listen(format!("{prefix}://{kind}/{id}"), move |event| {
                let value: Value = serde_json::from_str(event.payload()).unwrap();
                seen.lock().unwrap().push((kind.clone(), value.clone()));
                tx.send((kind.clone(), value)).unwrap();
            }));
        }
        let captured = seen.clone();
        ids.push(app.listen("flow-coverage-decision", move |event| {
            let value: Value = serde_json::from_str(event.payload()).unwrap();
            captured
                .lock()
                .unwrap()
                .push(("coverage".into(), value.clone()));
            tx.send(("coverage".into(), value)).unwrap();
        }));
        Self { rx, seen, ids }
    }
    fn close(self, app: &tauri::App) -> Vec<(String, Value)> {
        for id in self.ids {
            app.unlisten(id);
        }
        self.seen.lock().unwrap().clone()
    }
}
async fn respond(events: &mut Events, cancel_flow: Option<&str>) {
    while let Some((kind, event)) = events.rx.recv().await {
        if matches!(kind.as_str(), "done" | "flow-done" | "error") {
            return;
        }
        if event["resolved"] == true {
            continue;
        }
        let id = event["id"].as_str().unwrap_or_default().to_string();
        match kind.as_str() {
            "plan-questions" => {
                assert_eq!(event["node_id"], "plan");
                if let Some(flow) = cancel_flow {
                    if let Some(session) = flow.strip_prefix("chat:") {
                        crate::flow_runner::stop_chat(session.into()).await.unwrap();
                    } else {
                        crate::flow_runner::stop_flow(flow.into()).await.unwrap();
                    }
                } else {
                    crate::flow_runner::resolve_plan_questions(
                        id,
                        "Only change the local fixture.".into(),
                    )
                    .await
                    .unwrap();
                }
            }
            "plan-approval" => {
                assert_eq!(event["document"], DESIGN);
                crate::flow_runner::resolve_plan_approval(id, true, None)
                    .await
                    .unwrap();
            }
            "user-confirmation" => {
                assert_eq!(event["node_id"], "diagnose");
                crate::flow_runner::resolve_user_confirmation(id, true, None)
                    .await
                    .unwrap();
            }
            "tool-approval" => {
                crate::flow_runner::resolve_tool_approval(id, true)
                    .await
                    .unwrap();
            }
            "coverage" => {
                assert_eq!(event["kind"], "verification");
                assert!(event["measurement"].is_null());
                crate::flow_runner::coverage_gate::resolve_coverage_decision(
                    event["request_id"].as_str().unwrap().into(),
                    "accept".into(),
                    None,
                    None,
                )
                .await
                .unwrap();
            }
            _ => {}
        }
    }
    panic!("event channel closed without terminal event");
}
fn assert_order(events: &[(String, Value)], expected: &[&str]) {
    for kind in ["step-start", "step-done"] {
        let actual: Vec<_> = events
            .iter()
            .filter(|(k, _)| k == kind)
            .map(|(_, v)| v["node_id"].as_str().unwrap())
            .collect();
        assert_eq!(actual, expected, "{kind} node ordering");
    }
    assert_eq!(
        events
            .iter()
            .filter(|(k, _)| matches!(k.as_str(), "done" | "flow-done" | "error"))
            .count(),
        1
    );
}
fn questions() -> Reply {
    text(
        json!({"state":"probing","questions":[{"question":"Which fixture?","options":["Local"]}]})
            .to_string(),
    )
}

fn child() {
    let fixture = Fixture::start();
    let data = dirs::data_dir().unwrap().join("proverb");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("settings.json"),
        json!({"default_server":"pipeline-local","max_tool_calls_per_node":20}).to_string(),
    )
    .unwrap();
    std::fs::write(data.join("custom_servers.json"), json!([{"id":"pipeline-local","name":"Pipeline local fixture","url":fixture.url,"model":"pipeline-fixture"}]).to_string()).unwrap();
    let repo_path = std::path::Path::new(&std::env::var("HOME").unwrap()).join("fixture-repo");
    std::fs::create_dir_all(&repo_path).unwrap();
    let repo = git2::Repository::init(&repo_path).unwrap();
    std::fs::write(repo_path.join("fixture.js"), "module.exports = 1;\n").unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(std::path::Path::new("fixture.js")).unwrap();
    let tree_id = index.write_tree().unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(tree_id).unwrap();
    let signature = git2::Signature::now("Fixture", "fixture@example.invalid").unwrap();
    repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        "fixture baseline",
        &tree,
        &[],
    )
    .unwrap();
    let state = Arc::new(crate::session::SessionState::new().unwrap());
    crate::session::init_global_session_state(state.clone());
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default()
        .any_thread()
        .manage(state.clone())
        .build(context)
        .unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        for (measured, combined) in [(true, false), (false, false), (true, true)] {
            let flow_id = if combined {
                "pipeline-all-nodes"
            } else if measured {
                "pipeline-measured"
            } else {
                "pipeline-override"
            };
            let mut nodes = vec![
                node("start", "input", &[]),
                node("plan", "plan", &[]),
                node("diagnose", "diagnose", &["request_user_confirmation"]),
                node("work", "step", &["run_command"]),
                node("review", "review", &[]),
                node("test", "test", &["submit_coverage"]),
                node("finish", "output", &[]),
            ];
            let mut edges = vec![
                ("start", "plan", None), ("plan", "diagnose", None),
                ("diagnose", "work", None), ("work", "review", None),
                ("review", "test", None), ("test", "finish", None),
            ];
            if combined {
                nodes.extend([
                    node("choose", "decision", &[]), node("wrong", "step", &[]),
                    node("split", "step", &[]), node("left", "step", &[]),
                    node("right", "step", &[]),
                ]);
                edges.retain(|(from, _, _)| *from != "review");
                edges.extend([
                    ("review", "choose", None), ("choose", "wrong", Some("no")),
                    ("choose", "split", Some("yes")), ("wrong", "test", None),
                    ("split", "left", None), ("split", "right", None),
                    ("left", "test", None), ("right", "test", None),
                ]);
            }
            save(flow(flow_id, nodes, &edges));
            let command = format!(
                "printf 'module.exports = 2;\\n' > '{}'",
                repo_path.join("fixture.js").display()
            );
            let coverage = if measured {
                "printf 'TN:\\nSF:fixture.js\\nDA:1,1\\nend_of_record\\n' > coverage.lcov"
            } else {
                "true"
            };
            let mut replies = vec![
                questions(),
                text(json!({"state":"drafting","questions":[]}).to_string()),
                text(json!({"state":"awaiting_approval","document":DESIGN}).to_string()),
                tool(
                    "request_user_confirmation",
                    json!({"message":"Confirm local fixture?"}),
                ),
                text(DIAGNOSIS),
                tool("run_command", json!({"command":command})),
                text("Fixture changed."),
                text("PASS: fixture change reviewed."),
            ];
            if combined {
                replies.extend([
                    text("YES"), text("Prepare parallel verification"),
                    text("Shared verification brief"),
                    text("Parallel verification complete"), text("Parallel verification complete"),
                ]);
            }
            replies.extend([
                tool(
                    "submit_coverage",
                    json!({"command":coverage,"report_paths":["coverage.lcov"]}),
                ),
                text("Fixture pipeline complete."),
            ]);
            fixture.enqueue(replies);
            let session = crate::session::create_session(app.state(), flow_id.into())
                .await
                .unwrap();
            let mut events = Events::listen(&app, "chat", &session.id);
            let run = crate::flow_runner::run_flow_for_chat(
                app.handle().clone(),
                app.state(),
                session.id.clone(),
                "Fix the fixture".into(),
                Some("pipeline-local".into()),
                flow_id.into(),
                crate::flow_runner::ToolPermissionMode::AllowAll,
                Some(crate::session::SessionRepo {
                    name: "fixture".into(),
                    path: repo_path.to_string_lossy().into(),
                    branch: None,
                }),
            );
            let (result, ()) = tokio::time::timeout(Duration::from_secs(30), async {
                tokio::join!(run, respond(&mut events, None))
            })
            .await
            .expect("full pipeline did not terminate");
            assert_eq!(result.unwrap(), "Fixture pipeline complete.");
            let captured = events.close(&app);
            if combined {
                for kind in ["step-start", "step-done"] {
                    let actual: Vec<_> = captured.iter().filter(|(k, _)| k == kind)
                        .map(|(_, event)| event["node_id"].as_str().unwrap()).collect();
                    assert_eq!(&actual[..7], &["start", "plan", "diagnose", "work", "review", "choose", "split"]);
                    assert_eq!(actual.len(), 11);
                    assert!(actual[7..9].contains(&"left") && actual[7..9].contains(&"right"));
                    assert_eq!(&actual[9..], &["test", "finish"]);
                    assert!(!actual.contains(&"wrong"));
                }
                assert_eq!(captured.iter().filter(|(kind, _)| kind == "done").count(), 1);
            } else {
                assert_order(&captured, &["start", "plan", "diagnose", "work", "review", "test", "finish"]);
            }
            let test = &captured
                .iter()
                .find(|(k, v)| k == "step-done" && v["node_id"] == "test")
                .unwrap()
                .1["response"];
            assert!(
                test.as_str().unwrap().contains(if measured {
                    "MEASURED COVERAGE VERIFIED"
                } else {
                    "ACCEPTED UNVERIFIED EXCEPTION"
                }),
                "unexpected runtime audit (measured={measured}): {test}"
            );
            assert_eq!(
                captured.iter().filter(|(k, _)| k == "coverage").count(),
                usize::from(!measured)
            );
            assert_eq!(
                std::fs::read_to_string(repo_path.join("fixture.js")).unwrap(),
                "module.exports = 2;\n"
            );
            let messages = crate::session::get_session_messages(app.state(), session.id)
                .await
                .unwrap();
            assert_eq!(messages.len(), 2);
            assert_eq!(messages[0].role, "user");
            assert_eq!(messages[0].content, "Fix the fixture");
            assert_eq!(messages[1].role, "assistant");
            assert_eq!(messages[1].content, "Fixture pipeline complete.");
            let audit: Value = serde_json::from_str(
                test.as_str()
                    .unwrap()
                    .split_once("Runtime coverage audit: ")
                    .unwrap()
                    .1,
            )
            .unwrap();
            assert_eq!(audit["accepted_exception"], !measured);
            if measured {
                assert_eq!(audit["measurement"]["covered"], 1);
                assert_eq!(audit["measurement"]["total"], 1);
                assert_eq!(audit["measurement"]["percentage"], 100.0);
            } else {
                assert!(audit["measurement"].is_null());
            }
            fixture.exhausted();
        }
        save(flow(
            "decision",
            vec![
                node("start", "input", &[]),
                node("choose", "decision", &[]),
                node("wrong", "step", &[]),
                node("right", "step", &[]),
                node("finish", "output", &[]),
            ],
            &[
                ("start", "choose", None),
                ("choose", "wrong", Some("yes")),
                ("choose", "right", Some("no")),
                ("wrong", "finish", None),
                ("right", "finish", None),
            ],
        ));
        fixture.enqueue([
            text("NO"),
            text("Correct branch"),
            text("Decision complete"),
        ]);
        let mut events = Events::listen(&app, "flow", "decision");
        let run = crate::flow_runner::run_flow(
            app.handle().clone(),
            "decision".into(),
            Some("Choose no".into()),
            None,
        );
        let (result, ()) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(run, respond(&mut events, None))
        })
        .await
        .unwrap();
        assert_eq!(
            result
                .unwrap()
                .steps
                .iter()
                .map(|s| s.node_id.as_str())
                .collect::<Vec<_>>(),
            ["choose", "right", "finish"]
        );
        assert_order(&events.close(&app), &["start", "choose", "right", "finish"]);
        fixture.exhausted();
        save(flow(
            "nested",
            vec![
                node("start", "input", &[]),
                node("left", "step", &[]),
                node("right", "step", &[]),
                node("a", "step", &[]),
                node("b", "step", &[]),
                node("inner", "step", &[]),
                node("outer", "step", &[]),
                node("finish", "output", &[]),
            ],
            &[
                ("start", "left", None),
                ("start", "right", None),
                ("left", "a", None),
                ("left", "b", None),
                ("a", "inner", None),
                ("b", "inner", None),
                ("inner", "outer", None),
                ("right", "outer", None),
                ("outer", "finish", None),
            ],
        ));
        fixture.enqueue((0..9).map(|_| text("Nested fixture complete")));
        let mut events = Events::listen(&app, "flow", "nested");
        let run = crate::flow_runner::run_flow(app.handle().clone(), "nested".into(), None, None);
        let (result, ()) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(run, respond(&mut events, None))
        })
        .await
        .expect("nested split stuck");
        let result = result.unwrap();
        let captured = events.close(&app);
        for kind in ["step-start", "step-done"] {
            let ids: Vec<_> = captured
                .iter()
                .filter(|(k, _)| k == kind)
                .map(|(_, v)| v["node_id"].as_str().unwrap())
                .collect();
            assert_eq!(ids.len(), 8, "each nested node must execute exactly once");
            for id in [
                "start", "left", "right", "a", "b", "inner", "outer", "finish",
            ] {
                assert_eq!(
                    ids.iter().filter(|v| **v == id).count(),
                    1,
                    "{id} executed more than once"
                );
            }
            assert!(
                ids.iter().position(|v| *v == "inner").unwrap()
                    > ids.iter().position(|v| *v == "a").unwrap()
            );
            assert!(
                ids.iter().position(|v| *v == "inner").unwrap()
                    > ids.iter().position(|v| *v == "b").unwrap()
            );
            assert!(
                ids.iter().position(|v| *v == "outer").unwrap()
                    > ids.iter().position(|v| *v == "inner").unwrap()
            );
            assert!(
                ids.iter().position(|v| *v == "outer").unwrap()
                    > ids.iter().position(|v| *v == "right").unwrap()
            );
            assert_eq!(ids.last(), Some(&"finish"));
        }
        assert_eq!(result.final_response, "Nested fixture complete");
        fixture.exhausted();
        let session = crate::session::create_session(app.state(), "missing flow error".into())
            .await
            .unwrap();
        let mut events = Events::listen(&app, "chat", &session.id);
        let run = crate::flow_runner::run_flow_for_chat(
            app.handle().clone(),
            app.state(),
            session.id.clone(),
            "Persist even on error".into(),
            None,
            "missing-flow".into(),
            crate::flow_runner::ToolPermissionMode::AllowAll,
            None,
        );
        let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(run, respond(&mut events, None))
        })
        .await
        .expect("error path stuck");
        assert!(result.unwrap_err().contains("Flow not found"));
        let captured = events.close(&app);
        assert_eq!(captured.iter().filter(|(k, _)| k == "error").count(), 1);
        assert!(!captured.iter().any(|(k, _)| k == "done"));
        let messages = crate::session::get_session_messages(app.state(), session.id)
            .await
            .unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content, "Persist even on error");
        for chat in [false, true] {
            let id = if chat { "cancel-chat" } else { "cancel-canvas" };
            save(flow(
                id,
                vec![
                    node("start", "input", &[]),
                    node("plan", "plan", &[]),
                    node("finish", "output", &[]),
                ],
                &[("start", "plan", None), ("plan", "finish", None)],
            ));
            fixture.enqueue([questions()]);
            if chat {
                let session = crate::session::create_session(app.state(), id.into())
                    .await
                    .unwrap();
                let mut events = Events::listen(&app, "chat", &session.id);
                let run = crate::flow_runner::run_flow_for_chat(
                    app.handle().clone(),
                    app.state(),
                    session.id.clone(),
                    "Cancel at question".into(),
                    None,
                    id.into(),
                    crate::flow_runner::ToolPermissionMode::AllowAll,
                    None,
                );
                let cancel_target = format!("chat:{}", session.id);
                let (result, ()) = tokio::time::timeout(Duration::from_secs(15), async {
                    tokio::join!(run, respond(&mut events, Some(&cancel_target)))
                })
                .await
                .expect("chat cancellation stuck");
                assert_eq!(result.unwrap(), "*Stopped by user.*");
                let events = events.close(&app);
                assert!(events
                    .iter()
                    .any(|(k, v)| k == "done" && v["stopped"] == true));
                assert!(!events
                    .iter()
                    .any(|(k, v)| k == "step-start" && v["node_id"] == "finish"));
                assert_eq!(events.iter().filter(|(k, _)| k == "done").count(), 1);
                assert!(!events.iter().any(|(k, _)| k == "error"));
                let messages = crate::session::get_session_messages(app.state(), session.id)
                    .await
                    .unwrap();
                assert_eq!(messages.len(), 2);
                assert_eq!(messages[0].content, "Cancel at question");
                assert_eq!(messages[1].content, "*Stopped by user.*");
            } else {
                let mut events = Events::listen(&app, "flow", id);
                let run = crate::flow_runner::run_flow(app.handle().clone(), id.into(), None, None);
                let (result, ()) = tokio::time::timeout(Duration::from_secs(15), async {
                    tokio::join!(run, respond(&mut events, Some(id)))
                })
                .await
                .expect("canvas cancellation stuck");
                assert!(result.unwrap_err().contains("Stopped"));
                let events = events.close(&app);
                assert_eq!(events.iter().filter(|(k, _)| k == "error").count(), 1);
                let pending = events
                    .iter()
                    .find(|(k, _)| k == "plan-questions")
                    .unwrap()
                    .1["id"]
                    .as_str()
                    .unwrap();
                assert!(
                    crate::flow_runner::resolve_plan_questions(pending.into(), "late".into())
                        .await
                        .is_err()
                );
            }
            fixture.exhausted();
        }
        assert!(!fixture.requests.lock().unwrap().is_empty());
    });
}
