// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// torrent.rs - Torrent / magnet downloader via external CLI sidecar.
//
// Instead of depending on a Rust torrent crate (which causes version-skew
// compilation failures like the librqbit-dht 3.0.0 Id20 import error),
// this module spawns an external torrent CLI binary as a tracked child
// process. Supported backends, in priority order:
//
//   1. rqbit  (https://github.com/ikatson/rqbit) - `rqbit download -o <dir> <magnet/torrent>`
//   2. aria2c (https://aria2.github.io/)         - `aria2c --seed-time=0 -d <dir> <magnet/torrent>`
//
// If neither binary is found in bin/ or on PATH, ipc_torrent_add returns
// a clear error. The architecture is identical to the media_worker sidecar
// pattern: Rust owns lifecycle + progress, the external tool does the work.
//
// Every spawned child PID is registered in TorrentRegistry::child_pids
// so clean_shutdown() can kill them all. stderr is drained on its own reader
// thread and folded into the event channel so a chatty backend can never
// block on a full stderr pipe.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::config::PortaConfigState;
use crate::journal::{save_journal, JobJournal};
use crate::paths;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TorrentJob {
    pub id: String,
    pub source: String,
    pub output_dir: String,
    pub state: String,
    pub progress: f64,
    pub down_speed: u64,
    pub up_speed: u64,
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    pub message: Option<String>,
    /// Resolved top-level output file/folder inside output_dir once completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
}

pub struct TorrentEntry {
    pub view: TorrentJob,
    pub child_pid: Option<u32>,
}

pub struct TorrentRegistry {
    pub jobs: Arc<Mutex<HashMap<String, TorrentEntry>>>,
    pub child_pids: Arc<Mutex<Vec<u32>>>,
}

impl TorrentRegistry {
    pub fn new() -> Self {
        Self {
            jobs: Arc::new(Mutex::new(HashMap::new())),
            child_pids: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Kill every tracked child PID. Called by clean_shutdown.
    pub fn shutdown_all(&self) {
        let pids: Vec<u32> = self.child_pids.lock().drain(..).collect();
        for pid in pids {
            kill_pid(pid);
        }
        let mut jobs = self.jobs.lock();
        for (_id, entry) in jobs.iter_mut() {
            if !matches!(entry.view.state.as_str(), "completed" | "error" | "cancelled") {
                entry.view.state = "cancelled".into();
                entry.view.message = Some("shutdown".into());
            }
        }
    }
}

fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/F", "/T"]);
        crate::hide_console(&mut cmd);
        let _ = cmd.output();
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
        // Escalate to SIGKILL if the backend ignores SIGTERM, so pause/cancel
        // and shutdown never leave a hung torrent child behind.
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let _ = Command::new("kill").args(["-KILL", &pid.to_string()]).status();
        });
    }
}

#[cfg(unix)]
fn signal_pid(pid: u32, sig: &str) {
    let _ = Command::new("kill")
        .args([sig, &pid.to_string()])
        .status();
}

/// Suspend/resume a process on Windows via ntdll's NtSuspendProcess /
/// NtResumeProcess (resolved through kernel32 OpenProcess, no extra crate).
#[cfg(windows)]
fn suspend_resume_pid(pid: u32, suspend: bool) {
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn NtSuspendProcess(handle: *mut core::ffi::c_void) -> i32;
        fn NtResumeProcess(handle: *mut core::ffi::c_void) -> i32;
    }
    const PROCESS_SUSPEND_RESUME: u32 = 0x0800;
    unsafe {
        let handle = OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid);
        if !handle.is_null() {
            if suspend {
                NtSuspendProcess(handle);
            } else {
                NtResumeProcess(handle);
            }
            CloseHandle(handle);
        }
    }
}

/// Persist a torrent job into ./data/journal/<id>.json so the state survives
/// a restart and appears in History/Diagnostics like HTTP and media jobs.
fn persist_torrent_journal(root: &std::path::Path, view: &TorrentJob) {
    let filename = view
        .source
        .rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or("torrent");
    let mut j = crate::journal::load_journal(root, &view.id)
        .unwrap_or_else(|| JobJournal::new(&view.id, "torrent", &view.source, filename));
    j.state = view.state.clone();
    j.total_bytes = view.total_bytes;
    j.downloaded_bytes = view.downloaded_bytes;
    j.message = view.message.clone();
    j.error_code = if view.state == "error" {
        Some("TORRENT_ERROR".into())
    } else {
        None
    };
    j.metadata = serde_json::json!({ "output_dir": view.output_dir });
    if view.state == "completed" {
        j.output_path = view
            .output_path
            .clone()
            .or_else(|| Some(view.output_dir.clone()));
    } else if let Some(p) = view.output_path.as_ref() {
        j.output_path = Some(p.clone());
    }
    let _ = save_journal(root, &mut j);
}

/// Find an available torrent CLI binary. Bundled binaries in `<root>/bin/`
/// always win over PATH so portable installs are self-contained; PATH is only
/// a fallback for system-installed rqbit/aria2c. Returns (path, backend_name).
pub(crate) fn find_torrent_backend(root: &std::path::Path) -> Option<(PathBuf, &'static str)> {
    let bin_dir = root.join("bin");
    let candidates: [(&str, &str); 2] = if cfg!(windows) {
        [("rqbit.exe", "rqbit"), ("aria2c.exe", "aria2c")]
    } else {
        [("rqbit", "rqbit"), ("aria2c", "aria2c")]
    };
    for (file, name) in candidates {
        let bundled = bin_dir.join(file);
        if bundled.is_file() {
            return Some((bundled, name));
        }
        if which(std::path::Path::new(file)) {
            return Some((PathBuf::from(file), name));
        }
    }
    None
}

fn valid_tracker_url(tr: &str) -> bool {
    if tr.len() < 8 || tr.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let lower = tr.to_ascii_lowercase();
    for scheme in ["http://", "https://", "udp://", "ws://", "wss://"] {
        if lower.starts_with(scheme) {
            let rest = &tr[scheme.len()..];
            let host = rest.split(['/', '?', '#']).next().unwrap_or("");
            let host_ok = host.starts_with('[')
                || host.eq_ignore_ascii_case("localhost")
                || (host.contains('.') && !host.starts_with('.') && !host.ends_with('.'));
            return !host.is_empty() && !host.starts_with(':') && host_ok;
        }
    }
    false
}

fn valid_xt(xt: &str) -> bool {
    let lower = xt.to_ascii_lowercase();
    if let Some(h) = lower.strip_prefix("urn:btih:") {
        let h = h.trim();
        return (h.len() == 40 && h.chars().all(|c| c.is_ascii_hexdigit()))
            || (h.len() == 32
                && h.chars()
                    .all(|c| c.is_ascii_alphanumeric() && !c.is_ascii_uppercase() || c.is_ascii_digit()));
    }
    if let Some(h) = lower.strip_prefix("urn:btmh:") {
        // BitTorrent v2 / hybrid: multihash sha2-256, typically 52 base32 chars
        // or a longer hex payload. Require at least 16 body chars, alnum.
        let h = h.trim();
        return h.len() >= 16 && h.chars().all(|c| c.is_ascii_alphanumeric());
    }
    false
}

fn percent_decode_loose(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.as_bytes() {
        let c = *b;
        let safe = c.is_ascii_alphanumeric()
            || matches!(
                c,
                b'-' | b'_' | b'.' | b'~' | b':' | b'/' | b'?' | b'[' | b']' | b'@'
                    | b'!' | b'$' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'='
            );
        if safe {
            out.push(c as char);
        } else {
            out.push('%');
            out.push_str(&format!("{:02X}", c));
        }
    }
    out
}

/// Validate and canonicalize a torrent source before handing it to rqbit/aria2c.
/// Accepts BitTorrent v1/v2/hybrid magnets, http(s) .torrent URLs, and local
/// .torrent files. For magnets, malformed/truncated `tr=` tracker params are
/// dropped instead of failing the whole job, duplicate/empty xt entries are
/// removed, and valid btih/btmh info hashes are required.
pub fn normalize_torrent_source(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty torrent source".into());
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("magnet:") {
        let query = s
            .split_once('?')
            .map(|(_, q)| q)
            .unwrap_or("")
            .split('#')
            .next()
            .unwrap_or("");
        let mut xt: Vec<String> = Vec::new();
        let mut extras: Vec<(&'static str, String)> = Vec::new();
        for part in query.split('&') {
            if part.is_empty() {
                continue;
            }
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = percent_decode_loose(v).trim().to_string();
            match key.as_str() {
                "xt" => {
                    if valid_xt(&val) && !xt.iter().any(|x| x.eq_ignore_ascii_case(&val)) {
                        xt.push(val);
                    }
                }
                "dn" => {
                    if !val.is_empty() && !val.contains('\0') && !val.contains('/') {
                        let clipped: String = val.chars().take(200).collect();
                        if !extras.iter().any(|(k, _)| *k == "dn") {
                            extras.push(("dn", clipped));
                        }
                    }
                }
                "tr" => {
                    if valid_tracker_url(&val) && !extras.iter().any(|(k, x)| *k == "tr" && x == &val) {
                        extras.push(("tr", val));
                    }
                }
                _ => {}
            }
        }
        if xt.is_empty() {
            return Err(
                "invalid magnet: missing a valid xt=urn:btih (v1) or xt=urn:btmh (v2/hybrid) info hash"
                    .into(),
            );
        }
        let mut out = String::from("magnet:?");
        for (i, x) in xt.iter().enumerate() {
            if i > 0 {
                out.push('&');
            }
            out.push_str("xt=");
            out.push_str(&percent_encode_query(x));
        }
        for (k, v) in extras {
            out.push('&');
            out.push_str(k);
            out.push('=');
            out.push_str(&percent_encode_query(&v));
        }
        return Ok(out);
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(s.to_string());
    }
    if std::path::Path::new(s).is_file() || lower.ends_with(".torrent") {
        return Ok(s.to_string());
    }
    Err(
        "unsupported torrent source: expected magnet:?xt=..., an http(s) .torrent URL, or a local .torrent file"
            .into(),
    )
}

/// After a backend exits successfully, resolve which top-level entry inside
/// `out_dir` is the downloaded payload (single file, or the root folder of a
/// multi-file torrent). Skips aria2 control files and hidden temp entries.
fn resolve_torrent_output(out_dir: &std::path::Path, source: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(out_dir).ok()?;
    let mut cands: Vec<(PathBuf, std::time::SystemTime, u64)> = Vec::new();
    for ent in entries.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.ends_with(".aria2") || name.ends_with(".part") {
            continue;
        }
        let meta = match ent.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        let size = if meta.is_dir() {
            std::fs::read_dir(&path)
                .map(|rd| rd.flatten().count() as u64)
                .unwrap_or(0)
        } else {
            meta.len()
        };
        cands.push((path, mtime, size));
    }
    if cands.is_empty() {
        return None;
    }
    if cands.len() == 1 {
        return Some(cands.remove(0).0);
    }
    // Prefer an entry whose name appears in the magnet dn= display name.
    let hint = if source.trim_start().to_ascii_lowercase().starts_with("magnet:") {
        source.split('?').nth(1).and_then(|q| {
            q.split('&')
                .find(|p| p.to_ascii_lowercase().starts_with("dn="))
                .map(|p| percent_decode_loose(&p[3..]).to_ascii_lowercase())
        })
    } else {
        None
    };
    if let Some(h) = hint {
        if let Some((p, _, _)) = cands
            .iter()
            .find(|(p, _, _)| {
                p.file_name()
                    .map(|n| n.to_string_lossy().to_ascii_lowercase() == h)
                    .unwrap_or(false)
            })
            .or_else(|| {
                cands.iter().find(|(p, _, _)| {
                    p.file_name()
                        .map(|n| {
                            let nl = n.to_string_lossy().to_ascii_lowercase();
                            !nl.is_empty() && (h.contains(&nl) || nl.contains(&h))
                        })
                        .unwrap_or(false)
                })
            })
        {
            return Some(p.clone());
        }
    }
    cands.sort_by(|a, b| b.1.cmp(&a.1));
    Some(cands.remove(0).0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TorrentBackendStatus {
    pub backend: Option<String>,
    pub backend_path: Option<String>,
    pub rqbit_available: bool,
    pub aria2c_available: bool,
    pub bundled_dir: String,
    pub active_count: usize,
    pub paused_count: usize,
    pub dht_enabled: bool,
}

#[tauri::command]
pub fn ipc_torrent_status(app: AppHandle) -> TorrentBackendStatus {
    let root = app
        .try_state::<PortaConfigState>()
        .map(|c| c.root.clone())
        .unwrap_or_else(|| PathBuf::from("."));
    let dht_enabled = app
        .try_state::<PortaConfigState>()
        .map(|c| c.cfg.lock().map(|g| g.engine.torrent_enable_dht).unwrap_or(true))
        .unwrap_or(true);
    let chosen = find_torrent_backend(&root);
    let (active_count, paused_count) = app
        .try_state::<Arc<TorrentRegistry>>()
        .map(|r| {
            let jobs = r.jobs.lock();
            let active = jobs
                .values()
                .filter(|e| matches!(e.view.state.as_str(), "running" | "queued"))
                .count();
            let paused = jobs
                .values()
                .filter(|e| e.view.state == "paused")
                .count();
            (active, paused)
        })
        .unwrap_or((0, 0));
    let bin_dir = root.join("bin");
    let rq = if cfg!(windows) { "rqbit.exe" } else { "rqbit" };
    let ar = if cfg!(windows) { "aria2c.exe" } else { "aria2c" };
    TorrentBackendStatus {
        backend: chosen.as_ref().map(|(_, n)| n.to_string()),
        backend_path: chosen.map(|(p, _)| p.to_string_lossy().to_string()),
        rqbit_available: bin_dir.join(rq).is_file() || which(std::path::Path::new(rq)),
        aria2c_available: bin_dir.join(ar).is_file() || which(std::path::Path::new(ar)),
        bundled_dir: bin_dir.to_string_lossy().to_string(),
        active_count,
        paused_count,
        dht_enabled,
    }
}

fn which(p: &std::path::Path) -> bool {
    if p.is_file() {
        return true;
    }
    if let Some(name) = p.to_str() {
        if let Ok(path_env) = std::env::var("PATH") {
            for dir in path_env.split(if cfg!(windows) { ';' } else { ':' }) {
                let full = std::path::Path::new(dir).join(name);
                if full.is_file() {
                    return true;
                }
            }
        }
    }
    false
}

/// Build the backend CLI invocation. Pure so the exact argv (including flag
/// order) is unit-testable and exercised by the live magnet E2E test.
///
/// rqbit 9.x notes baked in here:
///   * `--disable-dht` / `--disable-dht-persistence` are GLOBAL options and
///     must precede the `download` subcommand, otherwise clap exits with
///     "unexpected argument '--disable-dht'".
///   * `--exit-on-finish` makes one-shot downloads exit when complete so the
///     monitor task can mark the job completed instead of seeding forever.
///   * `--disable-http-api` avoids opening an ephemeral local HTTP API port.
///   * `--disable-dht-persistence` stops rqbit writing DHT state outside the
///     portable folder (and avoids two concurrent jobs fighting over it).
fn build_backend_command(
    backend_exe: &std::path::Path,
    backend_name: &str,
    out_dir: &str,
    dht_enabled: bool,
    source: &str,
) -> Command {
    let mut cmd = Command::new(&backend_exe);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match backend_name {
        "rqbit" => {
            if !dht_enabled {
                cmd.arg("--disable-dht");
            }
            cmd.args([
                "--disable-dht-persistence",
                "download",
                "--output-folder",
                out_dir,
                "--exit-on-finish",
                "--disable-http-api",
            ]);
            cmd.arg(source);
        }
        "aria2c" => {
            cmd.args(["--seed-time=0", "--summary-interval=5", "-d", out_dir]);
            if !dht_enabled {
                cmd.args(["--enable-dht=false", "--enable-dht6=false"]);
            }
            cmd.arg(source);
        }
        _ => {}
    }
    // CREATE_NO_WINDOW on Windows: rqbit/aria2c are console-subsystem CLIs
    // and the GUI parent has no console to inherit, so hide their window.
    crate::hide_console(&mut cmd);
    cmd
}

#[tauri::command]
pub async fn ipc_torrent_add(
    app: AppHandle,
    source: String,
    job_id: Option<String>,
) -> Result<TorrentJob, String> {
    let cfg = app.state::<PortaConfigState>();
    let root = cfg.root.clone();
    let (cfg_snapshot, _) = {
        let guard = cfg.cfg.lock().unwrap();
        (guard.clone(), ())
    };
    let out_dir = paths::resolve_download_dir(&root, &cfg_snapshot);
    paths::ensure_download_dir(&out_dir)?;

    let generated_id = format!(
        "torrent-{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let id = job_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(generated_id);

    let source = normalize_torrent_source(&source)
        .map_err(|e| format!("INVALID_TORRENT_SOURCE: {e}"))?;

    let (backend_exe, backend_name) = find_torrent_backend(&root).ok_or_else(|| {
        "No torrent backend found. Install rqbit or aria2c and place it in bin/ or on PATH."
            .to_string()
    })?;

    let out_dir_str = out_dir.to_string_lossy().to_string();
    let dht_enabled = cfg_snapshot.engine.torrent_enable_dht;
    let mut cmd = build_backend_command(
        &backend_exe,
        backend_name,
        &out_dir_str,
        dht_enabled,
        &source,
    );
    let reg_state = app.state::<Arc<TorrentRegistry>>();
    let reg = reg_state.inner().clone();
    {
        // Refuse to overwrite an active job with the same id; a terminal entry
        // may be replaced so retries reuse the queue item id safely.
        let jobs = reg.jobs.lock();
        if let Some(existing) = jobs.get(&id) {
            if !matches!(existing.view.state.as_str(), "completed" | "error" | "cancelled") {
                return Err(format!("torrent job already active with id: {id}"));
            }
        }
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn {}: {}", backend_name, e))?;
    let pid = child.id();
    reg.child_pids.lock().push(pid);

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let job = TorrentJob {
        id: id.clone(),
        source: source.clone(),
        output_dir: out_dir_str.clone(),
        state: "running".into(),
        progress: 0.0,
        down_speed: 0,
        up_speed: 0,
        total_bytes: 0,
        downloaded_bytes: 0,
        message: Some(format!("backend: {}", backend_name)),
        output_path: None,
    };

    reg.jobs.lock().insert(
        id.clone(),
        TorrentEntry {
            view: job.clone(),
            child_pid: Some(pid),
        },
    );
    persist_torrent_journal(&root, &job);

    // Spawn a monitor task that reads stdout + stderr for progress and waits
    // for exit. Both pipes are drained so a full stderr pipe cannot deadlock
    // aria2c/rqbit mid-download.
    let app2 = app.clone();
    let reg2 = reg.clone();
    let id2 = id.clone();
    let root2 = root.clone();
    tokio::spawn(async move {
        let mut last_persist = std::time::Instant::now();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let tx_out = tx.clone();
        if let Some(stdout) = stdout {
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    match line {
                        Ok(l) => {
                            if tx_out.send(l).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        } else {
            drop(tx_out);
        }
        let last_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        if let Some(stderr) = stderr {
            let last_err2 = last_err.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines() {
                    match line {
                        Ok(l) => {
                            let trimmed = l.trim();
                            if !trimmed.is_empty() {
                                let clipped: String = trimmed.chars().take(400).collect();
                                log::warn!("[torrent] backend stderr: {}", clipped);
                                *last_err2.lock() = Some(clipped);
                            }
                            if tx.send(l).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        } else {
            drop(tx);
        }

        while let Some(line) = rx.recv().await {
            if crate::is_shutting_down() {
                break;
            }
            let parsed = parse_progress_line(&line);
            if parsed.progress > 0.0 || parsed.down_speed > 0 || parsed.total_bytes > 0 {
                update_job(&reg2, &id2, |e| {
                    if e.view.state == "cancelled" {
                        return;
                    }
                    e.view.progress = parsed.progress.clamp(0.0, 1.0);
                    e.view.down_speed = parsed.down_speed;
                    if parsed.total_bytes > 0 {
                        e.view.total_bytes = parsed.total_bytes;
                    }
                    if parsed.downloaded_bytes > 0 {
                        e.view.downloaded_bytes = parsed.downloaded_bytes;
                    } else if e.view.total_bytes > 0 {
                        e.view.downloaded_bytes =
                            ((e.view.total_bytes as f64) * e.view.progress) as u64;
                    }
                });
                let (state, message, progress, downloaded, total, down, out_path) = {
                    let jobs = reg2.jobs.lock();
                    match jobs.get(&id2) {
                        Some(e) => (
                            e.view.state.clone(),
                            e.view.message.clone(),
                            e.view.progress,
                            e.view.downloaded_bytes,
                            e.view.total_bytes,
                            e.view.down_speed,
                            e.view.output_path.clone(),
                        ),
                        None => (
                            "running".to_string(),
                            None,
                            parsed.progress,
                            parsed.downloaded_bytes,
                            parsed.total_bytes,
                            parsed.down_speed,
                            None,
                        ),
                    }
                };
                let _ = app2.emit(
                    "torrent://progress",
                    serde_json::json!({
                        "id": id2,
                        "state": state,
                        "message": message,
                        "progress": progress,
                        "downloaded_bytes": downloaded,
                        "total_bytes": total,
                        "down_speed": down,
                        "up_speed": 0,
                        "path": out_path,
                    }),
                );
                if last_persist.elapsed() >= std::time::Duration::from_secs(2) {
                    last_persist = std::time::Instant::now();
                    let view = reg2.jobs.lock().get(&id2).map(|e| e.view.clone());
                    if let Some(v) = view {
                        persist_torrent_journal(&root2, &v);
                    }
                }
            }
        }

        // Wait for child to exit.
        let exit_status = child.wait();
        let success = matches!(&exit_status, Ok(s) if s.success());
        reg2.child_pids.lock().retain(|&p| p != pid);
        let stderr_tail = last_err.lock().clone();
        let exit_detail = match &exit_status {
            Ok(s) => format!("{s}"),
            Err(e) => format!("wait failed: {e}"),
        };
        let (final_state, final_message, final_progress, final_downloaded, final_total, final_down, final_output) = {
            let mut jobs = reg2.jobs.lock();
            match jobs.get_mut(&id2) {
                Some(entry) => {
                    if entry.view.state == "cancelled" {
                        if entry.view.message.is_none() {
                            entry.view.message = Some("cancelled by user".into());
                        }
                    } else if crate::is_shutting_down() {
                        entry.view.state = "cancelled".into();
                        entry.view.message = Some("application shutdown".into());
                    } else if success {
                        entry.view.state = "completed".into();
                        entry.view.progress = 1.0;
                        if entry.view.total_bytes > 0 {
                            entry.view.downloaded_bytes = entry.view.total_bytes;
                        }
                        entry.view.message = Some("completed".into());
                        if entry.view.output_path.is_none() {
                            let found = resolve_torrent_output(
                                std::path::Path::new(&entry.view.output_dir),
                                &entry.view.source,
                            );
                            entry.view.output_path = found
                                .map(|p| p.to_string_lossy().to_string())
                                .or_else(|| Some(entry.view.output_dir.clone()));
                        }
                    } else {
                        entry.view.state = "error".into();
                        let base = format!("torrent backend exited with error ({exit_detail})");
                        let msg = match &stderr_tail {
                            Some(t) if !t.is_empty() => format!("{base}: {t}"),
                            _ => base,
                        };
                        entry.view.message = Some(msg);
                    }
                    (
                        entry.view.state.clone(),
                        entry.view.message.clone(),
                        entry.view.progress,
                        entry.view.downloaded_bytes,
                        entry.view.total_bytes,
                        entry.view.down_speed,
                        entry.view.output_path.clone(),
                    )
                }
                None => (
                    "error".to_string(),
                    Some("torrent job entry missing".to_string()),
                    0.0,
                    0,
                    0,
                    0,
                    None,
                ),
            }
        };
        let _ = app2.emit(
            "torrent://progress",
            serde_json::json!({
                "id": id2,
                "state": final_state,
                "message": final_message,
                "progress": final_progress,
                "downloaded_bytes": final_downloaded,
                "total_bytes": final_total,
                "down_speed": final_down,
                "up_speed": 0,
                "path": final_output,
            }),
        );
        let final_view = reg2.jobs.lock().get(&id2).map(|e| e.view.clone());
        if let Some(v) = final_view {
            persist_torrent_journal(&root2, &v);
        }
    });

    Ok(job)
}

#[tauri::command]
pub fn ipc_torrent_list(app: AppHandle) -> Vec<TorrentJob> {
    app.try_state::<Arc<TorrentRegistry>>()
        .map(|r| r.jobs.lock().values().map(|e| e.view.clone()).collect())
        .unwrap_or_default()
}

fn emit_job_view(app: &AppHandle, reg: &Arc<TorrentRegistry>, id: &str) {
    let view = reg.jobs.lock().get(id).map(|e| e.view.clone());
    if let Some(v) = view {
        let _ = app.emit(
            "torrent://progress",
            serde_json::json!({
                "id": v.id,
                "state": v.state,
                "message": v.message,
                "progress": v.progress,
                "downloaded_bytes": v.downloaded_bytes,
                "total_bytes": v.total_bytes,
                "down_speed": v.down_speed,
                "up_speed": v.up_speed,
                "path": v.output_path,
            }),
        );
    }
}

#[tauri::command]
pub fn ipc_torrent_pause(app: AppHandle, id: String) -> Result<(), String> {
    let reg = app.state::<Arc<TorrentRegistry>>().inner().clone();
    if !reg.jobs.lock().contains_key(&id) {
        if let Some(root) = journal_root(&app) {
            if let Some(mut j) = crate::journal::load_journal(&root, &id) {
                if j.kind == "torrent" && !matches!(j.state.as_str(), "completed" | "cancelled") {
                    j.state = "paused".into();
                    j.message = Some("paused by user".into());
                    let _ = save_journal(&root, &mut j);
                    return Ok(());
                }
            }
        }
        return Err(format!("torrent job not found: {id}"));
    }
    let pid_to_pause;
    {
        let mut jobs = reg.jobs.lock();
        let entry = jobs
            .get_mut(&id)
            .ok_or_else(|| format!("torrent job not found: {id}"))?;
        if matches!(entry.view.state.as_str(), "completed" | "error" | "cancelled") {
            return Ok(());
        }
        entry.view.state = "paused".into();
        entry.view.message = Some("paused by user".into());
        pid_to_pause = entry.child_pid;
    }
    // On Unix, SIGSTOP actually suspends the backend process. Windows has no
    // portable signal equivalent without extra kernel APIs, so the state is
    // tracked and the UI reflects paused while the backend keeps buffering.
    #[cfg(unix)]
    if let Some(pid) = pid_to_pause {
        signal_pid(pid, "-STOP");
    }
    #[cfg(windows)]
    if let Some(pid) = pid_to_pause {
        suspend_resume_pid(pid, true);
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid_to_pause;
    let view = reg.jobs.lock().get(&id).map(|e| e.view.clone());
    if let (Some(v), Some(root)) = (view, journal_root(&app)) {
        persist_torrent_journal(&root, &v);
    }
    emit_job_view(&app, &reg, &id);
    Ok(())
}

fn journal_root(app: &AppHandle) -> Option<PathBuf> {
    app.try_state::<PortaConfigState>().map(|c| c.root.clone())
}

#[tauri::command]
pub async fn ipc_torrent_resume(app: AppHandle, id: String) -> Result<(), String> {
    let reg = app.state::<Arc<TorrentRegistry>>().inner().clone();
    if !reg.jobs.lock().contains_key(&id) {
        // Journal-backed resume after app restart: re-add the torrent from
        // the stored magnet/source under the same queue id.
        if let Some(root) = journal_root(&app) {
            if let Some(j) = crate::journal::load_journal(&root, &id) {
                if j.kind == "torrent" && !matches!(j.state.as_str(), "completed" | "cancelled") {
                    let source = j.url.clone();
                    ipc_torrent_add(app, source, Some(id)).await?;
                    return Ok(());
                }
            }
        }
        return Err(format!("torrent job not found: {id}"));
    }
    let reg = app.state::<Arc<TorrentRegistry>>().inner().clone();
    let pid_to_resume;
    {
        let mut jobs = reg.jobs.lock();
        let entry = jobs
            .get_mut(&id)
            .ok_or_else(|| format!("torrent job not found: {id}"))?;
        if !matches!(entry.view.state.as_str(), "paused" | "running") {
            return Ok(());
        }
        if entry.view.state == "running" {
            return Ok(());
        }
        entry.view.state = "running".into();
        entry.view.message = Some("resumed by user".into());
        pid_to_resume = entry.child_pid;
    }
    #[cfg(unix)]
    if let Some(pid) = pid_to_resume {
        signal_pid(pid, "-CONT");
    }
    #[cfg(windows)]
    if let Some(pid) = pid_to_resume {
        suspend_resume_pid(pid, false);
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid_to_resume;
    let view = reg.jobs.lock().get(&id).map(|e| e.view.clone());
    if let (Some(v), Some(root)) = (view, journal_root(&app)) {
        persist_torrent_journal(&root, &v);
    }
    emit_job_view(&app, &reg, &id);
    Ok(())
}

#[tauri::command]
pub fn ipc_torrent_cancel(app: AppHandle, id: String) -> Result<(), String> {
    let reg = app.state::<Arc<TorrentRegistry>>().inner().clone();
    if !reg.jobs.lock().contains_key(&id) {
        if let Some(root) = journal_root(&app) {
            if let Some(mut j) = crate::journal::load_journal(&root, &id) {
                if j.kind == "torrent" && !matches!(j.state.as_str(), "completed" | "cancelled") {
                    j.state = "cancelled".into();
                    j.message = Some("cancelled by user".into());
                    j.error_code = Some("CANCELLED".into());
                    let _ = save_journal(&root, &mut j);
                    let _ = app.emit(
                        "torrent://progress",
                        serde_json::json!({
                            "id": id,
                            "state": "cancelled",
                            "message": "cancelled by user",
                            "progress": if j.total_bytes > 0 {
                                (j.downloaded_bytes as f64 / j.total_bytes as f64).clamp(0.0, 1.0)
                            } else { 0.0 },
                            "downloaded_bytes": j.downloaded_bytes,
                            "total_bytes": j.total_bytes,
                            "down_speed": 0,
                            "up_speed": 0,
                            "path": null,
                        }),
                    );
                    return Ok(());
                }
            }
        }
        return Err(format!("torrent job not found: {id}"));
    }
    let pid_to_kill;
    {
        let mut jobs = reg.jobs.lock();
        let entry = jobs
            .get_mut(&id)
            .ok_or_else(|| format!("torrent job not found: {id}"))?;
        pid_to_kill = entry.child_pid.take();
        if !matches!(entry.view.state.as_str(), "completed" | "error" | "cancelled") {
            entry.view.state = "cancelled".into();
            entry.view.message = Some("cancelled by user".into());
        }
    }
    if let Some(pid) = pid_to_kill {
        kill_pid(pid);
        reg.child_pids.lock().retain(|&p| p != pid);
    }
    let view = reg.jobs.lock().get(&id).map(|e| e.view.clone());
    if let (Some(v), Some(root)) = (view, journal_root(&app)) {
        persist_torrent_journal(&root, &v);
    }
    emit_job_view(&app, &reg, &id);
    Ok(())
}

fn update_job(reg: &Arc<TorrentRegistry>, id: &str, f: impl FnOnce(&mut TorrentEntry)) {
    let mut jobs = reg.jobs.lock();
    if let Some(entry) = jobs.get_mut(id) {
        f(entry);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ParsedProgress {
    progress: f64,
    down_speed: u64,
    total_bytes: u64,
    downloaded_bytes: u64,
}

impl Default for ParsedProgress {
    fn default() -> Self {
        Self {
            progress: 0.0,
            down_speed: 0,
            total_bytes: 0,
            downloaded_bytes: 0,
        }
    }
}

/// Parse a stdout/stderr line from rqbit or aria2c for progress info.
/// Handles aria2c summary lines like:
///   [#abc123 1.2GiB/4.5GiB(27%) CN:5 DL:5MiB ETA:10m]
/// and rqbit-style bars like:
///   [00:00:05] [#######] 12.3 MiB / 100.0 MiB (12.3%)
fn parse_progress_line(line: &str) -> ParsedProgress {
    let l = line.trim().to_lowercase();
    if l.is_empty() {
        return ParsedProgress::default();
    }
    let looks_like_progress = l.contains('%')
        || l.contains("dl:")
        || l.contains("progress")
        || l.contains("downloaded")
        || l.contains("eta");
    if !looks_like_progress {
        return ParsedProgress::default();
    }

    let mut down_speed = 0u64;
    if let Some(dl_pos) = l.find("dl:") {
        let rest = l[dl_pos + 3..].trim_start();
        let tok: String = rest
            .chars()
            .take_while(|c| !c.is_whitespace() && *c != ']' && *c != ',')
            .collect();
        down_speed = parse_size_token(&tok).unwrap_or(0);
    }
    // rqbit log lines: "... ↓2.50 MiB/s, ↑0.10 MiB/s (1), {live: 2, ...}".
    if down_speed == 0 {
        if let Some(pos) = l.find('↓') {
            let rest = &l[pos + '↓'.len_utf8()..];
            let tok: String = rest
                .chars()
                .take_while(|c| *c != '/' && *c != ',' && *c != ')' && *c != '(')
                .collect();
            let compact = tok.trim().replace(' ', "");
            down_speed = parse_size_token(&compact).unwrap_or(0);
        }
    }

    let mut progress = 0.0f64;
    let mut total = 0u64;
    let mut downloaded = 0u64;
    if let Some((d, t)) = extract_size_pair(&l) {
        total = t;
        downloaded = d.min(t);
        if t > 0 {
            progress = downloaded as f64 / t as f64;
        }
    }
    if let Some(pct) = extract_percentage(&l) {
        if pct.is_finite() && pct >= 0.0 {
            let frac = (pct / 100.0).clamp(0.0, 1.0);
            progress = frac;
            if total > 0 && downloaded == 0 {
                downloaded = ((total as f64) * frac) as u64;
            }
        }
    }
    if progress <= 0.0 && total == 0 && down_speed == 0 && downloaded == 0 {
        return ParsedProgress::default();
    }
    ParsedProgress {
        progress,
        down_speed,
        total_bytes: total,
        downloaded_bytes: downloaded,
    }
}

fn extract_size_pair(line: &str) -> Option<(u64, u64)> {
    let mut compact = line.replace(" / ", "/");
    // Collapse "12.3 mib" to "12.3mib" so whitespace-separated units parse.
    for unit in [
        "kib", "mib", "gib", "tib", "kb", "mb", "gb", "tb", "bytes", "byte", "b",
    ] {
        compact = compact.replace(&format!(" {}", unit), unit);
    }
    let mut best: Option<(u64, u64)> = None;
    for raw in compact.split_whitespace() {
        let trimmed = raw.trim_matches(|c: char| matches!(c, '[' | ']' | '(' | ')' | ',' | ';'));
        let token = trimmed.split('(').next().unwrap_or(trimmed);
        if !token.contains('/') {
            continue;
        }
        let Some((left, right)) = token.split_once('/') else {
            continue;
        };
        if left.contains('%') || right.contains('%') {
            continue;
        }
        if let (Some(d), Some(t)) = (parse_size_token(left), parse_size_token(right)) {
            if t > 0 && d <= t {
                match best {
                    Some((_, bt)) if bt >= t => {}
                    _ => best = Some((d, t)),
                }
            }
        }
    }
    best
}

fn extract_percentage(s: &str) -> Option<f64> {
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            let mut start = i;
            while start > 0 && (chars[start - 1].is_ascii_digit() || chars[start - 1] == '.') {
                start -= 1;
            }
            if start < i {
                let num_str: String = chars[start..i].iter().collect();
                if let Ok(n) = num_str.parse::<f64>() {
                    return Some(n);
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_size_token(raw: &str) -> Option<u64> {
    let s = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '[' | ']' | '(' | ')' | ',' | ';' | ':' | '\'' | '"'));
    if s.is_empty() || s.contains('%') || s.contains('/') {
        return None;
    }
    let split = s
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == '.'))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    if split == 0 {
        return None;
    }
    let n: f64 = s[..split].parse().ok()?;
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    let unit = s[split..].trim().to_ascii_lowercase();
    let mul: f64 = match unit.as_str() {
        "" | "b" | "byte" | "bytes" => 1.0,
        "k" | "kb" => 1000.0,
        "ki" | "kib" => 1024.0,
        "m" | "mb" => 1_000_000.0,
        "mi" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" => 1_000_000_000.0,
        "gi" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" => 1_000_000_000_000.0,
        "ti" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    let bytes = n * mul;
    if bytes.is_finite() && bytes >= 0.0 {
        Some(bytes as u64)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_aria2_summary_line() {
        let p = parse_progress_line("[#abc123 1.2GiB/4.5GiB(27%) CN:5 DL:5MiB ETA:10m]");
        assert!((p.progress - 0.27).abs() < 1e-6);
        assert_eq!(p.down_speed, 5 * 1024 * 1024);
        assert_eq!(p.total_bytes, (4.5f64 * 1024.0 * 1024.0 * 1024.0) as u64);
        assert_eq!(p.downloaded_bytes, (1.2f64 * 1024.0 * 1024.0 * 1024.0) as u64);
    }

    #[test]
    fn parses_rqbit_style_progress_bar() {
        let p = parse_progress_line("[00:00:05] [#######] 12.3 MiB / 100.0 MiB (12.3%)");
        assert!((p.progress - 0.123).abs() < 1e-6);
        assert_eq!(p.total_bytes, 100 * 1024 * 1024);
        assert_eq!(p.downloaded_bytes, (12.3f64 * 1024.0 * 1024.0) as u64);
    }

    #[test]
    fn parses_real_rqbit_log_line_with_unicode_arrows() {
        // Captured verbatim from bundled rqbit 9.1.0 (stderr, non-TTY log).
        let line = "2026-12-19T05:51:06.728761Z  INFO rqbit: [0]: 12.50% (4.00 MiB / 32.00 MiB), \u{2193}2.50 MiB/s, \u{2191}0.10 MiB/s (1), {live: 2, queued: 0, dead: 0, known: 2}";
        let p = parse_progress_line(line);
        assert!((p.progress - 0.125).abs() < 1e-6);
        assert_eq!(p.down_speed, (2.5f64 * 1024.0 * 1024.0) as u64);
        assert_eq!(p.total_bytes, 32 * 1024 * 1024);
        assert_eq!(p.downloaded_bytes, 4 * 1024 * 1024);
    }

    #[test]
    fn rqbit_command_places_global_flags_before_subcommand() {
        let cmd = build_backend_command(
            std::path::Path::new("rqbit.exe"),
            "rqbit",
            "C:\\out",
            false,
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let dht = args.iter().position(|a| a == "--disable-dht").expect("--disable-dht present");
        let sub = args.iter().position(|a| a == "download").expect("download subcommand");
        assert!(dht < sub, "global --disable-dht must precede subcommand: {args:?}");
        assert!(args.iter().any(|a| a == "--exit-on-finish"));
        assert!(args.iter().any(|a| a == "--disable-http-api"));
        assert!(args.iter().any(|a| a == "--disable-dht-persistence"));
        assert_eq!(args.last().map(String::as_str), Some("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"));
    }

    #[test]
    fn aria2c_command_keeps_seed_time_zero_and_dht_switches() {
        let cmd = build_backend_command(
            std::path::Path::new("aria2c"),
            "aria2c",
            "/out",
            false,
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"--seed-time=0".to_string()));
        assert!(args.contains(&"--enable-dht=false".to_string()));
        assert!(args.contains(&"--enable-dht6=false".to_string()));
    }

    /// Live proof that the bundled rqbit backend downloads a magnet end to end
    /// through the exact command builder used by ipc_torrent_add. Ignored by
    /// default (needs a running tracker/seeder); run explicitly:
    ///   OMNI_E2E_MAGNET=... OMNI_E2E_OUT=... OMNI_E2E_EXPECT_SHA256=...
    ///   cargo test --release --features custom-protocol -- --ignored live_magnet
    #[test]
    #[ignore = "live network/loopback magnet proof; set OMNI_E2E_* env vars"]
    fn live_magnet_download_uses_bundled_rqbit() {
        let raw_magnet = std::env::var("OMNI_E2E_MAGNET").expect("OMNI_E2E_MAGNET");
        let out_dir = PathBuf::from(std::env::var("OMNI_E2E_OUT").expect("OMNI_E2E_OUT"));
        let expect_sha = std::env::var("OMNI_E2E_EXPECT_SHA256").expect("OMNI_E2E_EXPECT_SHA256");
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let bin_name = if cfg!(windows) { "rqbit.exe" } else { "rqbit" };
        let bundled = manifest.join("resources").join("bin").join(bin_name);
        assert!(bundled.is_file(), "missing bundled backend: {}", bundled.display());
        let root = std::env::temp_dir().join(format!("omni-e2e-torrent-{}", std::process::id()));
        let root_bin = root.join("bin");
        std::fs::create_dir_all(&root_bin).unwrap();
        std::fs::copy(&bundled, root_bin.join(bin_name)).unwrap();
        std::fs::create_dir_all(&out_dir).unwrap();

        let (exe, name) = find_torrent_backend(&root).expect("bundled backend resolved");
        assert_eq!(name, "rqbit");
        let source = normalize_torrent_source(&raw_magnet).expect("magnet normalized");
        assert!(
            source.contains("tr=http://127.0.0.1:18080/announce"),
            "valid tracker dropped by normalize: {source}"
        );
        assert!(
            !source.contains("tr=http://&") && !source.ends_with("tr=http://"),
            "truncated tracker survived normalize: {source}"
        );
        eprintln!("normalized source: {source}");
        let mut cmd = build_backend_command(&exe, name, out_dir.to_string_lossy().as_ref(), false, &source);
        let output = cmd.output().expect("spawn bundled rqbit");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let combined = format!("{stdout}\n{stderr}");
        eprintln!("rqbit exit={:?}\n{combined}", output.status.code());
        assert!(output.status.success(), "rqbit failed: {combined}");
        let mut parsed_any = false;
        for line in combined.lines() {
            let p = parse_progress_line(line);
            if p.total_bytes == 524288 {
                parsed_any = true;
            }
        }
        assert!(
            parsed_any
                || combined.to_ascii_lowercase().contains("finished downloading")
                || combined.to_ascii_lowercase().contains("all downloads completed"),
            "rqbit output showed neither progress nor completion:\n{combined}"
        );
        let found = resolve_torrent_output(&out_dir, &source).expect("output file resolved");
        let sha = crate::http_dl::sha256_of_file(&found).expect("hash downloaded file");
        assert_eq!(sha, expect_sha, "downloaded bytes differ from seed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ignores_non_progress_lines() {
        let p = parse_progress_line("error: tracker returned 404");
        assert_eq!(p, ParsedProgress::default());
    }

    #[test]
    fn normalizes_magnet_drops_truncated_trackers_and_keeps_v2_hashes() {
        let v1 = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Movie%202026&tr=udp%3A%2F%2Ftracker.example%3A1337%2Fannounce&tr=not-a-url&tr=&tr=http%3A%2F%2Fbroken";
        let out = normalize_torrent_source(v1).expect("v1 magnet accepted");
        assert!(out.contains("xt=urn:btih:0123456789abcdef0123456789abcdef01234567"));
        assert!(out.contains("dn=Movie%202026"));
        assert!(out.contains("tr=udp://tracker.example:1337/announce"));
        assert!(!out.contains("not-a-url"));
        // truncated tracker without host is dropped, job still proceeds
        assert!(!out.contains("broken"));
        assert!(out.matches("tr=").count() == 1);

        let hybrid = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&xt=urn:btmh:1220caf1e1c30e81cb361b9ee167c4aa64228a7fa4fa9f6105232b28ad099f3a302e&tr=udp://t.example:80";
        let h = normalize_torrent_source(hybrid).expect("hybrid magnet accepted");
        assert!(h.contains("xt=urn:btih:"));
        assert!(h.contains("xt=urn:btmh:"));
    }

    #[test]
    fn rejects_magnet_without_valid_xt() {
        assert!(normalize_torrent_source("magnet:?dn=onlyname&tr=udp://x.example:80").is_err());
        assert!(normalize_torrent_source("not a torrent").is_err());
        assert!(normalize_torrent_source("   ").is_err());
        // local .torrent path and http url pass through
        assert_eq!(
            normalize_torrent_source("https://example.com/a.torrent").unwrap(),
            "https://example.com/a.torrent"
        );
    }

    #[test]
    fn resolves_torrent_output_prefers_dn_hint() {
        let dir = std::env::temp_dir().join(format!("omni-torrent-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Expected Folder")).unwrap();
        std::fs::create_dir_all(dir.join("Other Folder")).unwrap();
        std::fs::write(dir.join("a.aria2"), b"ctl").unwrap();
        let found = resolve_torrent_output(
            &dir,
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Expected%20Folder",
        )
        .expect("resolved");
        assert!(found.ends_with("Expected Folder"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
