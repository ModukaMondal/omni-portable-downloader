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
            .output();
    }
}

#[cfg(unix)]
fn signal_pid(pid: u32, sig: &str) {
    let _ = Command::new("kill")
        .args([sig, &pid.to_string()])
        .status();
}

/// Find an available torrent CLI binary. Returns (path, backend_name).
fn find_torrent_backend(root: &PathBuf) -> Option<(PathBuf, &'static str)> {
    let bin_dir = root.join("bin");
    let rqbit_name = if cfg!(windows) { "rqbit.exe" } else { "rqbit" };
    let aria_name = if cfg!(windows) { "aria2c.exe" } else { "aria2c" };

    for cand in [bin_dir.join(rqbit_name), PathBuf::from(rqbit_name)] {
        if cand.is_file() || which(&cand) {
            return Some((cand, "rqbit"));
        }
    }
    for cand in [bin_dir.join(aria_name), PathBuf::from(aria_name)] {
        if cand.is_file() || which(&cand) {
            return Some((cand, "aria2c"));
        }
    }
    None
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

#[tauri::command]
pub async fn ipc_torrent_add(
    app: AppHandle,
    source: String,
    job_id: Option<String>,
) -> Result<TorrentJob, String> {
    let cfg = app.state::<PortaConfigState>();
    let root = cfg.root.clone();
    let out_dir = root.join("data").join("torrents");
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("cannot create torrents dir: {e}"))?;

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

    let (backend_exe, backend_name) = find_torrent_backend(&root).ok_or_else(|| {
        "No torrent backend found. Install rqbit or aria2c and place it in bin/ or on PATH."
            .to_string()
    })?;

    let out_dir_str = out_dir.to_string_lossy().to_string();
    let mut cmd = Command::new(&backend_exe);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match backend_name {
        "rqbit" => {
            cmd.args(["download", "--output-folder", &out_dir_str]);
            cmd.arg(&source);
        }
        "aria2c" => {
            cmd.args([
                "--seed-time=0",
                "--summary-interval=5",
                "-d",
                &out_dir_str,
            ]);
            cmd.arg(&source);
        }
        _ => {}
    }

    // CREATE_NO_WINDOW on Windows: rqbit/aria2c are console-subsystem CLIs
    // and the GUI parent has no console to inherit, so hide their window.
    crate::hide_console(&mut cmd);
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
    };

    reg.jobs.lock().insert(
        id.clone(),
        TorrentEntry {
            view: job.clone(),
            child_pid: Some(pid),
        },
    );

    // Spawn a monitor task that reads stdout + stderr for progress and waits
    // for exit. Both pipes are drained so a full stderr pipe cannot deadlock
    // aria2c/rqbit mid-download.
    let app2 = app.clone();
    let reg2 = reg.clone();
    let id2 = id.clone();
    tokio::spawn(async move {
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
                let (state, message, progress, downloaded, total, down) = {
                    let jobs = reg2.jobs.lock();
                    match jobs.get(&id2) {
                        Some(e) => (
                            e.view.state.clone(),
                            e.view.message.clone(),
                            e.view.progress,
                            e.view.downloaded_bytes,
                            e.view.total_bytes,
                            e.view.down_speed,
                        ),
                        None => (
                            "running".to_string(),
                            None,
                            parsed.progress,
                            parsed.downloaded_bytes,
                            parsed.total_bytes,
                            parsed.down_speed,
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
                    }),
                );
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
        let (final_state, final_message, final_progress, final_downloaded, final_total, final_down) = {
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
                    )
                }
                None => (
                    "error".to_string(),
                    Some("torrent job entry missing".to_string()),
                    0.0,
                    0,
                    0,
                    0,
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
            }),
        );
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
            }),
        );
    }
}

#[tauri::command]
pub fn ipc_torrent_pause(app: AppHandle, id: String) -> Result<(), String> {
    let reg = app.state::<Arc<TorrentRegistry>>().inner().clone();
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
    #[cfg(not(unix))]
    let _ = pid_to_pause;
    emit_job_view(&app, &reg, &id);
    Ok(())
}

#[tauri::command]
pub fn ipc_torrent_resume(app: AppHandle, id: String) -> Result<(), String> {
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
    #[cfg(not(unix))]
    let _ = pid_to_resume;
    emit_job_view(&app, &reg, &id);
    Ok(())
}

#[tauri::command]
pub fn ipc_torrent_cancel(app: AppHandle, id: String) -> Result<(), String> {
    let reg = app.state::<Arc<TorrentRegistry>>().inner().clone();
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
    fn ignores_non_progress_lines() {
        let p = parse_progress_line("error: tracker returned 404");
        assert_eq!(p, ParsedProgress::default());
    }
}
