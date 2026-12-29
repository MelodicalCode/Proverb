use portable_pty::{native_pty_system, Child, ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tauri::{Emitter, Listener, State};

type TerminalWriter = Arc<Mutex<Option<Box<dyn Write + Send>>>>;

pub struct TerminalState {
    sessions: Mutex<HashMap<String, TerminalSession>>,
    stopping: AtomicBool,
}

impl TerminalState {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            stopping: AtomicBool::new(false),
        }
    }

    /// Call from the application's exit hook, before the Tauri runtime is destroyed.
    pub fn shutdown(&self, app: &tauri::AppHandle) {
        self.stopping.store(true, Ordering::Release);
        let sessions = std::mem::take(&mut *self.sessions.lock().unwrap());
        for (_, mut session) in sessions {
            session.unlisten(app);
            let _ = session.close();
        }
    }
}

struct TerminalSession {
    master: Option<Box<dyn MasterPty + Send>>,
    writer: TerminalWriter,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    pid: Option<u32>,
    stopped: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    input_listener: Option<tauri::EventId>,
    closed: bool,
}

impl TerminalSession {
    fn spawn(
        command: CommandBuilder,
        size: PtySize,
        mut output: impl FnMut(&[u8]) + Send + 'static,
        exited: impl FnOnce() + Send + 'static,
    ) -> Result<Self, String> {
        let pair = native_pty_system()
            .openpty(size)
            .map_err(|e| e.to_string())?;
        // Acquire fallible endpoints before spawning so setup failure cannot orphan a child.
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        #[cfg(unix)]
        let reader_fd = {
            let fd = pair
                .master
                .as_raw_fd()
                .ok_or("PTY has no file descriptor")?;
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags == -1
                || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1
            {
                return Err(std::io::Error::last_os_error().to_string());
            }
            fd
        };
        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|e| e.to_string())?;
        drop(pair.slave);
        let mut session = Self {
            master: Some(pair.master),
            writer: Arc::new(Mutex::new(Some(writer))),
            killer: child.clone_killer(),
            pid: child.process_id(),
            child: Arc::new(Mutex::new(child)),
            stopped: Arc::new(AtomicBool::new(false)),
            reader: None,
            input_listener: None,
            closed: false,
        };
        let stopped = session.stopped.clone();
        let child = session.child.clone();
        session.reader = Some(
            thread::Builder::new()
                .name("terminal-reader".into())
                .spawn(move || {
                    let mut buf = [0u8; 4096];
                    while !stopped.load(Ordering::Acquire) {
                        #[cfg(unix)]
                        {
                            let mut fd = libc::pollfd {
                                fd: reader_fd,
                                events: libc::POLLIN,
                                revents: 0,
                            };
                            let ready = unsafe { libc::poll(&mut fd, 1, 50) };
                            if ready == 0 {
                                continue;
                            }
                            if ready < 0 {
                                if std::io::Error::last_os_error().kind()
                                    == std::io::ErrorKind::Interrupted
                                {
                                    continue;
                                }
                                break;
                            }
                        }
                        match reader.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => output(&buf[..n]),
                            Err(e)
                                if matches!(
                                    e.kind(),
                                    std::io::ErrorKind::Interrupted
                                        | std::io::ErrorKind::WouldBlock
                                ) =>
                            {
                                continue
                            }
                            Err(_) => break,
                        }
                    }
                    drop(reader);
                    // Poll without holding the child lock across a blocking wait: close must
                    // serialize signalling with reaping to avoid signalling a reused PID.
                    while !stopped.load(Ordering::Acquire) {
                        match child.lock().unwrap().try_wait() {
                            Ok(Some(_)) | Err(_) => break,
                            Ok(None) => thread::sleep(Duration::from_millis(20)),
                        }
                    }
                    exited();
                })
                .map_err(|e| e.to_string())?,
        );
        Ok(session)
    }

    fn unlisten(&mut self, app: &tauri::AppHandle) {
        if let Some(event) = self.input_listener.take() {
            app.unlisten(event);
        }
    }

    fn close(&mut self) -> Result<(), String> {
        if self.closed {
            return Ok(());
        }
        self.stopped.store(true, Ordering::Release);
        let mut child = self.child.lock().unwrap();
        let running = !matches!(child.try_wait(), Ok(Some(_)));
        #[cfg(unix)]
        {
            // Interactive jobs have a different process group from their shell.
            if let Some(foreground) = self.master.as_ref().and_then(|m| m.process_group_leader()) {
                if Some(foreground as u32) != self.pid && foreground > 1 {
                    unsafe {
                        libc::kill(-foreground, libc::SIGKILL);
                    }
                    // Give the shell a chance to reap its foreground job before killing it.
                    for _ in 0..20 {
                        if unsafe { libc::kill(-foreground, 0) } == -1 {
                            break;
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                }
            }
            if let Some(pid) = self.pid.filter(|pid| running && *pid > 1) {
                // portable-pty creates a new session/process group for the shell on Unix.
                unsafe {
                    libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
                    libc::kill(pid as libc::pid_t, libc::SIGKILL);
                }
            }
        }
        // The portable killer is necessary on Windows; on Unix it only sends SIGHUP.
        let kill_result = if running { self.killer.kill() } else { Ok(()) };
        let wait_result = child.wait();
        drop(child);
        self.writer.lock().unwrap().take();
        // Closing ConPTY also closes its output pipe; Unix uses a cancellable poll reader.
        #[cfg(not(unix))]
        self.master.take();
        let reader_result = self.reader.take().map(|reader| reader.join());
        self.master.take();
        self.closed = true;
        if let Some(Err(_)) = reader_result {
            return Err("Terminal reader panicked".into());
        }
        wait_result.map_err(|e| e.to_string())?;
        // Killing an already-exited process can fail even though it was successfully reaped.
        if let Err(error) = kill_result {
            if self
                .child
                .lock()
                .unwrap()
                .try_wait()
                .map_err(|e| e.to_string())?
                .is_none()
            {
                return Err(error.to_string());
            }
        }
        Ok(())
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn write_input(
    writer: &TerminalWriter,
    stopped: &AtomicBool,
    mut data: &[u8],
) -> Result<(), String> {
    let mut writer = writer.lock().unwrap();
    let writer = writer.as_mut().ok_or("Terminal closed")?;
    while !data.is_empty() {
        if stopped.load(Ordering::Acquire) {
            return Err("Terminal closed".into());
        }
        match writer.write(data) {
            Ok(0) => return Err("Terminal input closed".into()),
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    writer.flush().map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub id: String,
    pub shell: String,
}

#[tauri::command]
pub async fn spawn_terminal(
    app: tauri::AppHandle,
    state: State<'_, TerminalState>,
    cols: Option<u16>,
    rows: Option<u16>,
) -> Result<TerminalInfo, String> {
    let id = uuid::Uuid::new_v4().to_string();
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string());
    let mut cmd = CommandBuilder::new(&shell);
    cmd.env("TERM", "xterm-256color");
    if let Ok(cwd) = std::env::current_dir() {
        cmd.cwd(cwd);
    }
    let output_app = app.clone();
    let exit_app = app.clone();
    let output_id = id.clone();
    let exit_id = id.clone();
    let mut session = TerminalSession::spawn(
        cmd,
        PtySize {
            rows: rows.unwrap_or(24),
            cols: cols.unwrap_or(80),
            pixel_width: 0,
            pixel_height: 0,
        },
        move |data| {
            let _ = output_app.emit(
                &format!("terminal://output/{output_id}"),
                String::from_utf8_lossy(data).to_string(),
            );
        },
        move || {
            let _ = exit_app.emit(&format!("terminal://exit/{exit_id}"), ());
        },
    )?;
    // The listener must not retain an endpoint if an event is already queued during close.
    let writer = Arc::downgrade(&session.writer);
    let stopped = session.stopped.clone();
    let mut sessions = state.sessions.lock().unwrap();
    if state.stopping.load(Ordering::Acquire) {
        return Err("Terminals are shutting down".into());
    }
    session.input_listener = Some(app.listen(format!("terminal://input/{id}"), move |msg| {
        if let (Some(writer), Ok(data)) = (
            writer.upgrade(),
            serde_json::from_str::<String>(msg.payload()),
        ) {
            let _ = write_input(&writer, &stopped, data.as_bytes());
        }
    }));
    sessions.insert(id.clone(), session);
    Ok(TerminalInfo { id, shell })
}

#[tauri::command]
pub async fn write_terminal(
    state: State<'_, TerminalState>,
    id: String,
    data: String,
) -> Result<(), String> {
    let (writer, stopped) = {
        let sessions = state.sessions.lock().unwrap();
        let session = sessions.get(&id).ok_or("Terminal not found")?;
        (session.writer.clone(), session.stopped.clone())
    };
    write_input(&writer, &stopped, data.as_bytes())
}

#[tauri::command]
pub async fn resize_terminal(
    state: State<'_, TerminalState>,
    id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let sessions = state.sessions.lock().unwrap();
    let session = sessions.get(&id).ok_or("Terminal not found")?;
    session
        .master
        .as_ref()
        .ok_or("Terminal closed")?
        .resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn kill_terminal(
    app: tauri::AppHandle,
    state: State<'_, TerminalState>,
    id: String,
) -> Result<(), String> {
    let session = state.sessions.lock().unwrap().remove(&id);
    if let Some(mut session) = session {
        session.unlisten(&app);
        session.close()?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

    fn shell() -> TerminalSession {
        let mut command = CommandBuilder::new("/bin/sh");
        command.arg("-i");
        command.env("PS1", "terminal-test> ");
        TerminalSession::spawn(command, PtySize::default(), |_| {}, || {}).unwrap()
    }

    fn assert_gone(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if unsafe { libc::kill(pid as libc::pid_t, 0) } == -1 {
                assert_eq!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(libc::ESRCH)
                );
                return;
            }
            assert!(
                Instant::now() < deadline,
                "process {pid} survived terminal close"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn close_bounded(mut session: TerminalSession) {
        let pid = session.pid.unwrap();
        let (tx, rx) = mpsc::channel();
        let closer = thread::spawn(move || {
            let result = session.close();
            assert!(session.reader.is_none());
            assert!(session.master.is_none());
            assert!(session.writer.lock().unwrap().is_none());
            assert!(session.child.lock().unwrap().try_wait().unwrap().is_some());
            session.close().unwrap();
            tx.send(result).unwrap();
        });
        let result = rx.recv_timeout(Duration::from_secs(3));
        if result.is_err() {
            // Bound test children even if cleanup regresses.
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
        result
            .expect("terminal close did not finish within three seconds")
            .unwrap();
        closer.join().unwrap();
        assert_gone(pid);
    }

    #[test]
    fn repeated_close_kills_foreground_jobs_and_reaps_shells() {
        for _ in 0..4 {
            let session = shell();
            let pid = session.pid.unwrap();
            let writer = session.writer.clone();
            let stopped = session.stopped.clone();
            write_input(&writer, &stopped, b"trap '' HUP TERM\nsleep 10\n").unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            let foreground = loop {
                let foreground = session.master.as_ref().unwrap().process_group_leader();
                if let Some(foreground) =
                    foreground.filter(|group| *group > 1 && *group as u32 != pid)
                {
                    break foreground;
                }
                assert!(
                    Instant::now() < deadline,
                    "shell did not launch foreground job"
                );
                thread::sleep(Duration::from_millis(10));
            };
            close_bounded(session);
            assert_gone(foreground as u32);
            assert!(write_input(&writer, &stopped, b"ignored").is_err());
        }
    }

    #[test]
    fn close_idle_shell_joins_reader_and_releases_captured_output() {
        let reader_resource = Arc::new(());
        let weak = Arc::downgrade(&reader_resource);
        let mut command = CommandBuilder::new("/bin/sh");
        command.arg("-i");
        let session = TerminalSession::spawn(
            command,
            PtySize::default(),
            move |_| {
                let _ = &reader_resource;
            },
            || {},
        )
        .unwrap();
        close_bounded(session);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn close_after_natural_exit_still_releases_endpoints() {
        let mut command = CommandBuilder::new("/bin/sh");
        command.args(["-c", "exit 0"]);
        let session = TerminalSession::spawn(command, PtySize::default(), |_| {}, || {}).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !session.reader.as_ref().unwrap().is_finished() {
            assert!(
                Instant::now() < deadline,
                "reader did not observe shell exit"
            );
            thread::sleep(Duration::from_millis(10));
        }
        close_bounded(session);
    }

    #[test]
    fn close_interrupts_backpressured_input() {
        let mut command = CommandBuilder::new("/bin/sh");
        command.args(["-c", "exec sleep 10"]);
        let session = TerminalSession::spawn(command, PtySize::default(), |_| {}, || {}).unwrap();
        let writer = session.writer.clone();
        let stopped = session.stopped.clone();
        let (started, ready) = mpsc::channel();
        let input = thread::spawn(move || {
            started.send(()).unwrap();
            write_input(&writer, &stopped, &vec![b'x'; 1024 * 1024])
        });
        ready.recv_timeout(Duration::from_secs(1)).unwrap();
        thread::sleep(Duration::from_millis(20));
        close_bounded(session);
        assert!(input.join().unwrap().is_err());
    }

    #[test]
    fn drop_terminates_shell_without_explicit_close() {
        let session = shell();
        let pid = session.pid.unwrap();
        drop(session);
        assert_gone(pid);
    }
}
