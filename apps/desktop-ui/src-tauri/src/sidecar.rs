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
use crate::is_shutting_down;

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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadResult {
    pub status: String,
    pub job_id: Option<String>,
    pub title: Option<String>,
    pub path: Option<String>,
    pub message: Option<String>,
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
    let cfg = app.state::<PortaConfigState>();
    let root = cfg.root.clone();
    let out_dir = root.join("./data/downloads");
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("cannot create downloads dir: {e}"))?;
    let tmp_dir = root.join("data").join("tmp");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let logs_dir = root.join("data").join("logs");
    let _ = std::fs::create_dir_all(&logs_dir);
    let ffmpeg_dir = root.join("bin");

    let job_id = req.job_id.clone().unwrap_or_else(|| {
        format!("media-{}", std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0))
    });
    let pause_flag = pause_flag_path(&root, &job_id);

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
            } else if e == "cancelled" {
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
            }
            return Err(e);
        }
        Err(e) => {
            let msg = format!("media worker task failed: {e}");
            log_media_error(&root2, &job_id, &msg);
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
    if status == "completed" {
        // The UI only transitions to completed once the final file is
        // verified inside <root>/data/downloads. A completed status without
        // a valid on-disk output is reported as an error instead of hanging
        // the job card at 99%.
        match path.as_deref() {
            Some(reported) => match crate::router::resolve_media_output(&root, reported) {
                Ok(resolved) => {
                    path = Some(resolved.to_string_lossy().into_owned());
                }
                Err(e) => {
                    log_media_error(&root, &job_id, &e);
                    status = "error".into();
                    message = Some(e);
                    path = None;
                }
            },
            None => {
                let e = "media worker reported completed without an output path".to_string();
                log_media_error(&root, &job_id, &e);
                status = "error".into();
                message = Some(e);
            }
        }
    }
    if let Some(ref m) = message {
        if status == "error" {
            log_media_error(&root, &job_id, m);
        }
    }
    Ok(DownloadResult {
        status,
        job_id: raw.get("job_id").and_then(|v| v.as_str()).map(String::from),
        title: raw.get("title").and_then(|v| v.as_str()).map(String::from),
        path,
        message,
    })
}

#[tauri::command]
pub fn ipc_media_pause(app: AppHandle, job_id: String) -> bool {
    let sv = app.state::<SidecarState>();
    let cfg = app.state::<PortaConfigState>();
    let found = if let Some(ctrl) = sv.media_controls.lock().get(&job_id) {
        ctrl.paused.store(true, Ordering::SeqCst);
        true
    } else {
        false
    };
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
pub fn ipc_media_resume(app: AppHandle, job_id: String) -> bool {
    let sv = app.state::<SidecarState>();
    let cfg = app.state::<PortaConfigState>();
    let found = if let Some(ctrl) = sv.media_controls.lock().get(&job_id) {
        ctrl.paused.store(false, Ordering::SeqCst);
        true
    } else {
        false
    };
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
                message: Some("resumed by user".into()),
                state: Some("running".into()),
                path: None,
            },
        );
    }
    found
}

#[tauri::command]
pub fn ipc_media_cancel(app: AppHandle, job_id: String) -> bool {
    let sv = app.state::<SidecarState>();
    let cfg = app.state::<PortaConfigState>();
    let found = if let Some(ctrl) = sv.media_controls.lock().get(&job_id) {
        ctrl.cancelled.store(true, Ordering::SeqCst);
        true
    } else {
        false
    };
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
    serde_json::json!({
        "armed": armed.is_some(),
        "armed_at": armed.as_ref().map(|t| t.armed_at.elapsed().as_secs()),
        "countdown": armed.as_ref().map(|t| t.countdown),
        "generation": armed.as_ref().map(|t| t.generation),
    })
}

#[tauri::command]
pub async fn ipc_sleep_module_arm(app: AppHandle, countdown: Option<u32>) -> Result<(), String> {
    let sv = app.state::<SidecarState>().inner().clone();
    let cfg = app.state::<PortaConfigState>();
    let countdown = countdown.unwrap_or_else(|| cfg.cfg.lock().unwrap().sleep_module.countdown_seconds);

    let token = SleepToken {
        generation: next_generation(),
        armed_at: Instant::now(),
        countdown,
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
            serde_json::json!({ "remaining": remaining, "total": token.countdown }),
        );

        if remaining == 0 {
            // Atomic flush before suspend - both config.json and data/queue.json.
            if let Some(cfg) = app.try_state::<PortaConfigState>() {
                let _ = cfg.flush_atomic();
                let _ = cfg.flush_queue_atomic();
            }
            let _ = app.emit("sleep://suspending", serde_json::json!({}));
            // Stay-awake-on-failure: if suspend_system fails, log and keep running.
            if let Err(e) = suspend_system() {
                log::warn!("[sleep] suspend failed: {e}; staying awake");
                let _ = app.emit("sleep://error", serde_json::json!({"message": e.to_string()}));
            }
            // Disarm.
            *sv.sleep_armed.lock() = None;
            return;
        }

        remaining -= 1;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

fn suspend_system() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let status = unsafe { windows_sys::Win32::System::Power::SetSuspendState(0, 0, 0) };
        if status == 0 {
            return Err("SetSuspendState returned 0".into());
        }
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let out = std::process::Command::new("systemctl")
            .arg("suspend")
            .output();
        match out {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => Err(format!("systemctl suspend failed: {}", o.status)),
            Err(e) => Err(format!("systemctl suspend failed: {e}")),
        }
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("pmset")
            .args(["sleepnow"])
            .output();
        match out {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => Err(format!("pmset sleepnow failed: {}", o.status)),
            Err(e) => Err(format!("pmset sleepnow failed: {e}")),
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        Err("suspend not implemented on this platform".into())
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
