//! Runtime-owned Test evidence and user decisions; model prose is never evidence.
use crate::canvas::CanvasNode;
use crate::coverage::{self, CoverageBaseline, CoverageMeasurement};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::Emitter;

const IMPROVEMENT_ATTEMPTS: usize = 3;
const COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

#[derive(Clone, Debug, PartialEq)]
enum Choice {
    Accept,
    Lower(f64),
    Retry(usize),
    Stop,
}
struct Waiter {
    choice: Mutex<Option<Choice>>,
    notify: tokio::sync::Notify,
}
static WAITERS: Mutex<Option<HashMap<String, Arc<Waiter>>>> = Mutex::new(None);

struct Pending {
    id: String,
    app: tauri::AppHandle,
    flow_id: String,
    session_id: Option<String>,
    node_id: String,
}
impl Drop for Pending {
    fn drop(&mut self) {
        if let Ok(mut waiters) = WAITERS.lock() {
            if let Some(waiters) = waiters.as_mut() {
                waiters.remove(&self.id);
            }
        }
        let _ = self.app.emit("flow-coverage-decision-resolved", serde_json::json!({"request_id":self.id, "flow_id":self.flow_id, "session_id":self.session_id, "node_id":self.node_id}));
    }
}

fn parse_choice(
    choice: &str,
    threshold: Option<f64>,
    extra_attempts: Option<usize>,
) -> Result<Choice, String> {
    match choice {
        "accept" => Ok(Choice::Accept),
        "stop" => Ok(Choice::Stop),
        "lower_threshold" => threshold
            .filter(|n| n.is_finite() && (0.0..=100.0).contains(n))
            .map(Choice::Lower)
            .ok_or_else(|| "Threshold must be between 0 and 100".into()),
        "retry" => extra_attempts
            .filter(|n| (1..=IMPROVEMENT_ATTEMPTS).contains(n))
            .map(Choice::Retry)
            .ok_or_else(|| "Grant between 1 and 3 additional attempts".into()),
        _ => Err("Unknown coverage decision".into()),
    }
}

#[tauri::command]
pub async fn resolve_coverage_decision(
    request_id: String,
    choice: String,
    threshold: Option<f64>,
    extra_attempts: Option<usize>,
) -> Result<(), String> {
    let choice = parse_choice(&choice, threshold, extra_attempts)?;
    let waiters = WAITERS
        .lock()
        .map_err(|_| "Coverage decision lock poisoned")?;
    let waiter = waiters
        .as_ref()
        .and_then(|m| m.get(&request_id))
        .ok_or("Coverage decision is no longer pending")?;
    let mut current = waiter
        .choice
        .lock()
        .map_err(|_| "Coverage decision lock poisoned")?;
    if current.is_some() {
        return Err("Coverage decision already resolved".into());
    }
    *current = Some(choice);
    waiter.notify.notify_one();
    Ok(())
}

#[derive(Debug, Serialize)]
pub(super) struct CoverageAudit {
    pub original_threshold: f64,
    pub threshold: f64,
    pub attempts: usize,
    pub threshold_met: bool,
    pub original_threshold_met: bool,
    pub accepted_exception: bool,
    pub decisions: Vec<String>,
    pub measurement: Option<CoverageMeasurement>,
}

pub(super) struct TestCoverage {
    original_threshold: f64,
    threshold: f64,
    attempts: usize,
    allowed: usize,
    measurement: Option<CoverageMeasurement>,
    decisions: Vec<String>,
    last_verification_error: Option<String>,
}

pub(super) enum Outcome {
    Approved(String),
    Improve(String),
    Blocked(String),
}

impl TestCoverage {
    pub fn new(threshold: u32) -> Self {
        Self {
            original_threshold: threshold as f64,
            threshold: threshold as f64,
            attempts: 0,
            allowed: 1 + IMPROVEMENT_ATTEMPTS,
            measurement: None,
            decisions: Vec::new(),
            last_verification_error: None,
        }
    }

    fn met(&self) -> bool {
        self.measurement
            .as_ref()
            .is_some_and(|m| m.percentage.is_none_or(|p| p >= self.threshold))
    }

    fn approve(&self, exception: bool) -> String {
        let exception = exception || self.threshold != self.original_threshold;
        let audit = CoverageAudit {
            original_threshold: self.original_threshold,
            threshold: self.threshold,
            attempts: self.attempts,
            threshold_met: self
                .measurement
                .as_ref()
                .and_then(|m| m.percentage)
                .is_some_and(|p| p >= self.threshold),
            original_threshold_met: self
                .measurement
                .as_ref()
                .and_then(|m| m.percentage)
                .is_some_and(|p| p >= self.original_threshold),
            accepted_exception: exception,
            decisions: self.decisions.clone(),
            measurement: self.measurement.clone(),
        };
        let status = if exception && self.measurement.is_none() {
            "ACCEPTED UNVERIFIED EXCEPTION: coverage unavailable; original requirement remains unverified"
        } else if exception {
            "ACCEPTED COVERAGE EXCEPTION (original requirement remains unmet)"
        } else if audit
            .measurement
            .as_ref()
            .is_some_and(|m| m.percentage.is_none())
        {
            "COVERAGE N/A: no executable changed lines"
        } else {
            "MEASURED COVERAGE VERIFIED"
        };
        format!(
            "{status}\nRuntime coverage audit: {}",
            serde_json::to_string(&audit).unwrap()
        )
    }

    pub async fn submit(
        &mut self,
        baseline: &CoverageBaseline,
        command: &str,
        reports: &[PathBuf],
        cancel: &AtomicBool,
    ) -> Outcome {
        // A failed/latest run invalidates earlier successful evidence.
        self.measurement = None;
        self.last_verification_error = None;
        self.attempts += 1;
        match execute_coverage(baseline, command, reports, cancel).await {
            Ok(measurement) => self.measurement = Some(measurement),
            Err(RunError::Verification(error)) => {
                self.last_verification_error = Some(error.clone());
                return Outcome::Improve(format!("BLOCKED: Coverage unavailable: {error}"));
            }
            Err(RunError::Execution(error)) => {
                return Outcome::Blocked(format!("BLOCKED: Coverage command failed: {error}"))
            }
        }
        if self.met() {
            Outcome::Approved(self.approve(false))
        } else {
            Outcome::Improve(self.improvement_notice())
        }
    }

    fn improvement_notice(&self) -> String {
        format!("Independent coverage is below the threshold. Original threshold: {}%; current threshold: {}%; {} automatic improvement attempts remain. Do not claim success. Add focused tests, then call submit_coverage again. Measured evidence: {}",
            self.original_threshold, self.threshold, self.allowed.saturating_sub(self.attempts),
            serde_json::to_string(&self.measurement).unwrap())
    }

    pub fn exhausted(&self) -> bool {
        self.attempts >= self.allowed || self.measurement.is_none()
    }

    fn apply(&mut self, choice: Choice) -> Result<Outcome, String> {
        if self.measurement.is_none()
            && !matches!(choice, Choice::Accept | Choice::Stop | Choice::Retry(_))
        {
            return Err("Cannot lower threshold without a verified metric".into());
        }
        match choice {
            Choice::Accept => {
                self.decisions.push(if self.measurement.is_some() { "User explicitly accepted measured coverage and continued with an exception to the original threshold" } else { "User explicitly accepted unavailable verification and continued UNVERIFIED; no measured metric exists" }.into());
                Ok(Outcome::Approved(self.approve(true)))
            }
            Choice::Lower(threshold) => {
                if threshold >= self.threshold {
                    return Err("The new threshold must be lower than the current threshold".into());
                }
                self.decisions.push(format!("User lowered threshold from {}% to {threshold}%; original threshold {}% retained", self.threshold, self.original_threshold));
                self.threshold = threshold;
                if self.met() {
                    Ok(Outcome::Approved(self.approve(false)))
                } else {
                    Ok(Outcome::Improve("The lowered threshold is still unmet; choose a lower threshold, accept measured coverage, or explicitly grant more attempts.".into()))
                }
            }
            Choice::Retry(count) => {
                self.allowed = self.attempts + count;
                self.decisions.push(format!(
                    "User explicitly granted {count} additional improvement attempts"
                ));
                Ok(Outcome::Improve(self.improvement_notice()))
            }
            Choice::Stop => Ok(Outcome::Blocked(
                "BLOCKED: User stopped with measured coverage below the requirement.".into(),
            )),
        }
    }

    pub async fn pause(
        &mut self,
        app: &tauri::AppHandle,
        flow_id: &str,
        session_id: Option<&str>,
        node: &CanvasNode,
        cancel: &AtomicBool,
    ) -> Result<Outcome, String> {
        loop {
            let request_id = uuid::Uuid::new_v4().to_string();
            let waiter = Arc::new(Waiter {
                choice: Mutex::new(None),
                notify: tokio::sync::Notify::new(),
            });
            WAITERS
                .lock()
                .map_err(|_| "Coverage decision lock poisoned")?
                .get_or_insert_with(HashMap::new)
                .insert(request_id.clone(), waiter.clone());
            let _pending = Pending {
                id: request_id.clone(),
                app: app.clone(),
                flow_id: flow_id.into(),
                session_id: session_id.map(str::to_string),
                node_id: node.id.clone(),
            };
            app.emit("flow-coverage-decision", serde_json::json!({
                "request_id": request_id, "flow_id": flow_id, "session_id": session_id,
                "node_id": node.id, "node_label": node.label, "original_threshold": self.original_threshold,
                "threshold": self.measurement.as_ref().map(|_| self.threshold), "attempts": self.attempts, "measurement": self.measurement, "kind": if self.measurement.is_some() { "coverage" } else { "verification" },
                "reason": self.last_verification_error.as_deref().unwrap_or(if self.measurement.is_none() { "No successful runtime coverage submission exists. Continuing is explicitly UNVERIFIED; no metric can be accepted or invented." } else { "Measured delta coverage is below the requirement. Automatic improvement is paused; only the user can accept an exception, lower the threshold, or grant more attempts." })
            })).map_err(|e| e.to_string())?;
            tokio::select! {
                _ = waiter.notify.notified() => {},
                _ = super::cancelled(cancel) => return Err("Stopped by user".into()),
            }
            if cancel.load(Ordering::Relaxed) {
                return Err("Stopped by user".into());
            }
            let choice = waiter
                .choice
                .lock()
                .unwrap()
                .take()
                .ok_or("Coverage decision missing")?;
            let outcome = self.apply(choice);
            let _ = app.emit("flow-coverage-decision-resolved", serde_json::json!({"request_id": request_id, "resolved": true, "flow_id": flow_id, "session_id": session_id, "node_id": node.id}));
            match outcome {
                Ok(Outcome::Improve(_)) if self.attempts >= self.allowed => continue,
                Err(_) => continue,
                Ok(outcome) => return Ok(outcome),
            }
        }
    }
}

fn report_paths(root: &Path, reports: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    if reports.is_empty() {
        return Err("At least one LCOV or Cobertura report is required".into());
    }
    reports
        .iter()
        .map(|path| {
            let extension = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !matches!(extension.as_str(), "info" | "lcov" | "xml" | "cobertura") {
                return Err("Report path must use an LCOV or XML report extension".into());
            }
            let path = if path.is_absolute() {
                path.clone()
            } else {
                root.join(path)
            };
            let raw_parent = path.parent().ok_or("Report path has no parent")?;
            let mut ancestor = raw_parent;
            let mut missing = Vec::new();
            while !ancestor.exists() {
                missing.push(
                    ancestor
                        .file_name()
                        .ok_or("Invalid report directory")?
                        .to_os_string(),
                );
                ancestor = ancestor
                    .parent()
                    .ok_or("Report directory has no repository ancestor")?;
            }
            let mut parent = ancestor
                .canonicalize()
                .map_err(|e| format!("Cannot inspect report directory: {e}"))?;
            if !parent.starts_with(root) {
                return Err("Coverage report directory escapes the bound repository".into());
            }
            for component in missing.into_iter().rev() {
                parent.push(component);
                std::fs::create_dir(&parent)
                    .map_err(|e| format!("Cannot create coverage report directory: {e}"))?;
            }
            if !parent.starts_with(root) {
                return Err("Coverage reports must be inside the bound repository".into());
            }
            if let Ok(metadata) = std::fs::symlink_metadata(&path) {
                if !metadata.is_file() || metadata.file_type().is_symlink() {
                    return Err("Report must be a regular file, not a symlink".into());
                }
            }
            Ok(parent.join(path.file_name().ok_or("Report path has no filename")?))
        })
        .collect()
}

#[derive(Debug)]
enum RunError {
    Execution(String),
    Verification(String),
}
impl From<String> for RunError {
    fn from(error: String) -> Self {
        Self::Execution(error)
    }
}
impl From<&str> for RunError {
    fn from(error: &str) -> Self {
        Self::Execution(error.into())
    }
}

#[cfg(unix)]
struct CoverageProcessGroup(u32);
#[cfg(unix)]
impl Drop for CoverageProcessGroup {
    fn drop(&mut self) {
        // Also runs if a failed parallel sibling drops this coverage future.
        unsafe { libc::kill(-(self.0 as libc::pid_t), libc::SIGKILL); }
    }
}

struct RunLogs(PathBuf);
impl Drop for RunLogs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn log_tail(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return "(unavailable)".into();
    };
    let length = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(length.saturating_sub(4096)));
    let mut bytes = Vec::new();
    let _ = file.take(4096).read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

async fn execute_coverage(
    baseline: &CoverageBaseline,
    command: &str,
    reports: &[PathBuf],
    cancel: &AtomicBool,
) -> Result<CoverageMeasurement, RunError> {
    if command.trim().is_empty() {
        return Err("A coverage run command is required".into());
    }
    super::ensure_running(cancel)?;
    let root = baseline.repo_root();
    let reports = report_paths(root, reports)?;
    {
        let repository = git2::Repository::open(root)
            .map_err(|e| format!("Cannot inspect report ownership: {e}"))?;
        let index = repository
            .index()
            .map_err(|e| format!("Cannot inspect tracked report paths: {e}"))?;
        let tree = repository
            .head()
            .and_then(|head| head.peel_to_tree())
            .map_err(|e| format!("Cannot inspect committed report paths: {e}"))?;
        for path in &reports {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| "Report path escapes repository")?;
            if index.get_path(relative, 0).is_some() || tree.get_path(relative).is_ok() {
                return Err(RunError::Execution(format!("Refusing to remove tracked coverage report {}. Configure a generated, untracked output path.", relative.display())));
            }
        }
    }
    for path in &reports {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(RunError::Execution(format!(
                    "Cannot invalidate old report: {e}"
                )))
            }
        }
    }
    let run = coverage::capture_run(baseline)?;
    #[cfg(windows)]
    let mut process = {
        let mut p = tokio::process::Command::new("cmd");
        p.args(["/C", command]);
        p
    };
    #[cfg(not(windows))]
    let mut process = {
        let mut p = tokio::process::Command::new("sh");
        p.args(["-c", command]);
        p
    };
    let log_directory = root.join(format!(".proverb-coverage-run-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&log_directory)
        .map_err(|e| format!("Cannot create coverage run log: {e}"))?;
    let _logs = RunLogs(log_directory.clone());
    let stdout_path = log_directory.join("stdout");
    let stderr_path = log_directory.join("stderr");
    // The shell can spawn test runners; stopping just the shell leaves them running.
    #[cfg(unix)]
    process.process_group(0);
    process
        .current_dir(root)
        .kill_on_drop(true)
        .stdout(std::fs::File::create(&stdout_path).map_err(|e| e.to_string())?)
        .stderr(std::fs::File::create(&stderr_path).map_err(|e| e.to_string())?);
    let mut child = process
        .spawn()
        .map_err(|e| format!("Cannot start coverage command: {e}"))?;
    #[cfg(unix)]
    let _group = CoverageProcessGroup(child.id().ok_or("Coverage command has no process ID")?);
    let status = tokio::select! {
        status = child.wait() => status.map_err(|e| e.to_string())?,
        _ = tokio::time::sleep(COMMAND_TIMEOUT) => { let _ = child.kill().await; return Err("Coverage command timed out after 600 seconds".into()); },
        _ = super::cancelled(cancel) => { let _ = child.kill().await; return Err("Stopped by user".into()); },
    };
    if !status.success() {
        return Err(RunError::Execution(format!(
            "Coverage command failed with {status}; no metric accepted.\nstdout (tail): {}\nstderr (tail): {}", log_tail(&stdout_path), log_tail(&stderr_path)
        )));
    }
    let reports = report_paths(root, &reports)?;
    coverage::measure(baseline, &run, &reports).map_err(RunError::Verification)
}

static EXCEPTIONS: Mutex<Option<HashMap<String, (String, String)>>> = Mutex::new(None);
pub(super) struct ExceptionScope(pub String);
impl Drop for ExceptionScope {
    fn drop(&mut self) {
        if let Ok(mut map) = EXCEPTIONS.lock() {
            if let Some(map) = map.as_mut() {
                map.retain(|_, (_, flow)| flow != &self.0);
            }
        }
    }
}
pub(super) fn accepted_quality(node: &CanvasNode, reason: &str, flow_id: &str) -> String {
    let token = uuid::Uuid::new_v4().to_string();
    EXCEPTIONS
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(token.clone(), (node.id.clone(), flow_id.to_string()));
    format!("ACCEPTED UNVERIFIED USER EXCEPTION [{token}]\nUser explicitly accepted the unmet {} verification requirement. This is NOT confirmed evidence, NOT a passing verdict, and NOT a reproduced diagnosis. Original result: {reason}", node.node_type)
}
pub(super) fn public_audit(response: &str) -> String {
    if response.starts_with("ACCEPTED UNVERIFIED USER EXCEPTION [") {
        format!(
            "ACCEPTED UNVERIFIED USER EXCEPTION\n{}",
            response
                .split_once('\n')
                .map(|(_, audit)| audit)
                .unwrap_or_default()
        )
    } else {
        response.to_string()
    }
}

pub(super) fn consume_exception(node: &CanvasNode, response: &str) -> bool {
    let Some(token) = response
        .strip_prefix("ACCEPTED UNVERIFIED USER EXCEPTION [")
        .and_then(|s| s.split(']').next())
    else {
        return false;
    };
    let mut map = EXCEPTIONS.lock().unwrap();
    if map
        .as_ref()
        .and_then(|m| m.get(token))
        .is_some_and(|(id, _)| id == &node.id)
    {
        map.as_mut().unwrap().remove(token);
        true
    } else {
        false
    }
}

/// Only call for a known quality/verification outcome, never an execution
/// error, tool denial, or cancellation. Acceptance is an exception, not proof.
#[derive(Debug, PartialEq)]
pub(crate) enum QualityDecision {
    AcceptUnverified,
    Retry(usize),
    Stop,
}

pub(crate) async fn pause_quality(
    app: &tauri::AppHandle,
    flow_id: &str,
    session_id: Option<&str>,
    node: &CanvasNode,
    reason: &str,
    cancel: &AtomicBool,
) -> Result<QualityDecision, String> {
    let request_id = uuid::Uuid::new_v4().to_string();
    let waiter = Arc::new(Waiter {
        choice: Mutex::new(None),
        notify: tokio::sync::Notify::new(),
    });
    WAITERS
        .lock()
        .map_err(|_| "Quality decision lock poisoned")?
        .get_or_insert_with(HashMap::new)
        .insert(request_id.clone(), waiter.clone());
    let _pending = Pending {
        id: request_id.clone(),
        app: app.clone(),
        flow_id: flow_id.into(),
        session_id: session_id.map(str::to_string),
        node_id: node.id.clone(),
    };
    app.emit(
        "flow-coverage-decision",
        serde_json::json!({
            "request_id":request_id, "flow_id":flow_id, "session_id":session_id,
            "node_id":node.id, "node_label":node.label, "kind":"verification",
            "measurement":null, "threshold":null, "original_threshold":null, "attempts":0,
            "reason":reason
        }),
    )
    .map_err(|e| e.to_string())?;
    tokio::select! {
        _ = waiter.notify.notified() => {},
        _ = super::cancelled(cancel) => return Err("Stopped by user".into()),
    }
    super::ensure_running(cancel)?;
    let choice = waiter.choice.lock().unwrap().take();
    match choice {
        Some(Choice::Accept) => Ok(QualityDecision::AcceptUnverified),
        Some(Choice::Retry(count)) => Ok(QualityDecision::Retry(count)),
        _ => Ok(QualityDecision::Stop),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn measured() -> TestCoverage {
        let mut gate = TestCoverage::new(90);
        gate.attempts = 4;
        gate.measurement = Some(
            serde_json::from_value(serde_json::json!({
                "baseline_commit":"abc", "covered":1, "total":2, "changed_lines":2,
                "percentage":50.0, "uncovered":[{"path":"src/main.rs","lines":[2]}]
            }))
            .unwrap(),
        );
        gate
    }
    #[test]
    fn accept_retains_measured_failure_and_original_requirement() {
        let mut gate = measured();
        let Outcome::Approved(response) = gate.apply(Choice::Accept).unwrap() else {
            panic!()
        };
        assert!(response.contains("\"threshold_met\":false"));
        assert!(response.contains("\"accepted_exception\":true"));
        assert!(response.contains("\"original_threshold\":90.0"));
        assert!(response.contains("\"percentage\":50.0"));
    }
    #[test]
    fn retry_is_bounded_and_requires_explicit_grant() {
        let mut gate = measured();
        assert!(gate.exhausted());
        assert!(matches!(
            gate.apply(Choice::Retry(2)).unwrap(),
            Outcome::Improve(_)
        ));
        assert!(!gate.exhausted());
        gate.attempts += 2;
        assert!(gate.exhausted());
        assert!(parse_choice("retry", None, Some(4)).is_err());
        assert!(parse_choice("retry", None, Some(0)).is_err());
    }
    #[test]
    fn threshold_lowering_keeps_original_and_does_not_fabricate_coverage() {
        let mut gate = measured();
        assert!(matches!(
            gate.apply(Choice::Lower(40.0)).unwrap(),
            Outcome::Approved(_)
        ));
        assert_eq!(gate.original_threshold, 90.0);
        assert_eq!(gate.measurement.as_ref().unwrap().percentage, Some(50.0));
        assert!(parse_choice("lower_threshold", Some(f64::NAN), None).is_err());
        assert!(parse_choice("lower_threshold", Some(101.0), None).is_err());
    }
    #[test]
    fn missing_measurement_only_accepts_explicit_unverified_exception() {
        let mut gate = TestCoverage::new(80);
        let Outcome::Approved(response) = gate.apply(Choice::Accept).unwrap() else {
            panic!()
        };
        assert!(response.contains("ACCEPTED UNVERIFIED"));
        assert!(response.contains("\"measurement\":null"));
        assert!(response.contains("\"threshold_met\":false"));
        assert!(gate.apply(Choice::Lower(20.0)).is_err());
    }
    struct Repo(std::path::PathBuf);
    impl Repo {
        fn new() -> Self {
            let path = std::env::current_dir()
                .unwrap()
                .join(format!(".coverage-runtime-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            let repo = git2::Repository::init(&path).unwrap();
            std::fs::write(path.join("main.rs"), "fn old() {}\n").unwrap();
            let mut index = repo.index().unwrap();
            index.add_path(Path::new("main.rs")).unwrap();
            index.write().unwrap();
            let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
            let signature = git2::Signature::now("Runtime Test", "test@example.invalid").unwrap();
            repo.commit(Some("HEAD"), &signature, &signature, "initial", &tree, &[])
                .unwrap();
            Self(path)
        }
    }
    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runtime_executes_command_and_rejects_failed_or_reused_report() {
        let repo = Repo::new();
        let baseline = coverage::capture_baseline(&repo.0).unwrap();
        std::fs::write(repo.0.join("main.rs"), "fn changed() {}\n").unwrap();
        let reports = [PathBuf::from("coverage.lcov")];
        let cancel = AtomicBool::new(false);
        let command = "printf 'SF:main.rs\nDA:1,1\nend_of_record\n' > coverage.lcov";
        let measured = execute_coverage(&baseline, command, &reports, &cancel)
            .await
            .unwrap();
        assert_eq!(measured.percentage, Some(100.0));
        assert!(matches!(
            execute_coverage(&baseline, "exit 7", &reports, &cancel).await,
            Err(RunError::Execution(_))
        ));
        std::fs::write(
            repo.0.join("coverage.lcov"),
            "SF:main.rs\nDA:1,1\nend_of_record\n",
        )
        .unwrap();
        assert!(matches!(
            execute_coverage(&baseline, "true", &reports, &cancel).await,
            Err(RunError::Verification(_))
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_or_dropping_coverage_kills_descendant_test_runners() {
        for drop_future in [false, true] {
            let repo = Repo::new();
            let baseline = coverage::capture_baseline(&repo.0).unwrap();
            let cancel = AtomicBool::new(false);
            let reports = [PathBuf::from("coverage.lcov")];
            let command = "sh -c 'sleep 0.4; printf leaked > leaked' & printf ready > ready; wait";
            let mut run = Box::pin(execute_coverage(&baseline, command, &reports, &cancel));
            let ready = async {
                while !repo.0.join("ready").exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            };
            tokio::select! {
                result = &mut run => panic!("Coverage ended before cancellation: {result:?}"),
                result = tokio::time::timeout(std::time::Duration::from_secs(2), ready) => result.unwrap(),
            }
            if !drop_future {
                cancel.store(true, Ordering::Relaxed);
                let result = tokio::time::timeout(std::time::Duration::from_secs(2), &mut run)
                    .await.unwrap();
                assert!(matches!(result, Err(RunError::Execution(ref error)) if error == "Stopped by user"));
            }
            drop(run);
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            assert!(!repo.0.join("leaked").exists());
        }
    }

    #[test]
    fn no_executable_delta_is_na_not_a_fabricated_percentage() {
        let mut gate = measured();
        let metric = gate.measurement.as_mut().unwrap();
        metric.percentage = None;
        metric.covered = 0;
        metric.total = 0;
        metric.uncovered.clear();
        assert!(gate.met());
        let response = gate.approve(false);
        assert!(response.starts_with("COVERAGE N/A"));
        assert!(response.contains("\"threshold_met\":false"));
        assert!(response.contains("\"percentage\":null"));
    }

    #[test]
    fn submission_schema_is_test_only_and_report_paths_are_not_test_filename_guarded() {
        let test: CanvasNode = serde_json::from_value(
            serde_json::json!({"id":"test", "label":"Test", "type":"test", "x":0,"y":0}),
        )
        .unwrap();
        let step: CanvasNode = serde_json::from_value(
            serde_json::json!({"id":"step", "label":"Work", "type":"step", "x":0,"y":0}),
        )
        .unwrap();
        assert!(super::super::enabled_tool_names(Some(&test), None, false)
            .iter()
            .any(|n| n == "submit_coverage"));
        assert!(!super::super::enabled_tool_names(Some(&step), None, false)
            .iter()
            .any(|n| n == "submit_coverage"));
        assert!(!super::super::enabled_tool_names(None, None, false)
            .iter()
            .any(|n| n == "submit_coverage"));
        let repo = Repo::new();
        assert!(report_paths(&repo.0, &[PathBuf::from("coverage.lcov")]).is_ok());
        assert!(report_paths(&repo.0, &[PathBuf::from("main.rs")]).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn four_measurements_exhaust_automatic_work_and_user_acceptance_is_audited() {
        let repo = Repo::new();
        let baseline = coverage::capture_baseline(&repo.0).unwrap();
        std::fs::write(repo.0.join("main.rs"), "fn changed() {}\n").unwrap();
        let mut gate = TestCoverage::new(100);
        let command = "printf 'SF:main.rs\nDA:1,0\nend_of_record\n' > coverage.lcov";
        for _ in 0..4 {
            assert!(matches!(
                gate.submit(
                    &baseline,
                    command,
                    &[PathBuf::from("coverage.lcov")],
                    &AtomicBool::new(false)
                )
                .await,
                Outcome::Improve(_)
            ));
        }
        assert!(gate.exhausted());
        let Outcome::Approved(audit) = gate.apply(Choice::Accept).unwrap() else {
            panic!()
        };
        assert!(audit.contains("\"percentage\":0.0"));
        assert!(audit.contains("User explicitly accepted measured coverage"));
        assert!(audit.contains("\"threshold_met\":false"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn process_failure_hard_stops_but_missing_report_is_unavailable_verification() {
        let repo = Repo::new();
        let baseline = coverage::capture_baseline(&repo.0).unwrap();
        std::fs::write(repo.0.join("main.rs"), "fn changed() {}\n").unwrap();
        let mut gate = TestCoverage::new(90);
        let reports = [PathBuf::from("coverage.lcov")];
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            gate.submit(&baseline, "exit 8", &reports, &cancel).await,
            Outcome::Blocked(_)
        ));
        assert!(matches!(
            gate.submit(&baseline, "true", &reports, &cancel).await,
            Outcome::Improve(_)
        ));
        assert!(gate.measurement.is_none());
        assert!(gate.exhausted());
        let Outcome::Approved(audit) = gate.apply(Choice::Accept).unwrap() else {
            panic!()
        };
        assert!(audit.contains("ACCEPTED UNVERIFIED"));
        assert!(audit.contains("\"measurement\":null"));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn creates_fresh_nested_outputs_but_never_removes_tracked_xml() {
        let repo = Repo::new();
        std::fs::write(repo.0.join("project.xml"), "<project>keep</project>").unwrap();
        let git = git2::Repository::open(&repo.0).unwrap();
        let mut index = git.index().unwrap();
        index.add_path(Path::new("project.xml")).unwrap();
        index.write().unwrap();
        let baseline = coverage::capture_baseline(&repo.0).unwrap();
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            execute_coverage(&baseline, "true", &[PathBuf::from("project.xml")], &cancel).await,
            Err(RunError::Execution(_))
        ));
        assert_eq!(
            std::fs::read_to_string(repo.0.join("project.xml")).unwrap(),
            "<project>keep</project>"
        );
        std::fs::write(repo.0.join("main.rs"), "fn changed() {}\n").unwrap();
        let command = "printf 'SF:main.rs\nDA:1,1\nend_of_record\n' > coverage/nested/lcov.info";
        let measurement = execute_coverage(
            &baseline,
            command,
            &[PathBuf::from("coverage/nested/lcov.info")],
            &cancel,
        )
        .await
        .unwrap();
        assert_eq!(measurement.percentage, Some(100.0));
        let error = execute_coverage(
            &baseline,
            "echo actionable_failure >&2; exit 2",
            &[PathBuf::from("coverage/nested/lcov.info")],
            &cancel,
        )
        .await
        .unwrap_err();
        assert!(format!("{error:?}").contains("actionable_failure"));
    }
    #[tokio::test]
    async fn resolver_is_request_scoped_and_first_choice_wins() {
        let id = uuid::Uuid::new_v4().to_string();
        let waiter = Arc::new(Waiter {
            choice: Mutex::new(None),
            notify: tokio::sync::Notify::new(),
        });
        WAITERS
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(id.clone(), waiter.clone());
        assert!(
            resolve_coverage_decision("unknown-request".into(), "accept".into(), None, None)
                .await
                .is_err()
        );
        resolve_coverage_decision(id.clone(), "stop".into(), None, None)
            .await
            .unwrap();
        assert!(
            resolve_coverage_decision(id.clone(), "accept".into(), None, None)
                .await
                .is_err()
        );
        assert_eq!(*waiter.choice.lock().unwrap(), Some(Choice::Stop));
        WAITERS.lock().unwrap().as_mut().unwrap().remove(&id);
        assert!(resolve_coverage_decision(id, "accept".into(), None, None)
            .await
            .is_err());
    }
}
