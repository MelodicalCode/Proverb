//! Explicit, user-local browser dependency setup. Readiness never downloads or launches a browser.
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

static INSTALLING: AtomicBool = AtomicBool::new(false);
static CANCEL_REQUESTED: AtomicBool = AtomicBool::new(false);
static PROGRESS: Mutex<String> = Mutex::new(String::new());
const MANUAL: &str = "Install Node.js (supported LTS, including npm) from https://nodejs.org/, then restart Proverb and retry. Proverb will not install system packages or request administrator access.";
const PROBE: &str = r#"const fs=require('fs'); let p; try { p=require(process.argv[1]+'/playwright'); } catch { try { p=require(process.argv[1]+'/playwright-core'); } catch {} } const executable=p?.chromium?.executablePath(); console.log(JSON.stringify({playwright:!!p,chromium:!!executable&&fs.existsSync(executable)}));"#;

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserReadiness {
    pub node: bool,
    pub npm: bool,
    pub playwright: bool,
    pub chromium: bool,
    pub ready: bool,
    pub installing: bool,
    pub progress: String,
    pub install_path: String,
    pub instructions: String,
}

#[derive(Clone, Debug)]
struct CommandSpec {
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
}
type RunFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;
trait Runner: Sync {
    fn run(&self, command: CommandSpec) -> RunFuture<'_>;
}
struct ProcessRunner;
impl Runner for ProcessRunner {
    fn run(&self, spec: CommandSpec) -> RunFuture<'_> {
        Box::pin(async move {
            let spec = if cfg!(windows) && spec.program == "npm" {
                let args: Vec<&str> = spec.args.iter().map(String::as_str).collect();
                let mut resolved = windows_npm_spec(&args)?;
                resolved.env = spec.env;
                resolved
            } else {
                spec
            };
            let mut command = tokio::process::Command::new(&spec.program);
            command
                .args(&spec.args)
                .envs(spec.env)
                .kill_on_drop(true)
                .stdin(std::process::Stdio::null());
            let seconds = if spec.args.iter().any(|a| a == "--version" || a == "-e") {
                15
            } else {
                600
            };
            let cancellation = async {
                loop {
                    if CANCEL_REQUESTED.load(Ordering::SeqCst) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            };
            let output = tokio::select! {
                result = tokio::time::timeout(std::time::Duration::from_secs(seconds), command.output()) => {
                    result.map_err(|_| format!("{} timed out", spec.program))?
                        .map_err(|e| format!("Cannot run {}: {e}", spec.program))?
                }
                _ = cancellation, if seconds > 15 => return Err("Browser setup cancelled. Downloaded files may remain; retry setup to repair them.".into()),
            };
            if !output.status.success() {
                let detail = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&output.stderr),
                    String::from_utf8_lossy(&output.stdout)
                );
                return Err(format!(
                    "{} failed ({}): {}",
                    spec.program,
                    output.status,
                    detail.chars().take(6000).collect::<String>()
                ));
            }
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        })
    }
}

pub(super) fn managed_dir() -> Result<PathBuf, String> {
    dirs::data_dir()
        .map(|dir| dir.join("proverb").join("browser-tools"))
        .ok_or_else(|| "Cannot determine the user application data directory".into())
}

pub(crate) fn playwright_root() -> Option<PathBuf> {
    let mut candidates = vec![];
    if let Some(root) = std::env::var_os("PROVERB_NODE_MODULES") {
        candidates.push(root.into());
    }
    if let Ok(dir) = managed_dir() {
        candidates.push(dir.join("node_modules"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("node_modules"));
    }
    if cfg!(debug_assertions) {
        candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../node_modules"));
    }
    select_root(candidates)
}

fn select_root(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    candidates.into_iter().find(|root| {
        ["playwright", "playwright-core"]
            .iter()
            .any(|package| root.join(package).join("package.json").is_file())
    })
}

pub(crate) fn browser_cache(root: &Path) -> Option<PathBuf> {
    let managed = managed_dir().ok()?;
    (root == managed.join("node_modules")).then(|| managed.join("browsers"))
}

fn spec(program: &str, args: &[&str]) -> CommandSpec {
    CommandSpec {
        program: program.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        env: vec![],
    }
}
fn executable_on_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|file| file.is_file())
    })
}

pub(crate) fn node_program() -> String {
    let name = if cfg!(windows) { "node.exe" } else { "node" };
    executable_on_path(name)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.into())
}

fn windows_npm_spec(args: &[&str]) -> Result<CommandSpec, String> {
    {
        // Never invoke cmd.exe or interpolate paths into a shell command. npm's
        // standard Windows shim lives beside its JavaScript CLI entry point.
        let shim = executable_on_path("npm.cmd").ok_or(MANUAL)?;
        let cli = shim
            .parent()
            .ok_or(MANUAL)?
            .join("node_modules/npm/bin/npm-cli.js");
        if !cli.is_file() {
            return Err(format!("Cannot locate npm's CLI beside npm.cmd. {MANUAL}"));
        }
        let mut command = spec(&node_program(), &[&cli.to_string_lossy()]);
        command.args.extend(args.iter().map(|s| s.to_string()));
        Ok(command)
    }
}

fn npm_spec(args: &[&str]) -> Result<CommandSpec, String> {
    Ok(spec("npm", args))
}

async fn run_npm(runner: &impl Runner, args: &[&str]) -> Result<String, String> {
    runner.run(npm_spec(args)?).await
}
fn set_progress(message: &str) {
    *PROGRESS.lock().unwrap_or_else(|e| e.into_inner()) = message.into();
}

async fn readiness(
    runner: &impl Runner,
    dir: &Path,
    root: Option<PathBuf>,
    managed: bool,
) -> BrowserReadiness {
    let node = runner
        .run(spec(&node_program(), &["--version"]))
        .await
        .is_ok();
    let npm = run_npm(runner, &["--version"]).await.is_ok();
    let mut playwright = false;
    let mut chromium = false;
    if let Some(root) = root.filter(|_| node) {
        let mut command = spec(&node_program(), &["-e", PROBE, &root.to_string_lossy()]);
        if managed {
            command.env.push((
                "PLAYWRIGHT_BROWSERS_PATH".into(),
                dir.join("browsers").to_string_lossy().into(),
            ));
        }
        if let Ok(output) = runner.run(command).await {
            if let Ok(probe) = serde_json::from_str::<serde_json::Value>(&output) {
                playwright = probe["playwright"].as_bool().unwrap_or(false);
                chromium = probe["chromium"].as_bool().unwrap_or(false);
            }
        }
    }
    BrowserReadiness {
        node,
        npm,
        playwright,
        chromium,
        ready: node && playwright && chromium,
        installing: INSTALLING.load(Ordering::SeqCst),
        progress: PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        install_path: dir.to_string_lossy().into(),
        instructions: if !node || !npm {
            MANUAL.into()
        } else {
            "Setup downloads Playwright from npm and Chromium from Playwright's browser CDN into Proverb's user application data. No project/global packages or system dependencies are installed. If Chromium needs OS libraries, install them manually with your system administrator.".into()
        },
    }
}

pub(super) async fn browser_readiness() -> Result<BrowserReadiness, String> {
    let dir = managed_dir()?;
    let root = playwright_root();
    let managed = root
        .as_ref()
        .is_some_and(|root| *root == dir.join("node_modules"));
    Ok(readiness(&ProcessRunner, &dir, root, managed).await)
}

/// Cheap, synchronous check used to gate agent tool lists: are the Playwright
/// package and its Chromium executable present on disk? Never spawns a
/// process or downloads anything — it only inspects the filesystem, so it is
/// safe to call on every tool-list build.
///
/// Mirrors what the async readiness probe asks Playwright: the Chromium
/// executable must exist at the path Playwright itself would resolve. The
/// managed install keeps browsers under <managed>/browsers; anything else
/// (e.g. a project's node_modules) uses Playwright's default cache, which is
/// ~/.cache/ms-playwright on Linux.
pub fn browser_tooling_ready() -> bool {
    let Some(root) = playwright_root() else {
        return false;
    };
    let has_package = ["playwright", "playwright-core"]
        .iter()
        .any(|package| root.join(package).join("package.json").is_file());
    if !has_package {
        return false;
    }
    // Playwright resolves the executable as <cache>/chromium-<rev>/chrome-linux/chrome
    // (older layouts use chrome-linux64). The revision number varies per
    // Playwright version, so scan the cache for any chromium-* directory
    // containing an executable. Check the managed cache first, then the
    // default cache.
    let mut caches: Vec<PathBuf> = Vec::new();
    if let Ok(managed) = managed_dir() {
        caches.push(managed.join("browsers"));
    }
    if let Some(cache) = dirs::cache_dir() {
        caches.push(cache.join("ms-playwright"));
    }
    caches.into_iter().any(|cache| {
        std::fs::read_dir(cache).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.starts_with("chromium") {
                    return false;
                }
                ["chrome-linux", "chrome-linux64"].iter().any(|dir| {
                    entry.path().join(dir).join("chrome").is_file()
                        || entry.path().join(dir).join("chrome-headless-shell").is_file()
                })
            })
        })
    })
}

struct InstallGuard;
impl InstallGuard {
    fn acquire(approved: bool) -> Result<Self, String> {
        if !approved {
            return Err(
                "Browser setup requires explicit user approval before any downloads".into(),
            );
        }
        INSTALLING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| "Browser setup is already running".to_string())?;
        CANCEL_REQUESTED.store(false, Ordering::SeqCst);
        Ok(Self)
    }
}
impl Drop for InstallGuard {
    fn drop(&mut self) {
        CANCEL_REQUESTED.store(false, Ordering::SeqCst);
        INSTALLING.store(false, Ordering::SeqCst);
    }
}

async fn install(runner: &impl Runner, dir: &Path) -> Result<BrowserReadiness, String> {
    set_progress("Checking Node.js and npm…");
    runner
        .run(spec(&node_program(), &["--version"]))
        .await
        .map_err(|e| format!("{MANUAL}\n{e}"))?;
    run_npm(runner, &["--version"])
        .await
        .map_err(|e| format!("{MANUAL}\n{e}"))?;
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("Cannot create browser tooling directory: {e}"))?;
    if CANCEL_REQUESTED.load(Ordering::SeqCst) {
        return Err("Browser setup cancelled".into());
    }
    set_progress("Downloading Playwright from npm…");
    let mut npm = npm_spec(&[
        "install",
        "--prefix",
        &dir.to_string_lossy(),
        "--no-save",
        "--package-lock=false",
        "--ignore-scripts",
        "--no-audit",
        "--no-fund",
        "playwright@1.66.1",
    ])?;
    npm.env = vec![
        ("PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD".into(), "1".into()),
        (
            "npm_config_cache".into(),
            dir.join("npm-cache").to_string_lossy().into(),
        ),
        ("npm_config_update_notifier".into(), "false".into()),
    ];
    runner.run(npm).await?;
    if CANCEL_REQUESTED.load(Ordering::SeqCst) {
        return Err("Browser setup cancelled".into());
    }
    set_progress("Downloading Chromium (no system package installation)…");
    let mut chromium = spec(
        &node_program(),
        &[
            &dir.join("node_modules/playwright/cli.js").to_string_lossy(),
            "install",
            "chromium",
        ],
    );
    chromium.env.push((
        "PLAYWRIGHT_BROWSERS_PATH".into(),
        dir.join("browsers").to_string_lossy().into(),
    ));
    runner.run(chromium).await?;
    let status = readiness(runner, dir, Some(dir.join("node_modules")), true).await;
    if !status.ready {
        return Err("Setup finished but Playwright/Chromium readiness verification failed. Refresh status or retry setup.".into());
    }
    Ok(status)
}

pub(super) fn cancel_browser_setup() {
    if INSTALLING.load(Ordering::SeqCst) {
        CANCEL_REQUESTED.store(true, Ordering::SeqCst);
        set_progress("Cancelling browser setup…");
    }
}

pub(super) async fn setup_browser_dependencies(approved: bool) -> Result<BrowserReadiness, String> {
    let guard = InstallGuard::acquire(approved)?;
    let result = match managed_dir() {
        Ok(dir) => install(&ProcessRunner, &dir).await,
        Err(error) => Err(error),
    };
    match &result {
        Ok(_) => set_progress("Browser tooling is ready."),
        Err(error) => set_progress(&format!("Setup failed: {error}")),
    }
    drop(guard);
    result.map(|mut state| {
        state.installing = false;
        state.progress = "Browser tooling is ready.".into();
        state
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, sync::Mutex};
    struct Fake {
        results: Mutex<VecDeque<Result<String, String>>>,
        calls: Mutex<Vec<CommandSpec>>,
    }
    impl Fake {
        fn new(results: Vec<Result<&str, &str>>) -> Self {
            Self {
                results: Mutex::new(
                    results
                        .into_iter()
                        .map(|r| r.map(String::from).map_err(String::from))
                        .collect(),
                ),
                calls: Mutex::new(vec![]),
            }
        }
    }
    impl Runner for Fake {
        fn run(&self, command: CommandSpec) -> RunFuture<'_> {
            self.calls.lock().unwrap().push(command);
            let result = self
                .results
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected command");
            Box::pin(async { result })
        }
    }
    #[test]
    fn explicit_root_precedes_managed_and_invalid_override_falls_back() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!(".browser-discovery-test-{}", uuid::Uuid::new_v4()));
        let external = dir.join("external");
        let managed = dir.join("managed");
        std::fs::create_dir_all(managed.join("playwright")).unwrap();
        std::fs::write(managed.join("playwright/package.json"), "{}").unwrap();
        assert_eq!(
            select_root(vec![external.clone(), managed.clone()]),
            Some(managed.clone())
        );
        std::fs::create_dir_all(external.join("playwright-core")).unwrap();
        std::fs::write(external.join("playwright-core/package.json"), "{}").unwrap();
        assert_eq!(select_root(vec![external.clone(), managed]), Some(external));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn setup_command_rejects_missing_approval_before_running_any_process() {
        let error = super::super::setup_browser_dependencies(false)
            .await
            .unwrap_err();
        assert!(error.contains("explicit user approval"));
    }

    #[tokio::test]
    async fn readiness_is_download_free_and_reports_missing_dependencies() {
        let runner = Fake::new(vec![Err("missing node"), Err("missing npm")]);
        let status = readiness(&runner, Path::new("fixture"), None, true).await;
        assert!(!status.ready && !status.node && !status.npm && !status.chromium);
        assert!(status.instructions.contains("https://nodejs.org/"));
        assert!(runner
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|c| c.args == ["--version"]));
        let runner = Fake::new(vec![
            Ok("v22"),
            Ok("10"),
            Ok(r#"{"playwright":true,"chromium":false}"#),
        ]);
        let status = readiness(
            &runner,
            Path::new("fixture"),
            Some("fixture/node_modules".into()),
            true,
        )
        .await;
        assert!(
            status.node && status.npm && status.playwright && !status.chromium && !status.ready
        );
    }
    #[tokio::test]
    async fn explicit_setup_and_failure_are_bounded_and_user_local() {
        assert!(InstallGuard::acquire(false).is_err());
        let guard = InstallGuard::acquire(true).unwrap();
        assert!(InstallGuard::acquire(true).is_err());
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!(".browser-setup-test-{}", uuid::Uuid::new_v4()));
        let runner = Fake::new(vec![Ok("v22"), Ok("10"), Err("registry unavailable")]);
        assert!(install(&runner, &dir)
            .await
            .unwrap_err()
            .contains("registry unavailable"));
        assert_eq!(runner.calls.lock().unwrap().len(), 3);
        let failed_browser = Fake::new(vec![
            Ok("v22"),
            Ok("10"),
            Ok("installed"),
            Err("browser CDN unavailable"),
        ]);
        assert!(install(&failed_browser, &dir)
            .await
            .unwrap_err()
            .contains("browser CDN unavailable"));
        assert_eq!(failed_browser.calls.lock().unwrap().len(), 4);
        let runner = Fake::new(vec![
            Ok("v22"),
            Ok("10"),
            Ok("installed"),
            Ok("downloaded"),
            Ok("v22"),
            Ok("10"),
            Ok(r#"{"playwright":true,"chromium":true}"#),
        ]);
        assert!(install(&runner, &dir).await.unwrap().ready);
        let calls = runner.calls.lock().unwrap();
        assert!(calls[2].args.contains(&"--ignore-scripts".into()));
        assert!(calls[2].args.contains(&dir.to_string_lossy().into_owned()));
        assert_eq!(&calls[3].args[1..], ["install", "chromium"]);
        assert!(calls[3]
            .env
            .iter()
            .any(|(k, v)| k == "PLAYWRIGHT_BROWSERS_PATH"
                && v == &dir.join("browsers").to_string_lossy()));
        std::fs::remove_dir_all(&dir).unwrap();
        drop(guard);
        assert!(!INSTALLING.load(Ordering::SeqCst));
        let guard = InstallGuard::acquire(true).unwrap();
        cancel_browser_setup();
        assert!(CANCEL_REQUESTED.load(Ordering::SeqCst));
        drop(guard);
        assert!(!CANCEL_REQUESTED.load(Ordering::SeqCst));
    }
}
