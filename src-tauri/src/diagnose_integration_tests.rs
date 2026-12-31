//! Native Linux smoke test, deliberately excluded from the regular parallel suite.
//! Run from the repository root:
//! xvfb-run -a cargo test --manifest-path src-tauri/Cargo.toml --lib diagnose_integration_tests::native_diagnose_confirmation_and_streaming -- --ignored --exact --nocapture
//! The test re-executes itself with private XDG directories and no session bus.

use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::Listener;

const TEST_NAME: &str = "diagnose_integration_tests::native_diagnose_confirmation_and_streaming";
const CHILD: &str = "PROVERB_NATIVE_DIAGNOSE_CHILD";
const DOCUMENT: &str = "REPRODUCED\n## Reported\nFixture mismatch\n## Observed\nFixture mismatch observed\n## Evidence\nLocal deterministic fixture\n## Root cause\nFixture value\n## Proposed fix\nCorrect fixture value";

struct FixtureDirectory(PathBuf);
impl Drop for FixtureDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires native GTK display; run alone via xvfb-run (see module docs)"]
fn native_diagnose_confirmation_and_streaming() {
    if std::env::var_os(CHILD).is_some() {
        native_child();
        return;
    }
    let root = FixtureDirectory(
        std::env::current_dir()
            .unwrap()
            .join(format!(".diagnose-native-{}", uuid::Uuid::new_v4())),
    );
    for name in ["data", "config", "cache", "runtime", "home"] {
        std::fs::create_dir_all(root.0.join(name)).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            root.0.join("runtime"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            TEST_NAME,
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .env("XDG_DATA_HOME", root.0.join("data"))
        .env("XDG_CONFIG_HOME", root.0.join("config"))
        .env("XDG_CACHE_HOME", root.0.join("cache"))
        .env("XDG_RUNTIME_DIR", root.0.join("runtime"))
        .env("HOME", root.0.join("home"))
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}/no-session-bus", root.0.display()),
        )
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "native Diagnose child failed: {status}");
            break;
        }
        if Instant::now() > deadline {
            child.kill().unwrap();
            let _ = child.wait();
            panic!("native Diagnose child exceeded 90 seconds");
        }
        thread::sleep(Duration::from_millis(50));
    }
}

struct ModelFixture {
    url: String,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<Value>>>,
    worker: Option<thread::JoinHandle<()>>,
}
impl ModelFixture {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (done, recorded) = (stop.clone(), requests.clone());
        let worker = thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        socket
                            .set_read_timeout(Some(Duration::from_secs(5)))
                            .unwrap();
                        socket
                            .set_write_timeout(Some(Duration::from_secs(5)))
                            .unwrap();
                        let body = read_request(&mut socket);
                        assert_eq!(body["model"], "native-fixture-model");
                        assert_eq!(body["stream"], true);
                        assert_eq!(body["stream_options"]["include_usage"], true);
                        assert!(body["tools"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|tool| tool["function"]["name"] == "request_user_confirmation"));
                        let has_verdict = body["messages"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|message| message["role"] == "tool");
                        recorded.lock().unwrap().push(body);
                        let deltas = if has_verdict {
                            vec![
                                json!({"content": "REPRO"}),
                                json!({"content": &DOCUMENT[5..]}),
                            ]
                        } else {
                            // Split function arguments across SSE frames to exercise accumulation.
                            vec![
                                json!({"tool_calls": [{"index": 0, "id": "fixture-confirm", "type": "function", "function": {"name": "request_user_confirmation", "arguments": "{\"message\":"}}]}),
                                json!({"tool_calls": [{"index": 0, "function": {"arguments": "\"Confirm fixture reproduction?\"}"}}]}),
                            ]
                        };
                        let mut sse = String::new();
                        for delta in deltas {
                            sse.push_str(&format!(
                                "data: {}\n\n",
                                json!({"choices": [{"delta": delta}]})
                            ));
                        }
                        sse.push_str("data: {\"choices\":[],\"usage\":{\"completion_tokens\":7}}\n\ndata: [DONE]\n\n");
                        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", sse.len(), sse);
                        // Cancellation may close the peer before a response is read.
                        let _ = socket.write_all(response.as_bytes());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("fixture accept: {error}"),
                }
            }
        });
        Self {
            url,
            stop,
            requests,
            worker: Some(worker),
        }
    }
}
impl Drop for ModelFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            if let Err(error) = worker.join() {
                if !thread::panicking() {
                    std::panic::resume_unwind(error);
                }
            }
        }
    }
}

fn read_request(socket: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    let (header_end, content_length) = loop {
        let mut chunk = [0; 4096];
        let count = socket.read(&mut chunk).unwrap();
        assert_ne!(count, 0, "incomplete HTTP request");
        bytes.extend_from_slice(&chunk[..count]);
        assert!(bytes.len() < 1_000_000, "oversized fixture request");
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&bytes[..end]);
            assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1"));
            assert!(!headers.to_ascii_lowercase().contains("authorization:"));
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .expect("request content length");
            break (end + 4, length);
        }
    };
    while bytes.len() < header_end + content_length {
        let mut chunk = [0; 4096];
        let count = socket.read(&mut chunk).unwrap();
        assert_ne!(count, 0, "incomplete HTTP body");
        bytes.extend_from_slice(&chunk[..count]);
    }
    serde_json::from_slice(&bytes[header_end..header_end + content_length]).unwrap()
}

fn native_child() {
    let fixture = ModelFixture::start();
    let data = dirs::data_dir().unwrap().join("proverb");
    std::fs::create_dir_all(&data).unwrap();
    let server = format!("native-fixture-{}", uuid::Uuid::new_v4());
    std::fs::write(
        data.join("settings.json"),
        json!({"default_server": server, "max_tool_calls_per_node": 1}).to_string(),
    )
    .unwrap();
    std::fs::write(data.join("custom_servers.json"), json!([{
        "id": server, "name": "Native fixture only", "url": fixture.url, "model": "native-fixture-model"
    }]).to_string()).unwrap();

    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default()
        .any_thread()
        .build(context)
        .expect("native Tauri application");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        for verdict in ["accept", "reject", "quality_accept", "cancel"] {
            let flow = format!("native-diagnose-{verdict}");
            let node: crate::canvas::CanvasNode = serde_json::from_value(json!({
                "id": "diagnose", "type": "diagnose", "label": "Native fixture Diagnose", "x": 0, "y": 0,
                "tools": ["request_user_confirmation"]
            })).unwrap();
            let cancel = AtomicBool::new(false);
            let (sender, mut events) = tokio::sync::mpsc::unbounded_channel::<Value>();
            let event_id = app.listen(format!("flow://user-confirmation/{flow}"), move |event| {
                sender.send(serde_json::from_str(event.payload()).unwrap()).unwrap();
            });
            let (quality_sender, mut quality_events) = tokio::sync::mpsc::unbounded_channel::<Value>();
            let quality_id = app.listen("flow-coverage-decision", move |event| {
                quality_sender.send(serde_json::from_str(event.payload()).unwrap()).unwrap();
            });
            let chunks = Arc::new(Mutex::new(String::new()));
            let captured = chunks.clone();
            let delta_id = app.listen(format!("flow://delta/{flow}"), move |event| {
                let value: Value = serde_json::from_str(event.payload()).unwrap();
                captured.lock().unwrap().push_str(value["content"].as_str().unwrap());
            });
            let execution = crate::flow_runner::run_native_diagnose_test(app.handle(), &flow, &node, &server, &cancel);
            let respond = async {
                let event = events.recv().await.expect("confirmation event");
                assert_eq!(event["node_id"], "diagnose");
                assert_eq!(event["message"], "Confirm fixture reproduction?");
                assert!(event.get("resolved").is_none());
                let id = event["id"].as_str().unwrap().to_string();
                if verdict == "cancel" {
                    cancel.store(true, Ordering::Relaxed);
                } else {
                    crate::flow_runner::resolve_user_confirmation(id.clone(), verdict == "accept", Some("fixture correction".into())).await.unwrap();
                }
                let resolved = events.recv().await.expect("resolved confirmation event");
                assert_eq!(resolved["resolved"], true);
                assert_eq!(resolved["approved"], verdict == "accept");
                assert!(crate::flow_runner::resolve_user_confirmation(id, true, None).await.is_err(), "resolved prompt must be removed");
                if matches!(verdict, "reject" | "quality_accept") {
                    let quality = quality_events.recv().await.expect("unconfirmed diagnosis quality decision");
                    assert_eq!(quality["flow_id"], flow);
                    assert_eq!(quality["node_id"], "diagnose");
                    assert_eq!(quality["kind"], "verification");
                    assert!(quality["reason"].as_str().unwrap().contains("without user confirmation"));
                    crate::flow_runner::coverage_gate::resolve_coverage_decision(
                        quality["request_id"].as_str().unwrap().into(),
                        if verdict == "quality_accept" { "accept" } else { "stop" }.into(), None, None,
                    ).await.unwrap();
                }
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(15), async { tokio::join!(execution, respond) })
                .await.unwrap_or_else(|error| panic!("Diagnose/event timeout in {verdict}: {error}"));
            app.unlisten(event_id);
            app.unlisten(delta_id);
            app.unlisten(quality_id);
            match verdict {
                "accept" => {
                    assert_eq!(result.unwrap(), DOCUMENT);
                    assert_eq!(*chunks.lock().unwrap(), DOCUMENT);
                }
                "reject" => assert!(result.unwrap_err().contains("without user confirmation")),
                "quality_accept" => {
                    let response = result.unwrap();
                    assert!(response.starts_with("ACCEPTED UNVERIFIED USER EXCEPTION"));
                    assert!(!response.starts_with("REPRODUCED"));
                    assert!(response.contains("NOT confirmed evidence"));
                    assert!(response.contains("NOT a reproduced diagnosis"));
                    assert!(response.contains("without user confirmation"));
                    assert!(chunks.lock().unwrap().is_empty());
                }
                _ => assert_eq!(result.unwrap_err(), "Stopped by user"),
            }
        }
    });
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        5,
        "accept has two model rounds; reject/quality_accept/cancel stop after one"
    );
    let tool_result = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool")
        .unwrap();
    assert!(tool_result["content"]
        .as_str()
        .unwrap()
        .contains("CONFIRMED"));
}
