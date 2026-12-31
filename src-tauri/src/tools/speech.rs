use std::io::Read;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::Emitter;

const WHISPER_URL: &str = "http://127.0.0.1:8178/inference";

fn transcription_request(client: &reqwest::blocking::Client, config: Option<crate::server::SttEndpointConfig>, pcm: &[u8]) -> Result<reqwest::blocking::Request, String> {
    let part = reqwest::blocking::multipart::Part::bytes(pcm_to_wav(pcm))
        .file_name("chunk.wav").mime_str("audio/wav").map_err(|e| e.to_string())?;
    let mut form = reqwest::blocking::multipart::Form::new()
        .part("file", part).text("temperature", "0").text("response_format", "json");
    let url = if let Some(cfg) = &config {
        if cfg.model.trim().is_empty() { return Err("STT model is required".into()); }
        form = form.text("model", cfg.model.trim().to_string());
        format!("{}/audio/transcriptions", crate::server::stt_base_url(&cfg.url)?)
    } else { WHISPER_URL.to_string() };
    let mut request = client.post(url).multipart(form);
    if let Some(key) = config.as_ref().and_then(|c| c.api_key.as_deref()).map(str::trim).filter(|k| !k.is_empty()) {
        request = request.bearer_auth(key);
    }
    request.build().map_err(|e| e.to_string())
}

const SAMPLE_RATE: u32 = 16000;
/// RMS threshold (normalized) above which a 20ms frame counts as speech.
/// Set high enough to reject background noise (TV, room hum) while still
/// catching direct speech in front of the mic.
const SPEECH_RMS: f32 = 0.02;
/// Consecutive silent frames (of 20ms) that end a speech utterance.
/// 25 frames = 500ms: tolerate natural pauses without splitting every phrase.
const SILENCE_FRAMES_TO_END: usize = 25;
const PRE_ROLL_FRAMES: usize = 10;

fn speech_active(rms: f32, already_speaking: bool) -> bool {
    rms > if already_speaking { SPEECH_RMS * 0.6 } else { SPEECH_RMS }
}
/// Minimum speech frames before an utterance is worth transcribing.
const MIN_SPEECH_FRAMES: usize = 10; // 200ms
/// Hard cap on utterance length (frames). 600 frames = 12s.
const MAX_UTTERANCE_FRAMES: usize = 600;

struct Recording {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

static RECORDING: Mutex<Option<Recording>> = Mutex::new(None);

/// Poll capture output so stopping does not depend on the microphone producing data.
fn read_capture_frame(stdout: &mut std::process::ChildStdout, frame: &mut [u8], stop: &AtomicBool) -> std::io::Result<bool> {
    let mut filled = 0;
    while filled < frame.len() {
        if stop.load(Ordering::Relaxed) { return Ok(false); }
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let mut fd = libc::pollfd { fd: stdout.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let ready = unsafe { libc::poll(&mut fd, 1, 100) };
            if ready < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted { continue; }
                return Err(error);
            }
            if ready == 0 { continue; }
        }
        match stdout.read(&mut frame[filled..]) {
            Ok(0) => return Ok(false),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// Start recording from the default mic. Uses client-side energy VAD to
/// detect utterances: when you pause for ~500ms after speaking, the
/// accumulated utterance is sent to Whisper and the result emitted as
/// `speech://text`. This gives sentence-boundary transcription without
/// waiting for fixed time windows.
#[tauri::command]
pub async fn start_recording(app: tauri::AppHandle) -> Result<(), String> {
    let mut recording = RECORDING.lock().unwrap();
    if recording.as_ref().and_then(|r| r.handle.as_ref()).map(|h| !h.is_finished()).unwrap_or(false) {
        return Err("Already recording".into());
    }

    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();

    let handle = std::thread::spawn(move || {
        let child = std::process::Command::new("arecord")
            .args([
                "-q", "-t", "raw", "-f", "S16_LE", "-c", "1",
                "-r", &SAMPLE_RATE.to_string(), "-",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();

        let Ok(mut child) = child else {
            let _ = app.emit("speech://error", "Failed to start arecord");
            return;
        };
        let Some(mut stdout) = child.stdout.take() else { return };

        let client = match reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
        {
            Ok(c) => c,
            Err(_) => {
                let _ = app.emit("speech://error", "Failed to build HTTP client");
                let _ = child.kill();
                return;
            }
        };

        let frame_samples = SAMPLE_RATE as usize / 50; // 20ms
        let frame_bytes = frame_samples * 2;
        let mut frame = vec![0u8; frame_bytes];

        // Utterance buffer: accumulates PCM while speech is detected.
        let mut utterance: Vec<u8> = Vec::new();
        let mut speech_frames = 0usize;
        let mut silence_run = 0usize;
        let mut in_speech = false;
        let mut pre_roll = std::collections::VecDeque::<Vec<u8>>::new();
        // Only one transcription in flight; buffer overflow while busy.
        let busy = Arc::new(AtomicBool::new(false));

        while read_capture_frame(&mut stdout, &mut frame, &stop_clone).unwrap_or(false) {
            let rms = frame_rms(&frame);
            let is_speech = speech_active(rms, in_speech);

            // Emit level for UI feedback while recording
            let _ = app.emit("speech://level", serde_json::json!({ "rms": rms, "noise": 0.0 }));

            if is_speech {
                if !in_speech {
                    for buffered in pre_roll.drain(..) {
                        utterance.extend_from_slice(&buffered);
                    }
                }
                in_speech = true;
                silence_run = 0;
                speech_frames += 1;
                utterance.extend_from_slice(&frame);
            } else if in_speech {
                silence_run += 1;
                utterance.extend_from_slice(&frame);
            } else {
                pre_roll.push_back(frame.clone());
                if pre_roll.len() > PRE_ROLL_FRAMES { pre_roll.pop_front(); }
            }
            // Continuous speech must also hit the hard cap.
            if in_speech {
                if silence_run >= SILENCE_FRAMES_TO_END
                    || utterance.len() >= MAX_UTTERANCE_FRAMES * frame_bytes
                {
                    in_speech = false;
                    let seg = std::mem::take(&mut utterance);
                    utterance = Vec::new();
                    let frames = speech_frames;
                    speech_frames = 0;
                    silence_run = 0;

                    if frames >= MIN_SPEECH_FRAMES && !busy.load(Ordering::Relaxed) {
                        busy.store(true, Ordering::Relaxed);
                        let _ = app.emit("speech://status", "Transcribing...");
                        let app = app.clone();
                        let client = client.clone();
                        let busy = busy.clone();
                        std::thread::spawn(move || {
                            transcribe(&client, &app, &seg);
                            busy.store(false, Ordering::Relaxed);
                        });
                    }
                }
            }
        }

        // Flush remaining utterance.
        if speech_frames >= MIN_SPEECH_FRAMES && !utterance.is_empty() {
            transcribe(&client, &app, &utterance);
        }

        let _ = child.kill();
        let _ = child.wait();
    });

    *recording = Some(Recording { stop, handle: Some(handle) });
    Ok(())
}

/// Stop recording and wait for the capture thread to exit.
#[tauri::command]
pub async fn stop_recording() -> Result<(), String> {
    let rec = RECORDING.lock().unwrap().take();
    if let Some(rec) = rec {
        rec.stop.store(true, Ordering::Relaxed);
        if let Some(h) = rec.handle {
            let _ = h.join();
        }
    }
    Ok(())
}

fn frame_rms(frame: &[u8]) -> f32 {
    let samples = frame.len() / 2;
    if samples == 0 { return 0.0; }
    let mut sum_sq = 0f64;
    for i in 0..samples {
        let s = i16::from_le_bytes([frame[i * 2], frame[i * 2 + 1]]) as f64;
        sum_sq += s * s;
    }
    ((sum_sq / samples as f64).sqrt() / 32768.0) as f32
}

fn send_transcription(client: &reqwest::blocking::Client, config: Option<crate::server::SttEndpointConfig>, pcm: &[u8]) -> Result<String, String> {
    let request = transcription_request(client, config, pcm)?;
    let response = client.execute(request).map_err(|e| format!("STT request failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("STT endpoint returned HTTP {}", response.status()));
    }
    let json: serde_json::Value = response.json().map_err(|e| format!("Bad response from STT endpoint: {e}"))?;
    let text = json["text"].as_str().ok_or("STT response is missing a text field")?;
    Ok(clean_text(text))
}

fn transcribe(client: &reqwest::blocking::Client, app: &tauri::AppHandle, pcm: &[u8]) {
    match send_transcription(client, crate::server::load_stt_endpoint(), pcm) {
        Ok(text) if text.is_empty() => { let _ = app.emit("speech://status", "No speech detected"); }
        Ok(text) => { let _ = app.emit("speech://text", text); }
        Err(error) => { let _ = app.emit("speech://error", error); }
    }
}

fn clean_text(text: &str) -> String {
    text.split_whitespace()
        .filter(|w| {
            let t = w.to_uppercase();
            !(t.starts_with('[') && t.ends_with(']')) && !(t.starts_with('(') && t.ends_with(')'))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn pcm_to_wav(pcm: &[u8]) -> Vec<u8> {
    let data_len = pcm.len();
    let mut wav = Vec::with_capacity(44 + data_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_len as u32).to_le_bytes());
    wav.extend_from_slice(pcm);
    wav
}

use serde::Serialize;

#[derive(Serialize, Clone)]
pub struct InputDevice {
    pub id: String,
    pub name: String,
}

static INPUT_DEVICE: Mutex<Option<String>> = Mutex::new(None);

/// List available capture sources via PipeWire (pactl).
/// Uses PipeWire source names so recording shares the mic with other apps.
#[tauri::command]
pub async fn list_input_devices() -> Result<Vec<InputDevice>, String> {
    let output = std::process::Command::new("pactl")
        .args(["list", "short", "sources"])
        .output()
        .map_err(|e| format!("Failed to run pactl: {}", e))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut devices = Vec::new();

    for line in stdout.lines() {
        // Format: "70\talsa_input.pci-0000_13_00.6.analog-stereo\tPipeWire\ts32le 2ch 48000Hz\tIDLE"
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 2 { continue; }
        let name = cols[1];
        if !name.starts_with("alsa_input") { continue; }
        // Friendly name: "Blue Microphones (USB)", "HD-Audio Generic (Onboard)"
        let friendly = if name.contains("usb") {
            // e.g. alsa_input.usb-Generic_Blue_Microphones_2110BAB0FTC8-00.analog-stereo
            let inner = name.trim_start_matches("alsa_input.usb-");
            let parts: Vec<&str> = inner.split('_').collect();
            // Drop trailing serial number (all digits) and channel suffix
            let words: Vec<&str> = parts.iter().copied()
                .filter(|p| !p.chars().all(|c| c.is_ascii_digit()))
                .collect();
            format!("{} (USB)", words.join(" "))
        } else if name.contains("pci") {
            "HD-Audio Generic (Onboard)".to_string()
        } else {
            name.to_string()
        };
        devices.push(InputDevice { id: name.to_string(), name: friendly });
    }

    Ok(devices)
}

/// Get the currently selected input device.
#[tauri::command]
pub async fn get_input_device() -> Result<Option<String>, String> {
    Ok(INPUT_DEVICE.lock().unwrap().clone())
}

/// Set the preferred input device for recording.
/// Sets the PipeWire default source so recording shares the mic with other apps.
#[tauri::command]
pub async fn set_input_device(device: String) -> Result<(), String> {
    *INPUT_DEVICE.lock().unwrap() = if device.is_empty() { None } else { Some(device.clone()) };
    if !device.is_empty() {
        let status = std::process::Command::new("pactl")
            .args(["set-default-source", &device])
            .status()
            .map_err(|e| format!("Failed to run pactl: {}", e))?;
        if !status.success() {
            return Err("pactl set-default-source failed".into());
        }
        // Ensure the source isn't attenuated (some defaults sit at ~50%)
        let _ = std::process::Command::new("pactl")
            .args(["set-source-volume", &device, "100%"])
            .status();
        let _ = std::process::Command::new("pactl")
            .args(["set-source-mute", &device, "0"])
            .status();
    }
    Ok(())
}

struct LevelMonitor {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

static LEVEL_MONITOR: Mutex<Option<LevelMonitor>> = Mutex::new(None);

/// Start a continuous input level monitor. Emits `speech://level` events
/// with { rms, noise } roughly every 100ms until stop_input_level is called.
/// `noise` is a running median of the quietest frames, used by the UI to
/// scale the meter above the noise floor.
#[tauri::command]
pub async fn start_input_level(app: tauri::AppHandle) -> Result<(), String> {
    {
        let guard = LEVEL_MONITOR.lock().unwrap();
        if guard.as_ref().map(|m| !m.stop.load(Ordering::Relaxed)).unwrap_or(false) {
            return Ok(()); // already running
        }
    }

    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();

    let handle = std::thread::spawn(move || {
        let mut child = match std::process::Command::new("arecord")
            .args([
                "-q", "-t", "raw", "-f", "S16_LE", "-c", "1",
                "-r", "16000", "-",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => {
                let _ = app.emit("speech://level-error", "Failed to start arecord");
                return;
            }
        };
        let Some(mut stdout) = child.stdout.take() else { return };

        let frame_samples = 1600; // 100ms
        let frame_bytes = frame_samples * 2;
        let mut frame = vec![0u8; frame_bytes];
        // Rolling window of recent frame RMS values for noise floor estimate
        let mut recent: Vec<f32> = Vec::new();

        while read_capture_frame(&mut stdout, &mut frame, &stop_clone).unwrap_or(false) {
            let rms = frame_rms(&frame);
            recent.push(rms);
            if recent.len() > 30 { recent.remove(0); } // ~3s window
            let mut sorted = recent.clone();
            sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let noise = sorted[sorted.len() / 2];
            let _ = app.emit("speech://level", serde_json::json!({ "rms": rms, "noise": noise }));
        }

        let _ = child.kill();
        let _ = child.wait();
    });

    *LEVEL_MONITOR.lock().unwrap() = Some(LevelMonitor { stop, handle: Some(handle) });
    Ok(())
}

/// Stop the continuous input level monitor.
#[tauri::command]
pub async fn stop_input_level() -> Result<(), String> {
    let mon = LEVEL_MONITOR.lock().unwrap().take();
    if let Some(mon) = mon {
        mon.stop.store(true, Ordering::Relaxed);
        if let Some(h) = mon.handle {
            let _ = h.join();
        }
    }
    Ok(())
}

#[cfg(test)]
mod transcription_route_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn stalled_capture_can_stop_even_in_a_partial_frame() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "printf x; read line"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_reader = stop.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let result = read_capture_frame(&mut stdout, &mut [0; 640], &stop_reader);
            tx.send(result).unwrap();
        });
        std::thread::sleep(Duration::from_millis(150));
        assert!(rx.try_recv().is_err(), "partial frames must not be delivered");
        stop.store(true, Ordering::Relaxed);
        let result = rx.recv_timeout(Duration::from_secs(2));
        // Unblock and reap the fixture even if the regression reappears.
        let _ = child.kill();
        let _ = child.wait();
        reader.join().unwrap();
        assert!(!result.expect("stop must interrupt a stalled read").unwrap());
    }
    use std::io::Write;

    #[test]
    fn custom_route_sends_authenticated_pcm_wav_multipart_to_local_mock() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut bytes = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let n = socket.read(&mut buffer).unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buffer[..n]);
                if let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                    let size: usize = headers.lines().find_map(|l| l.strip_prefix("content-length: ")).unwrap().parse().unwrap();
                    if bytes.len() >= end + 4 + size { break; }
                }
            }
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{\"text\":\"hello\"}").unwrap();
            bytes
        });
        let client = reqwest::blocking::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap();
        let pcm = [0, 0, 255, 127, 0, 128];
        let config = crate::server::SttEndpointConfig {
            name: "local mock".into(), url: format!("http://{address}/v1/audio/transcriptions/"),
            api_key: Some(" synthetic-test-token ".into()), model: "test-whisper".into(),
        };
        let request = transcription_request(&client, Some(config), &pcm).unwrap();
        assert_eq!(client.execute(request).unwrap().json::<serde_json::Value>().unwrap()["text"], "hello");
        let bytes = server.join().unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.starts_with("POST /v1/audio/transcriptions HTTP/1.1"));
        assert!(text.to_lowercase().contains("authorization: bearer synthetic-test-token\r\n"));
        assert!(text.contains("name=\"model\"\r\n\r\ntest-whisper"));
        assert!(text.contains("name=\"response_format\"\r\n\r\njson"));
        assert!(text.contains("filename=\"chunk.wav\""));
        let start = bytes.windows(4).position(|b| b == b"RIFF").unwrap();
        let wav = &bytes[start..start + 44 + pcm.len()];
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16000);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        assert_eq!(&wav[44..], &pcm);
    }

    #[test]
    fn custom_http_and_payload_errors_are_not_silently_accepted_or_retried() {
        for (status, body, expected) in [("401 Unauthorized", "denied", "HTTP 401"),
            ("200 OK", "not json", "Bad response"), ("200 OK", "{}", "missing a text field")] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut buffer = [0; 8192];
                let _ = socket.read(&mut buffer).unwrap();
                let response = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                socket.write_all(response.as_bytes()).unwrap();
            });
            let client = reqwest::blocking::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap();
            let config = crate::server::SttEndpointConfig { url: format!("http://{address}/v1"), model: "mock".into(), ..Default::default() };
            let error = send_transcription(&client, Some(config), &[0, 0]).unwrap_err();
            assert!(error.contains(expected), "{error}");
            server.join().unwrap();
        }
    }

    #[test]
    fn local_fallback_is_only_used_without_custom_configuration() {
        let client = reqwest::blocking::Client::new();
        let local = transcription_request(&client, None, &[0, 0]).unwrap();
        assert_eq!(local.url().as_str(), WHISPER_URL);
        assert!(!local.headers().contains_key("authorization"));
        let invalid = crate::server::SttEndpointConfig { url: "not a URL".into(), model: "test".into(), ..Default::default() };
        assert!(transcription_request(&client, Some(invalid), &[0, 0]).is_err());
    }
}

#[cfg(test)]
mod voice_detection_tests {
    use super::*;

    #[test]
    fn quiet_syllables_continue_speech_without_triggering_idle_recording() {
        assert!(!speech_active(0.015, false));
        assert!(speech_active(0.015, true));
        assert!(!speech_active(0.005, true));
        assert!(speech_active(0.03, false));
    }
}
