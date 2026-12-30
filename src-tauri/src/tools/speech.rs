use std::io::Read;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::Emitter;

const WHISPER_URL: &str = "http://127.0.0.1:8178/inference";

/// Get the configured STT endpoint URL, or fall back to local Whisper.
fn get_stt_url() -> String {
    crate::server::load_stt_endpoint()
        .map(|cfg| format!("{}/audio/transcriptions", cfg.url.trim_end_matches('/')))
        .unwrap_or_else(|| WHISPER_URL.to_string())
}

/// Get the configured STT API key, if any.
fn get_stt_api_key() -> Option<String> {
    crate::server::load_stt_endpoint().and_then(|cfg| cfg.api_key)
}

/// Get the configured STT model name, if any.
fn get_stt_model() -> Option<String> {
    crate::server::load_stt_endpoint().map(|cfg| cfg.model)
}
const SAMPLE_RATE: u32 = 16000;
/// RMS threshold (normalized) above which a 20ms frame counts as speech.
/// Set high enough to reject background noise (TV, room hum) while still
/// catching direct speech in front of the mic.
const SPEECH_RMS: f32 = 0.02;
/// Consecutive silent frames (of 20ms) that end a speech utterance.
/// 15 frames = 300ms of silence — short so text appears quickly.
const SILENCE_FRAMES_TO_END: usize = 15;
/// Minimum speech frames before an utterance is worth transcribing.
const MIN_SPEECH_FRAMES: usize = 10; // 200ms
/// Hard cap on utterance length (frames). 600 frames = 12s.
const MAX_UTTERANCE_FRAMES: usize = 600;

struct Recording {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

static RECORDING: Mutex<Option<Recording>> = Mutex::new(None);

/// Start recording from the default mic. Uses client-side energy VAD to
/// detect utterances: when you pause for ~500ms after speaking, the
/// accumulated utterance is sent to Whisper and the result emitted as
/// `speech://text`. This gives sentence-boundary transcription without
/// waiting for fixed time windows.
#[tauri::command]
pub async fn start_recording(app: tauri::AppHandle) -> Result<(), String> {
    {
        let guard = RECORDING.lock().unwrap();
        if guard.as_ref().map(|r| !r.stop.load(Ordering::Relaxed)).unwrap_or(false) {
            return Err("Already recording".into());
        }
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
        // Only one transcription in flight; buffer overflow while busy.
        let busy = Arc::new(AtomicBool::new(false));

        'capture: while !stop_clone.load(Ordering::Relaxed) {
            let mut filled = 0;
            while filled < frame.len() {
                match stdout.read(&mut frame[filled..]) {
                    Ok(0) => break 'capture,
                    Ok(n) => filled += n,
                    Err(_) => break 'capture,
                }
            }
            if filled < frame.len() {
                frame.truncate(filled);
            }

            let rms = frame_rms(&frame);
            let is_speech = rms > SPEECH_RMS;

            // Emit level for UI feedback while recording
            let _ = app.emit("speech://level", serde_json::json!({ "rms": rms, "noise": 0.0 }));

            if is_speech {
                in_speech = true;
                silence_run = 0;
                speech_frames += 1;
                utterance.extend_from_slice(&frame);
            } else if in_speech {
                silence_run += 1;
                utterance.extend_from_slice(&frame);
                // End utterance after enough silence, or at max length.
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

    *RECORDING.lock().unwrap() = Some(Recording { stop, handle: Some(handle) });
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

fn transcribe(client: &reqwest::blocking::Client, app: &tauri::AppHandle, pcm: &[u8]) {
    let wav = pcm_to_wav(pcm);
    let url = get_stt_url();
    let api_key = get_stt_api_key();
    let model = get_stt_model();

    let Ok(part) = reqwest::blocking::multipart::Part::bytes(wav)
        .file_name("chunk.wav")
        .mime_str("audio/wav")
    else {
        let _ = app.emit("speech://error", "Failed to build audio payload");
        return;
    };

    let mut form = reqwest::blocking::multipart::Form::new()
        .part("file", part)
        .text("temperature", "0");

    // Add model field if using a custom endpoint (OpenAI-compatible API requires it).
    // Clone to owned String so it outlives the borrow.
    if let Some(m) = model {
        form = form.text("model", m.clone());
    }

    let mut request = client.post(&url).multipart(form);

    // Add Authorization header if API key is configured.
    if let Some(ref key) = api_key {
        request = request.header("Authorization", format!("Bearer {}", key));
    }

    let resp = request.send();
    match resp {
        Ok(r) if r.status().is_success() => {
            match r.json::<serde_json::Value>() {
                Ok(json) => {
                    let text = json["text"].as_str().unwrap_or("").trim().to_string();
                    let cleaned = clean_text(&text);
                    if cleaned.is_empty() {
                        let _ = app.emit("speech://status", "No speech detected");
                    } else {
                        let _ = app.emit("speech://text", &cleaned);
                    }
                }
                Err(e) => {
                    let _ = app.emit("speech://error", format!("Bad response from STT endpoint: {}", e));
                }
            }
        }
        Ok(r) => {
            let _ = app.emit("speech://error", format!("STT endpoint returned HTTP {}", r.status()));
        }
        Err(e) => {
            let _ = app.emit("speech://error", format!("STT request failed: {}", e));
        }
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

        'capture: while !stop_clone.load(Ordering::Relaxed) {
            let mut filled = 0;
            while filled < frame.len() {
                match stdout.read(&mut frame[filled..]) {
                    Ok(0) => break 'capture,
                    Ok(n) => filled += n,
                    Err(_) => break 'capture,
                }
            }
            if filled < frame.len() {
                frame.truncate(filled);
            }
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
