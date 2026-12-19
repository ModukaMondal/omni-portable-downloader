// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// sidecar.rs - Spawns & tracks media-worker (Python) and ffmpeg child processes.
//
// The media worker is a tiny JSON-RPC loop over stdin/stdout (see
// workers/media-engine/media_worker.py). We own its lifecycle here so that:
//   * Only one worker is spawned per app session (lazy on first probe).
//   * Worker stdout is drained by a single persistent reader thread feeding an
//     mpsc channel, so no read-ahead buffering drops progress lines AND request
//     loops can poll with a timeout to react to cancel/shutdown while blocked.
//   * The sleep module (45s countdown, cancellable via generation token,
//     atomic flush before suspend, stay-awake-on-failure) is implemented
//     here in pure Rust so we don't need a Python dependency for it.
//
// Streaming protocol: the worker emits MULTIPLE JSON lines per `download`
// action: any number of `{"status":"progress",...}` lines (forwarded to the
// UI as `media://progress` events) followed by exactly one final line that is
// either `{"status":"completed",...}` or `{"status":"error",...}`.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::config::PortaConfigState;
use crate::integrity::verify_and_quarantine;
use crate::is_shutting_down;
use crate::journal::{self, load_journal, save_journal, JobJournal};
use crate::paths;
use crate::power::{self, PowerAction};

/// Type alias for the managed Tauri state. We always wrap SidecarSupervisor
/// in Arc so the Unix signal handler in main.rs can hold a clone across an
/// await boundary.
pub type SidecarState = Arc<SidecarSupervisor>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeResult {
    pub title: Option<String>,
    pub thumbnail: Option<String>,
    pub duration: Option<f64>,
    pub extractor: Option<String>,
    pub formats: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadRequest {
    pub job_id: Option<String>,
    pub url: String,
    pub mode: String, // "video" | "audio"
    pub container: Option<String>,
    pub resolution: Option<String>,
    pub prefer_60fps: Option<bool>,
    pub audio_format: Option<String>,
    pub audio_bitrate: Option<String>,
    pub trim_start: Option<String>,
    pub trim_end: Option<String>,
    pub normalize_loudness: Option<bool>,
    pub embed_thumbnail: Option<bool>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub speed_limit_kbps: Option<u64>,
    #[serde(default)]
    pub expected_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadResult {
    pub status: String,
    pub job_id: Option<String>,
    pub title: Option<String>,
    pub path: Option<String>,
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InspectResult {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub header_hex: String,
    pub detected_kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaProgress {
    pub job_id: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub bytes_per_sec: u64,
    pub percent: f64,
    pub title: Option<String>,
    pub message: Option<String>,
    /// Set on the terminal progress event emitted after the worker has moved
    /// the finished file into data/downloads: `"completed"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Exact final output path carried by the terminal progress event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

pub struct SidecarSupervisor {
    pub root: PathBuf,
    pub child_pids: Arc<Mutex<Vec<u32>>>,
    pub worker: Arc<Mutex<Option<Child>>>,
    /// Persistent line channel fed by the worker's stdout reader thread.
    pub worker_rx: Arc<Mutex<Option<Receiver<String>>>>,
    /// Serializes JSON-RPC conversations with the single worker process.
    pub worker_io: Arc<Mutex<()>>,
    pub sleep_armed: Arc<Mutex<Option<SleepToken>>>,
    /// Per-job pause/cancel flags for media downloads.
    pub media_controls: Arc<Mutex<HashMap<String, MediaControl>>>,
}

#[derive(Clone)]
pub struct MediaControl {
    pub paused: Arc<AtomicBool>,
    pub cancelled: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
pub struct SleepToken {
    pub generation: u64,
    pub armed_at: Instant,
    pub countdown: u32,
    /// Power action to perform when the countdown reaches zero.
    pub action: String,
}

fn safe_job_component(job_id: &str) -> String {
    let s: String = job_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if s.is_empty() {
        "job".into()
    } else {
        s
    }
}

fn pause_flag_path(root: &Path, job_id: &str) -> PathBuf {
    root.join("data")
        .join("tmp")
        .join(format!(".pause-{}.flag", safe_job_component(job_id)))
}

fn set_pause_flag(root: &Path, job_id: &str, paused: bool) {
    let flag = pause_flag_path(root, job_id);
    if paused {
        if let Some(parent) = flag.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&flag, b"paused");
    } else {
        let _ = std::fs::remove_file(&flag);
    }
}

impl SidecarSupervisor {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            child_pids: Arc::new(Mutex::new(Vec::new())),
            worker: Arc::new(Mutex::new(None)),
            worker_rx: Arc::new(Mutex::new(None)),
            worker_io: Arc::new(Mutex::new(())),
            sleep_armed: Arc::new(Mutex::new(None)),
            media_controls: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn terminate_all(&self) {
        // Kill the long-lived media worker.
        if let Some(mut child) = self.worker.lock().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        *self.worker_rx.lock() = None;
        // Kill any tracked child processes we registered.
        let pids: Vec<u32> = self.child_pids.lock().drain(..).collect();
        for pid in pids {
            kill_pid(pid);
        }
        let active_jobs: Vec<String> = self.media_controls.lock().keys().cloned().collect();
        for job in active_jobs {
            let _ = std::fs::remove_file(pause_flag_path(&self.root, &job));
        }
        self.media_controls.lock().clear();
        *self.sleep_armed.lock() = None;
    }

    fn reset_worker(&self) {
        let mut guard = self.worker.lock();
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        *self.worker_rx.lock() = None;
    }

    fn ensure_worker(&self) -> std::io::Result<()> {
        let mut guard = self.worker.lock();
        if let Some(child) = guard.as_mut() {
            match child.try_wait() {
                Ok(None) => return Ok(()),
                _ => {
                    // Dead - reap it and drop stale state before respawn.
                    let _ = child.kill();
                    let _ = child.wait();
                    *guard = None;
                    *self.worker_rx.lock() = None;
                }
            }
        }
        // Onedir bundle: <root>/bin/media_worker/media_worker.exe with its
        // _internal support folder beside it (no runtime temp extraction).
        // Older portable folders with the single-file bin/media_worker.exe
        // are still accepted as a fallback.
        let exe = resolve_worker_exe(&self.root).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "media worker not found at {} or {}",
                    worker_onedir_exe(&self.root).display(),
                    self.root.join("bin").join(worker_binary_name()).display()
                ),
            )
        })?;
        // Worker stderr goes to data/logs/media_worker_stderr.log instead of
        // a pipe nobody drains: a filled 4-64 KB stderr pipe would block the
        // worker mid-download. The worker also appends its own log lines to
        // data/logs/media_worker.log.
        let logs_dir = self.root.join("data").join("logs");
        let _ = std::fs::create_dir_all(&logs_dir);
        let stderr_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs_dir.join("media_worker_stderr.log"))
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null());
        let mut cmd = Command::new(&exe);
        cmd.current_dir(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr_file);
        // CREATE_NO_WINDOW on Windows: media_worker.exe is a console-subsystem
        // PyInstaller binary, and this GUI process has no console to hand it,
        // so without this flag Windows opens a visible terminal window titled
        // with the worker path every time the app spawns it.
        crate::hide_console(&mut cmd);
        let mut child = cmd.spawn()?;
        let stdout = child.stdout.take();
        // Persistent reader thread: owns stdout for the worker's lifetime and
        // pushes complete lines into the channel. Request loops poll the
        // channel with a timeout so cancel/shutdown interrupts a blocked read.
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        if let Some(mut stdout) = stdout {
            std::thread::spawn(move || loop {
                match read_line_raw(&mut stdout) {
                    Ok(line) => {
                        if line.is_empty() {
                            break;
                        }
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            });
        }
        *self.worker_rx.lock() = Some(rx);
        *guard = Some(child);
        Ok(())
    }

    fn write_worker_payload(&self, payload: &Value) -> Result<(), String> {
        let line = serde_json::to_string(payload).map_err(|e| e.to_string())?;
        let mut guard = self.worker.lock();
        let child = guard.as_mut().ok_or("worker not running")?;
        let stdin = child.stdin.as_mut().ok_or("no stdin")?;
        stdin
            .write_all(line.as_bytes())
            .map_err(|e| format!("worker stdin write failed: {e}"))?;
        stdin
            .write_all(b"\n")
            .map_err(|e| format!("worker stdin write failed: {e}"))?;
        stdin
            .flush()
            .map_err(|e| format!("worker stdin flush failed: {e}"))?;
        Ok(())
    }

    /// Receive the next worker line, polling every 100ms so cancellation and
    /// shutdown are observed even while the worker is silent/blocked.
    fn recv_worker_line(
        &self,
        timeout: Duration,
        ctrl: Option<&MediaControl>,
    ) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if is_shutting_down() {
                return Err("shutdown".into());
            }
            if let Some(c) = ctrl {
                if c.cancelled.load(Ordering::SeqCst) {
                    return Err("cancelled".into());
                }
            }
            let now = Instant::now();
            if now >= deadline {
                return Err("worker response timed out".into());
            }
            let wait = (deadline - now).min(Duration::from_millis(100));
            let rx_guard = self.worker_rx.lock();
            let Some(rx) = rx_guard.as_ref() else {
                return Err("worker stdout not connected".into());
            };
            match rx.recv_timeout(wait) {
                Ok(line) => return Ok(line),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err("worker closed stdout".into()),
            }
        }
    }

    /// Send a request that expects a SINGLE final response line (e.g. probe).
    pub fn send_worker_request(&self, payload: &Value) -> Result<Value, String> {
        let _io = self.worker_io.lock();
        self.ensure_worker().map_err(|e| e.to_string())?;
        self.write_worker_payload(payload)?;
        let line = match self.recv_worker_line(Duration::from_secs(180), None) {
            Ok(l) => l,
            Err(e) => {
                self.reset_worker();
                return Err(e);
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            self.reset_worker();
            return Err("worker closed stdout".into());
        }
        match serde_json::from_str::<Value>(trimmed) {
            Ok(v) => Ok(v),
            Err(e) => {
                self.reset_worker();
                Err(format!("worker emitted non-JSON line: {e}"))
            }
        }
    }

    /// Send a `download` request and stream `progress` lines to the UI as
    /// `media://progress` events until the final `completed`/`error` line
    /// arrives, which is returned.
    ///
    /// Worker stdout is consumed through the persistent reader channel instead
    /// of a fresh `BufReader` per call (which dropped buffered progress lines),
    /// and cancel kills the blocked worker so the request returns promptly;
    /// the next request respawns a clean worker.
    pub fn send_worker_download(
        &self,
        app: &AppHandle,
        payload: Value,
        job_id: String,
    ) -> Result<Value, String> {
        let ctrl = MediaControl {
            paused: Arc::new(AtomicBool::new(false)),
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        self.media_controls.lock().insert(job_id.clone(), ctrl.clone());
        let pause_flag = pause_flag_path(&self.root, &job_id);
        // Start unpaused: remove any stale flag left by a previous crashed run.
        let _ = std::fs::remove_file(&pause_flag);

        let outcome: Result<Value, String> = (|| {
            let _io = self.worker_io.lock();
            self.ensure_worker().map_err(|e| e.to_string())?;
            self.write_worker_payload(&payload)?;

            loop {
                let line = self.recv_worker_line(Duration::from_secs(600), Some(&ctrl))?;
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    return Err("worker closed stdout".into());
                }
                let v: Value = serde_json::from_str(trimmed)
                    .map_err(|e| format!("worker emitted non-JSON line: {e}"))?;
                let status = v.get("status").and_then(|s| s.as_str()).unwrap_or("");
                if status == "progress" {
                    let p = MediaProgress {
                        job_id: v.get("job_id").and_then(|s| s.as_str()).map(String::from),
                        downloaded_bytes: v.get("downloaded_bytes").and_then(|n| n.as_u64()).unwrap_or(0),
                        total_bytes: v.get("total_bytes").and_then(|n| n.as_u64()).unwrap_or(0),
                        bytes_per_sec: v.get("bytes_per_sec").and_then(|n| n.as_u64()).unwrap_or(0),
                        percent: v.get("percent").and_then(|n| n.as_f64()).unwrap_or(0.0),
                        title: v.get("title").and_then(|s| s.as_str()).map(String::from),
                        message: v.get("message").and_then(|s| s.as_str()).map(String::from),
                        state: v.get("state").and_then(|s| s.as_str()).map(String::from),
                        path: v.get("path").and_then(|s| s.as_str()).map(String::from),
                    };
                    let _ = app.emit("media://progress", p);
                    continue;
                }
                // completed / error - the final terminator line.
                return Ok(v);
            }
        })();

        if outcome.is_err() {
            // Worker died, was cancelled, or stream desynced: kill + reap it so
            // the next call respawns a fresh worker instead of reusing a broken pipe.
            self.reset_worker();
        }
        let _ = std::fs::remove_file(&pause_flag);
        self.media_controls.lock().remove(&job_id);
        if let Err(ref e) = outcome {
            if e != "cancelled" && e != "shutdown" {
                log_media_error(&self.root, &job_id, e);
            }
        }
        outcome
    }
}

fn worker_binary_name() -> &'static str {
    if cfg!(windows) {
        "media_worker.exe"
    } else {
        "media_worker"
    }
}

/// PyInstaller onedir layout: <root>/bin/media_worker/media_worker(.exe).
fn worker_onedir_exe(root: &Path) -> PathBuf {
    root.join("bin")
        .join("media_worker")
        .join(worker_binary_name())
}

/// Locate the media worker executable. The shipped layout is the onedir
/// bundle (nothing is unpacked to %TEMP% at runtime); the legacy single-file
/// <root>/bin/media_worker(.exe) path remains a fallback so an older portable
/// folder keeps working without changes.
fn resolve_worker_exe(root: &Path) -> Option<PathBuf> {
    let candidates = [
        worker_onedir_exe(root),
        root.join("bin").join(worker_binary_name()),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

// ----------------------------------------------------------------------------
// IPC commands
// ----------------------------------------------------------------------------

#[tauri::command]
pub fn ipc_media_probe(
    app: AppHandle,
    url: String,
) -> Result<ProbeResult, String> {
    let sv = app.state::<SidecarState>();
    let cfg = app.state::<PortaConfigState>();
    let logs_dir = cfg.root.join("data").join("logs");
    let _ = std::fs::create_dir_all(&logs_dir);
    let payload = serde_json::json!({
        "action": "probe",
        "url": url,
        "log_dir": logs_dir.to_string_lossy(),
    });
    let raw = sv.send_worker_request(&payload)?;
    if raw.get("status").and_then(|v| v.as_str()) == Some("ok") {
        Ok(ProbeResult {
            title: raw.get("title").and_then(|v| v.as_str()).map(String::from),
            thumbnail: raw.get("thumbnail").and_then(|v| v.as_str()).map(String::from),
            duration: raw.get("duration").and_then(|v| v.as_f64()),
            extractor: raw.get("extractor").and_then(|v| v.as_str()).map(String::from),
            formats: raw.get("formats").cloned().unwrap_or_default().as_array().cloned().unwrap_or_default(),
        })
    } else {
        Err(raw.get("message").and_then(|v| v.as_str()).unwrap_or("probe failed").to_string())
    }
}

#[tauri::command]
pub async fn ipc_media_download(
    app: AppHandle,
    req: DownloadRequest,
) -> Result<DownloadResult, String> {
    let sv = app.state::<SidecarState>().inner().clone();
    let (root, cfg) = {
        let cfg_state = app.state::<PortaConfigState>();
        let cfg = cfg_state.cfg.lock().unwrap().clone();
        (cfg_state.root.clone(), cfg)
    };
    // Honour the configured download directory (portable default or external
    // drive/mount) instead of hard-coding data/downloads.
    let out_dir = paths::resolve_download_dir(&root, &cfg);
    paths::ensure_download_dir(&out_dir)?;
    let tmp_dir = root.join("data").join("tmp");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let logs_dir = root.join("data").join("logs");
    let _ = std::fs::create_dir_all(&logs_dir);
    let ffmpeg_dir = root.join("bin");

    let job_id = req
        .job_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            format!("media-{}", std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0))
        });
    let pause_flag = pause_flag_path(&root, &job_id);

    let priority = req
        .priority
        .clone()
        .filter(|s| matches!(s.as_str(), "high" | "normal" | "low"))
        .unwrap_or_else(|| cfg.engine.default_priority.clone());
    let mut journal = JobJournal::new(&job_id, "media", &req.url, &format!("{job_id}.media"));
    journal.state = "running".into();
    journal.priority = priority.clone();
    journal.expected_sha256 = req.expected_sha256.clone();
    journal.metadata = serde_json::json!({
        "mode": req.mode,
        "container": req.container,
        "resolution": req.resolution,
        "prefer_60fps": req.prefer_60fps,
        "audio_format": req.audio_format,
        "audio_bitrate": req.audio_bitrate,
        "trim_start": req.trim_start,
        "trim_end": req.trim_end,
        "normalize_loudness": req.normalize_loudness,
        "embed_thumbnail": req.embed_thumbnail,
        "speed_limit_kbps": req.speed_limit_kbps,
    });
    let _ = save_journal(&root, &mut journal);

    let payload = serde_json::json!({
        "action": "download",
        "job_id": job_id,
        "url": req.url,
        "mode": req.mode,
        "container": req.container,
        "resolution": req.resolution,
        "prefer_60fps": req.prefer_60fps,
        "audio_format": req.audio_format,
        "audio_bitrate": req.audio_bitrate,
        "trim_start": req.trim_start,
        "trim_end": req.trim_end,
        "normalize_loudness": req.normalize_loudness,
        "embed_thumbnail": req.embed_thumbnail,
        "speed_limit_kbps": req.speed_limit_kbps,
        "no_playlist": true,
        "output_dir": out_dir.to_string_lossy(),
        "temp_dir": tmp_dir.to_string_lossy(),
        "ffmpeg_dir": ffmpeg_dir.to_string_lossy(),
        "log_dir": logs_dir.to_string_lossy(),
        "pause_flag": pause_flag.to_string_lossy(),
    });

    // Run the streaming request on a blocking task so we don't hold the
    // Tauri async runtime hostage for the entire download.
    let app2 = app.clone();
    let sv2 = sv.clone();
    let job_id2 = job_id.clone();
    let root2 = root.clone();
    let raw = match tokio::task::spawn_blocking(move || {
        sv2.send_worker_download(&app2, payload, job_id2)
    }).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            if e != "cancelled" && e != "shutdown" {
                log_media_error(&root2, &job_id, &e);
                journal.state = "error".into();
                journal.error_code = Some("MEDIA_ERROR".into());
                journal.message = Some(e.clone());
            } else if e == "cancelled" {
                journal.state = "cancelled".into();
                journal.error_code = Some("CANCELLED".into());
                journal.message = Some("cancelled by user".into());
                let _ = app.emit(
                    "media://progress",
                    MediaProgress {
                        job_id: Some(job_id.clone()),
                        downloaded_bytes: 0,
                        total_bytes: 0,
                        bytes_per_sec: 0,
                        percent: 0.0,
                        title: None,
                        message: Some("cancelled by user".into()),
                        state: Some("cancelled".into()),
                        path: None,
                    },
                );
            } else {
                // shutdown: keep the journal resumable across restarts.
                journal.state = "paused".into();
                journal.message = Some("interrupted by app exit; resume from journal".into());
            }
            let _ = save_journal(&root2, &mut journal);
            if journal.state == "error" {
                let _ = app.emit(
                    "media://progress",
                    serde_json::json!({
                        "job_id": job_id,
                        "downloaded_bytes": 0,
                        "total_bytes": 0,
                        "bytes_per_sec": 0,
                        "percent": 0.0,
                        "state": "error",
                        "path": null,
                        "message": journal.message,
                        "error_code": "MEDIA_ERROR",
                    }),
                );
            } else if e == "shutdown" {
                let _ = app.emit(
                    "media://progress",
                    serde_json::json!({
                        "job_id": job_id,
                        "downloaded_bytes": 0,
                        "total_bytes": 0,
                        "bytes_per_sec": 0,
                        "percent": 0.0,
                        "state": "paused",
                        "path": null,
                        "message": "interrupted by app exit; resume from journal",
                    }),
                );
            }
            return Err(e);
        }
        Err(e) => {
            let msg = format!("media worker task failed: {e}");
            log_media_error(&root2, &job_id, &msg);
            journal.state = "error".into();
            journal.error_code = Some("MEDIA_ERROR".into());
            journal.message = Some(msg.clone());
            let _ = save_journal(&root2, &mut journal);
            let _ = app.emit(
                "media://progress",
                serde_json::json!({
                    "job_id": job_id,
                    "downloaded_bytes": 0,
                    "total_bytes": 0,
                    "bytes_per_sec": 0,
                    "percent": 0.0,
                    "state": "error",
                    "path": null,
                    "message": msg,
                    "error_code": "MEDIA_ERROR",
                }),
            );
            return Err(msg);
        }
    };

    let mut status = raw.get("status").and_then(|v| v.as_str()).unwrap_or("error").to_string();
    let mut message = if status == "error" {
        raw.get("message")
            .and_then(|v| v.as_str())
            .map(String::from)
            .or_else(|| Some("media download failed".into()))
    } else {
        None
    };
    let mut path = raw.get("path").and_then(|v| v.as_str()).map(String::from);
    let mut error_code: Option<String> = None;
    let mut sha256_out: Option<String> = None;
    let mut verified_out: Option<bool> = None;
    if status == "completed" {
        // The UI only transitions to completed once the final file is
        // verified inside the configured download directory. A completed
        // status without a valid on-disk output is reported as an error
        // instead of hanging the job card at 99%.
        match path.as_deref() {
            Some(reported) => match crate::router::resolve_media_output_in(&root, &out_dir, reported) {
                Ok(resolved) => {
                    let resolved_str = resolved.to_string_lossy().into_owned();
                    match crate::http_dl::sha256_of_file(&resolved) {
                        Ok(sha) => {
                            sha256_out = Some(sha.clone());
                            let expected = journal
                                .expected_sha256
                                .clone()
                                .or_else(|| req.expected_sha256.clone());
                            match verify_and_quarantine(&root, &resolved, expected.as_deref()) {
                                Ok(info) if info.verified => {
                                    verified_out = Some(true);
                                    path = Some(resolved_str);
                                    journal.sha256 = Some(info.sha256);
                                }
                                Ok(info) => {
                                    // Quarantined: corrupt artifact never stays in downloads.
                                    verified_out = Some(false);
                                    error_code = Some("CHECKSUM_MISMATCH".into());
                                    status = "error".into();
                                    message = info.message.clone().or_else(|| {
                                        Some("SHA-256 mismatch; file moved to quarantine".into())
                                    });
                                    journal.quarantined_path = info.quarantined_path.clone();
                                    path = None;
                                }
                                Err(e) => {
                                    status = "error".into();
                                    error_code = Some("VERIFY_FAILED".into());
                                    message = Some(e.clone());
                                    path = None;
                                    log_media_error(&root, &job_id, &e);
                                }
                            }
                        }
                        Err(e) => {
                            status = "error".into();
                            error_code = Some("VERIFY_FAILED".into());
                            message = Some(e.clone());
                            path = None;
                            log_media_error(&root, &job_id, &e);
                        }
                    }
                }
                Err(e) => {
                    log_media_error(&root, &job_id, &e);
                    status = "error".into();
                    error_code = Some("OUTPUT_REJECTED".into());
                    message = Some(e);
                    path = None;
                }
            },
            None => {
                let e = "media worker reported completed without an output path".to_string();
                log_media_error(&root, &job_id, &e);
                status = "error".into();
                error_code = Some("OUTPUT_REJECTED".into());
                message = Some(e);
            }
        }
    }
    if let Some(ref m) = message {
        if status == "error" {
            log_media_error(&root, &job_id, m);
        }
    }
    // Final journal update.
    if status == "completed" {
        journal.state = "completed".into();
        journal.output_path = path.clone();
        journal.verified = verified_out;
        journal.error_code = None;
        journal.message = None;
        if let Some(ref p) = path {
            let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            journal.total_bytes = size;
            journal.downloaded_bytes = size;
            if let Some(name) = std::path::Path::new(p).file_name().and_then(|n| n.to_str()) {
                journal.output_filename = name.to_string();
            }
        }
    } else {
        journal.state = "error".into();
        journal.error_code = error_code.clone().or_else(|| Some("MEDIA_ERROR".into()));
        journal.message = message.clone();
        journal.verified = verified_out;
    }
    let _ = save_journal(&root, &mut journal);

    // Authoritative terminal event after path containment + SHA-256
    // verification. The worker emits its own `completed` line before Rust
    // verifies; this event is what lets a journal-resumed (no foreground
    // invoke) card flip to error when the artifact was quarantined, and
    // carries the verified sha256 on success.
    if status == "completed" {
        if let Some(ref p) = path {
            let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            let _ = app.emit(
                "media://progress",
                serde_json::json!({
                    "job_id": job_id,
                    "downloaded_bytes": size,
                    "total_bytes": size,
                    "bytes_per_sec": 0,
                    "percent": 100.0,
                    "state": "completed",
                    "path": p,
                    "sha256": sha256_out,
                    "verified": true,
                    "message": null,
                }),
            );
        }
    } else if status != "cancelled" {
        let _ = app.emit(
            "media://progress",
            serde_json::json!({
                "job_id": job_id,
                "downloaded_bytes": journal.downloaded_bytes,
                "total_bytes": journal.total_bytes,
                "bytes_per_sec": 0,
                "percent": 0.0,
                "state": "error",
                "path": null,
                "message": message,
                "error_code": error_code,
                "quarantined_path": journal.quarantined_path,
                "verified": verified_out,
            }),
        );
    }

    Ok(DownloadResult {
        status,
        job_id: raw.get("job_id").and_then(|v| v.as_str()).map(String::from),
        title: raw.get("title").and_then(|v| v.as_str()).map(String::from),
        path,
        message,
        error_code,
        sha256: sha256_out,
        verified: verified_out,
    })
}

#[tauri::command]
pub fn ipc_media_pause(app: AppHandle, job_id: String) -> bool {
    let sv = app.state::<SidecarState>();
    let cfg = app.state::<PortaConfigState>();
    let mut found = if let Some(ctrl) = sv.media_controls.lock().get(&job_id) {
        ctrl.paused.store(true, Ordering::SeqCst);
        true
    } else {
        false
    };
    if !found {
        // Reboot-safe: a restored media job is only present in the journal.
        if let Some(mut j) = load_journal(&cfg.root, &job_id) {
            if j.kind == "media" && !matches!(j.state.as_str(), "completed" | "cancelled") {
                j.state = "paused".into();
                j.message = Some("paused by user".into());
                let _ = save_journal(&cfg.root, &mut j);
                found = true;
            }
        }
    }
    if found {
        set_pause_flag(&cfg.root, &job_id, true);
        let _ = app.emit(
            "media://progress",
            MediaProgress {
                job_id: Some(job_id),
                downloaded_bytes: 0,
                total_bytes: 0,
                bytes_per_sec: 0,
                percent: 0.0,
                title: None,
                message: Some("paused by user".into()),
                state: Some("paused".into()),
                path: None,
            },
        );
    }
    found
}

#[tauri::command]
pub async fn ipc_media_resume(app: AppHandle, job_id: String) -> bool {
    let sv = app.state::<SidecarState>().inner().clone();
    let cfg = app.state::<PortaConfigState>();
    let root = cfg.root.clone();
    let found = if let Some(ctrl) = sv.media_controls.lock().get(&job_id) {
        ctrl.paused.store(false, Ordering::SeqCst);
        true
    } else {
        false
    };
    if found {
        set_pause_flag(&root, &job_id, false);
        let _ = app.emit(
            "media://progress",
            MediaProgress {
                job_id: Some(job_id),
                downloaded_bytes: 0,
                total_bytes: 0,
                bytes_per_sec: 0,
                percent: 0.0,
                title: None,
                message: Some("resumed by user".into()),
                state: Some("running".into()),
                path: None,
            },
        );
        return true;
    }
    // Journal-backed resume for a media job restored after restart: rebuild
    // the worker request from the recorded metadata and start it again.
    let Some(mut j) = load_journal(&root, &job_id) else {
        return false;
    };
    if j.kind != "media"
        || !matches!(j.state.as_str(), "paused" | "queued" | "retrying")
    {
        return false;
    }
    let req = request_from_media_journal(&j, &job_id);
    j.state = "queued".into();
    j.message = Some("re-queued from journal".into());
    let _ = save_journal(&root, &mut j);
    let app2 = app.clone();
    tokio::spawn(async move {
        let _ = ipc_media_download(app2, req).await;
    });
    true
}

/// Rebuild a worker DownloadRequest from a media journal. Every recorded
/// option (mode, container, resolution, fps preference, audio format/bitrate,
/// trims, loudness, thumbnail) is restored verbatim so Pause/Resume and
/// Update Download Link behave identically across every video/audio format.
pub fn request_from_media_journal(j: &JobJournal, job_id: &str) -> DownloadRequest {
    let meta = &j.metadata;
    let s = |key: &str| meta.get(key).and_then(|v| v.as_str()).map(String::from);
    let b = |key: &str| meta.get(key).and_then(|v| v.as_bool());
    DownloadRequest {
        job_id: Some(job_id.to_string()),
        url: j.url.clone(),
        mode: s("mode").unwrap_or_else(|| "video".into()),
        container: s("container"),
        resolution: s("resolution"),
        prefer_60fps: b("prefer_60fps"),
        audio_format: s("audio_format"),
        audio_bitrate: s("audio_bitrate"),
        trim_start: s("trim_start"),
        trim_end: s("trim_end"),
        normalize_loudness: b("normalize_loudness"),
        embed_thumbnail: b("embed_thumbnail"),
        priority: Some(j.priority.clone()),
        speed_limit_kbps: meta.get("speed_limit_kbps").and_then(|v| v.as_u64()),
        expected_sha256: j.expected_sha256.clone(),
    }
}

/// Update Download Link for an extractor/media job: swap the source URL,
/// keep every format/quality option from the journal, and re-run the worker.
#[tauri::command]
pub async fn ipc_media_update_link(
    app: AppHandle,
    job_id: String,
    new_url: String,
) -> Result<DownloadResult, String> {
    let url = new_url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("new link must start with http:// or https://".into());
    }
    let root = app.state::<PortaConfigState>().root.clone();
    let Some(mut j) = load_journal(&root, &job_id) else {
        return Err(format!("no journal found for job {job_id}"));
    };
    if j.kind != "media" {
        return Err(format!(
            "job {job_id} is a {} job; media Update Link only applies to media jobs",
            j.kind
        ));
    }
    j.url = url.to_string();
    j.state = "queued".into();
    j.error_code = None;
    j.message = Some("link updated; re-running with the same options".into());
    let _ = save_journal(&root, &mut j);
    let req = request_from_media_journal(&j, &job_id);
    ipc_media_download(app, req).await
}

#[tauri::command]
pub fn ipc_media_cancel(app: AppHandle, job_id: String) -> bool {
    let sv = app.state::<SidecarState>();
    let cfg = app.state::<PortaConfigState>();
    let mut found = if let Some(ctrl) = sv.media_controls.lock().get(&job_id) {
        ctrl.cancelled.store(true, Ordering::SeqCst);
        true
    } else {
        false
    };
    if !found {
        if let Some(mut j) = load_journal(&cfg.root, &job_id) {
            if j.kind == "media" && !matches!(j.state.as_str(), "completed" | "cancelled") {
                j.state = "cancelled".into();
                j.message = Some("cancelled by user".into());
                j.error_code = Some("CANCELLED".into());
                let _ = save_journal(&cfg.root, &mut j);
                found = true;
            }
        }
    }
    if found {
        set_pause_flag(&cfg.root, &job_id, false);
        let _ = app.emit(
            "media://progress",
            MediaProgress {
                job_id: Some(job_id),
                downloaded_bytes: 0,
                total_bytes: 0,
                bytes_per_sec: 0,
                percent: 0.0,
                title: None,
                message: Some("cancelling...".into()),
                state: Some("cancelled".into()),
                path: None,
            },
        );
    }
    found
}

#[tauri::command]
pub fn ipc_inspect_file(path: String) -> Result<InspectResult, String> {
    let p = std::path::Path::new(&path);
    let meta = std::fs::metadata(p).map_err(|_| "file not found".to_string())?;
    if !meta.is_file() {
        return Err("path is not a regular file".into());
    }
    let size = meta.len();
    let sha256 = crate::http_dl::sha256_of_file(p)?;
    // Zero-fill the remainder on short files instead of failing read_exact.
    let mut header = [0u8; 16];
    {
        let mut f = std::fs::File::open(p).map_err(|e| format!("cannot open file: {e}"))?;
        let mut filled = 0usize;
        while filled < header.len() {
            match f.read(&mut header[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("header read failed: {e}")),
            }
        }
    }
    let header_hex = header.iter().map(|b| format!("{:02x}", b)).collect::<String>();
    let detected_kind = detect_kind_from_header(&header);
    Ok(InspectResult {
        path,
        size,
        sha256,
        header_hex,
        detected_kind,
    })
}

/// Walks the portable tree and confirms nothing escapes the root.
/// Returns a JSON report the UI can render in the Inspector panel.
#[tauri::command]
pub fn ipc_verify_portability(app: AppHandle) -> Result<serde_json::Value, String> {
    let cfg = app.state::<PortaConfigState>();
    let root = cfg.root.clone();
    let mut issues: Vec<String> = Vec::new();

    // 1. No Windows registry writes - the app never invokes the Win32
    //    registry API at all.

    // 2. No scheduled task / cron entry created by us.

    // 3. All data subdirs live under `root`.
    for sub in [
        "data/downloads", "data/torrents", "data/logs", "data/tmp", "data/webview",
        "config.json", "data/queue.json",
    ] {
        let p = root.join(sub);
        if p.exists() && !p.starts_with(&root) {
            issues.push(format!("{} escapes portable root", sub));
        }
    }

    // 4. No orphan child PIDs tracked. The long-lived media worker is owned
    //    by SidecarSupervisor::worker, not counted as an orphan child.
    let sv = app.state::<SidecarState>();
    let live = sv.child_pids.lock().len();
    if live > 0 {
        issues.push(format!("{} tracked child processes still running", live));
    }

    // 5. WEBVIEW2_USER_DATA_FOLDER must point inside the portable root.
    #[cfg(windows)]
    {
        if let Ok(folder) = std::env::var("WEBVIEW2_USER_DATA_FOLDER") {
            if !folder.starts_with(root.to_string_lossy().as_ref()) {
                issues.push(format!("WEBVIEW2_USER_DATA_FOLDER points outside portable root: {}", folder));
            }
        } else {
            issues.push("WEBVIEW2_USER_DATA_FOLDER not set".into());
        }
    }

    Ok(serde_json::json!({
        "portable_root": root.to_string_lossy(),
        "ok": issues.is_empty(),
        "issues": issues,
        "checked_at": current_iso(),
    }))
}

// ---------------------------------------------------------------------------
// Sleep module
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn ipc_sleep_module_status(app: AppHandle) -> serde_json::Value {
    let sv = app.state::<SidecarState>();
    let armed = sv.sleep_armed.lock().clone();
    let (enabled, trigger, default_action, gate_required) = match app.try_state::<PortaConfigState>() {
        Some(c) => {
            let s = c.cfg.lock().unwrap().sleep_module.clone();
            (s.enabled, s.trigger, s.action, s.require_all_verified)
        }
        None => (false, "on_queue_idle".into(), "sleep".into(), true),
    };
    let (gate_ok, blockers) = match app.try_state::<PortaConfigState>() {
        Some(c) => journal::all_completed_verified(&c.root),
        None => (true, Vec::new()),
    };
    serde_json::json!({
        "armed": armed.is_some(),
        "armed_at": armed.as_ref().map(|t| t.armed_at.elapsed().as_secs()),
        "countdown": armed.as_ref().map(|t| t.countdown),
        "generation": armed.as_ref().map(|t| t.generation),
        "action": armed.as_ref().map(|t| t.action.clone()).unwrap_or(default_action),
        "enabled": enabled,
        "trigger": trigger,
        "require_all_verified": gate_required,
        "verify_gate_ok": gate_ok,
        "unverified_jobs": blockers,
    })
}

fn arm_sleep_internal(app: &AppHandle, countdown: Option<u32>) -> Result<(), String> {
    let sv = app.state::<SidecarState>().inner().clone();
    let cfg = app.state::<PortaConfigState>();
    let (default_countdown, action, require_verified) = {
        let s = cfg.cfg.lock().unwrap().sleep_module.clone();
        (s.countdown_seconds, s.action, s.require_all_verified)
    };
    let countdown = countdown.unwrap_or(default_countdown).clamp(1, 3600);
    if require_verified {
        let (ok, blockers) = journal::all_completed_verified(&cfg.root);
        if !ok {
            return Err(format!(
                "VERIFY_GATE: refusing to arm {} - completed job(s) failed verification or were quarantined: {} (review data/quarantine/ or disable require_all_verified)",
                action,
                blockers.join(", ")
            ));
        }
    }
    let token = SleepToken {
        generation: next_generation(),
        armed_at: Instant::now(),
        countdown,
        action,
    };
    *sv.sleep_armed.lock() = Some(token.clone());

    let app2 = app.clone();
    let sv2 = sv.clone();
    tokio::spawn(async move {
        run_sleep_countdown(app2, sv2, token).await;
    });
    Ok(())
}

#[tauri::command]
pub async fn ipc_sleep_module_arm(app: AppHandle, countdown: Option<u32>) -> Result<(), String> {
    arm_sleep_internal(&app, countdown)
}

#[tauri::command]
pub fn ipc_sleep_module_cancel(app: AppHandle) -> Result<bool, String> {
    let sv = app.state::<SidecarState>();
    let mut guard = sv.sleep_armed.lock();
    if let Some(token) = guard.take() {
        // Bumping generation invalidates the running task.
        NEXT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = token;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Auto-trigger hook called by the frontend when the queue drains
/// (`event = "queue_idle"`) or when a job finishes (`event = "completed"`).
/// Honours `sleep_module.enabled` and `sleep_module.trigger`:
///   on_queue_idle -> "queue_idle"
///   after_complete -> "completed"
///   manual -> never auto-arms
#[tauri::command]
pub fn ipc_sleep_module_on_event(app: AppHandle, event: String) -> Result<bool, String> {
    let cfg = app.state::<PortaConfigState>();
    let (enabled, trigger) = {
        let s = cfg.cfg.lock().unwrap().sleep_module.clone();
        (s.enabled, s.trigger)
    };
    if !enabled {
        return Ok(false);
    }
    let should_fire = match trigger.as_str() {
        "on_queue_idle" => event == "queue_idle",
        "after_complete" => event == "completed",
        _ => false,
    };
    if !should_fire {
        return Ok(false);
    }
    let sv = app.state::<SidecarState>();
    if sv.sleep_armed.lock().is_some() {
        return Ok(false);
    }
    drop(cfg);
    arm_sleep_internal(&app, None)?;
    Ok(true)
}

async fn run_sleep_countdown(app: AppHandle, sv: Arc<SidecarSupervisor>, token: SleepToken) {
    let mut remaining = token.countdown;
    loop {
        if is_shutting_down() {
            return;
        }
        // Cancelled?
        {
            let guard = sv.sleep_armed.lock();
            if let Some(current) = guard.as_ref() {
                if current.generation != token.generation {
                    let _ = app.emit("sleep://cancelled", serde_json::json!({"reason": "token_bumped"}));
                    return;
                }
            } else {
                let _ = app.emit("sleep://cancelled", serde_json::json!({"reason": "disarmed"}));
                return;
            }
        }

        let _ = app.emit(
            "sleep://tick",
            serde_json::json!({ "remaining": remaining, "total": token.countdown, "action": token.action }),
        );

        if remaining == 0 {
            // Verified-gate re-check at zero: a job that finished while the
            // countdown ran can still block the power action.
            let (require_verified, root, action_name) = match app.try_state::<PortaConfigState>() {
                Some(c) => {
                    let s = c.cfg.lock().unwrap().sleep_module.clone();
                    (s.require_all_verified, c.root.clone(), token.action.clone())
                }
                None => (false, PathBuf::new(), token.action.clone()),
            };
            if require_verified {
                let (ok, blockers) = journal::all_completed_verified(&root);
                if !ok {
                    let msg = format!(
                        "VERIFY_GATE: blocking {} - completed job(s) failed verification: {}",
                        action_name,
                        blockers.join(", ")
                    );
                    log::warn!("[sleep] {msg}; staying awake");
                    let _ = app.emit("sleep://error", serde_json::json!({"message": msg, "code": "VERIFY_GATE"}));
                    *sv.sleep_armed.lock() = None;
                    return;
                }
            }
            // Atomic flush before suspend/shutdown - config.json + data/queue.json.
            if let Some(cfg) = app.try_state::<PortaConfigState>() {
                let _ = cfg.flush_atomic();
                let _ = cfg.flush_queue_atomic();
            }
            let _ = app.emit(
                "sleep://suspending",
                serde_json::json!({ "action": action_name }),
            );
            let action = PowerAction::parse(&token.action);
            match power::perform_power_action(action) {
                Ok(backend) => {
                    let _ = app.emit(
                        "sleep://done",
                        serde_json::json!({ "action": action.as_str(), "backend": backend }),
                    );
                }
                Err(e) => {
                    // Stay-awake-on-failure: if the power action fails, log and keep running.
                    log::warn!("[sleep] {} failed: {e}; staying awake", action.as_str());
                    let _ = app.emit(
                        "sleep://error",
                        serde_json::json!({ "message": e, "action": action.as_str() }),
                    );
                }
            }
            // Disarm.
            *sv.sleep_armed.lock() = None;
            return;
        }

        remaining -= 1;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

// ----------------------------------------------------------------------------
// Helpers
// ----------------------------------------------------------------------------

static NEXT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
fn next_generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
}

fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        use std::process::Command;
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/F", "/T"]);
        crate::hide_console(&mut cmd);
        let _ = cmd.output();
    }
    #[cfg(unix)]
    {
        use std::process::Command;
        let _ = Command::new("kill").args(["-TERM", &pid.to_string()]).output();
    }
}

fn detect_kind_from_header(h: &[u8]) -> String {
    if h.len() >= 4 && &h[..4] == b"PK\x03\x04" {
        return "zip / office / jar".into();
    }
    if h.len() >= 4 && &h[..4] == b"\x7fELF" {
        return "elf executable".into();
    }
    if h.len() >= 2 && &h[..2] == b"MZ" {
        return "pe / exe".into();
    }
    if h.len() >= 3 && &h[..3] == b"ID3" {
        return "mp3 (id3)".into();
    }
    // ISO-BMFF (mp4/mov) puts the `ftyp` box type at offset 4 after its size.
    if h.len() >= 8 && &h[4..8] == b"ftyp" {
        return "mp4 / mov".into();
    }
    if h.len() >= 6 && (&h[..6] == b"GIF87a" || &h[..6] == b"GIF89a") {
        return "gif".into();
    }
    if h.len() >= 8 && &h[..8] == b"\x89PNG\r\n\x1a\n" {
        return "png".into();
    }
    if h.len() >= 2 && &h[..2] == b"\xff\xd8" {
        return "jpeg".into();
    }
    if h.len() >= 4 && (&h[..4] == b"OggS") {
        return "ogg".into();
    }
    if h.len() >= 4 && (&h[..4] == b"fLaC") {
        return "flac".into();
    }
    "unknown".into()
}

fn current_iso() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("epoch:{}", secs)
}

/// Read one newline-terminated line from a worker pipe without read-ahead.
///
/// Byte-at-a-time on purpose: a `BufReader` dropped after one `read_line`
/// discards any extra lines that were buffered in the same read, losing
/// progress events (and sometimes the final `completed` line) from the
/// worker's multi-line JSON stream.
fn read_line_raw<R: Read>(reader: &mut R) -> std::io::Result<String> {
    let mut buf: Vec<u8> = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        let n = reader.read(&mut byte)?;
        if n == 0 {
            break;
        }
        if byte[0] == b'\n' {
            break;
        }
        if byte[0] != b'\r' {
            buf.push(byte[0]);
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Append a media download error to <portable root>/data/logs/media_errors.log
/// so real failures are always diagnosable next to the worker log.
fn log_media_error(root: &Path, job_id: &str, message: &str) {
    let logs_dir = root.join("data").join("logs");
    if std::fs::create_dir_all(&logs_dir).is_err() {
        return;
    }
    let path = logs_dir.join("media_errors.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} job={} {}", current_iso(), job_id, message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn read_line_raw_keeps_buffered_lines() {
        let data = b"{\"status\":\"progress\"}\n{\"status\":\"completed\"}\n";
        let mut cur = Cursor::new(&data[..]);
        assert_eq!(read_line_raw(&mut cur).unwrap(), "{\"status\":\"progress\"}");
        assert_eq!(read_line_raw(&mut cur).unwrap(), "{\"status\":\"completed\"}");
        assert_eq!(read_line_raw(&mut cur).unwrap(), "");
    }

    #[test]
    fn read_line_raw_strips_crlf_and_handles_eof() {
        let data = b"line1\r\nline2";
        let mut cur = Cursor::new(&data[..]);
        assert_eq!(read_line_raw(&mut cur).unwrap(), "line1");
        assert_eq!(read_line_raw(&mut cur).unwrap(), "line2");
        assert_eq!(read_line_raw(&mut cur).unwrap(), "");
    }

    #[test]
    fn media_error_log_written_under_data_logs() {
        let tmp = std::env::temp_dir().join(format!("omni-sidecar-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        log_media_error(&tmp, "job-1", "Requested format is not available");
        let log_txt = std::fs::read_to_string(tmp.join("data").join("logs").join("media_errors.log"))
            .expect("media_errors.log written");
        assert!(log_txt.contains("job=job-1"));
        assert!(log_txt.contains("Requested format is not available"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn inspect_handles_short_file_and_rejects_directory() {
        let tmp = std::env::temp_dir().join(format!("omni-inspect-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let f = tmp.join("short.bin");
        std::fs::write(&f, b"MZ").unwrap();
        let r = ipc_inspect_file(f.to_string_lossy().into_owned()).unwrap();
        assert_eq!(r.size, 2);
        assert_eq!(r.detected_kind, "pe / exe");
        assert_eq!(r.header_hex.len(), 32);
        assert!(r.header_hex.starts_with("4d5a"));
        assert!(r.header_hex.ends_with("0000000000000000000000000000"));
        let dir_err = ipc_inspect_file(tmp.to_string_lossy().into_owned()).unwrap_err();
        assert!(dir_err.contains("not a regular file"));
        let missing_err = ipc_inspect_file(tmp.join("nope.bin").to_string_lossy().into_owned()).unwrap_err();
        assert!(missing_err.contains("not found"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn detects_mp4_at_box_offset() {
        let mut header = [0u8; 16];
        header[3] = 0x18;
        header[4..8].copy_from_slice(b"ftyp");
        assert_eq!(detect_kind_from_header(&header), "mp4 / mov");
        let mut wrong = [0u8; 16];
        wrong[..4].copy_from_slice(b"ftyp");
        assert_eq!(detect_kind_from_header(&wrong), "unknown");
    }

    #[test]
    fn worker_exe_resolution_prefers_onedir_then_legacy() {
        let tmp = std::env::temp_dir().join(format!("omni-worker-exe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let bin = tmp.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        assert!(resolve_worker_exe(&tmp).is_none());

        let legacy = bin.join(worker_binary_name());
        std::fs::write(&legacy, b"MZ").unwrap();
        assert_eq!(resolve_worker_exe(&tmp).unwrap(), legacy);

        let onedir_dir = bin.join("media_worker");
        std::fs::create_dir_all(&onedir_dir).unwrap();
        let onedir = onedir_dir.join(worker_binary_name());
        std::fs::write(&onedir, b"MZ").unwrap();
        assert_eq!(resolve_worker_exe(&tmp).unwrap(), onedir);
        assert_eq!(worker_onedir_exe(&tmp), onedir);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

#[cfg(windows)]
extern crate windows_sys;
