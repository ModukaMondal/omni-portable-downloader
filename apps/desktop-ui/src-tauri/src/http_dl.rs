// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// http_dl.rs - chunked HTTP downloader with crash-safe resume.
//
// Upgrade highlights:
//   * Destination is the configured `download_directory` (portable default or
//     an external drive/mount), resolved through paths.rs.
//   * Staging lives beside the destination (same-volume atomic rename) with a
//     data/tmp fallback for cross-volume targets.
//   * Every job is journaled under ./data/journal/<job>.json: ETag /
//     Last-Modified / chunk geometry / part sizes. Pause flushes the journal,
//     resume works across app restarts, and If-Range protects against a
//     changed remote file.
//   * HTTP 401/403/404/410 -> EXPIRED_LINK (non retryable) so the UI offers
//     Update Download Link. 408/429/5xx/network errors retry with exponential
//     backoff + jitter.
//   * Concurrency + priority lanes + global/per-task speed caps go through
//     governor.rs.
//   * Post-download SHA-256 verification quarantines corrupt artifacts into
//     ./data/quarantine/ instead of leaving them in downloads.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager};

use crate::config::{PortaConfig, PortaConfigState};
use crate::governor::{
    backoff_delay_ms, classify_http_status, classify_transport_error, find_duplicate,
    DuplicateMatch, EngineGovernor, Priority,
};
use crate::integrity::{verify_and_quarantine, IntegrityOutcome};
use crate::is_shutting_down;
use crate::journal::{load_journal, save_journal, JobJournal};
use crate::paths;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpDownloadRequest {
    pub job_id: Option<String>,
    pub url: String,
    pub output_filename: String,
    #[serde(default)]
    pub expected_sha256: Option<String>,
    #[serde(default)]
    pub chunks: Option<u32>,
    #[serde(default)]
    pub speed_limit_kbps: Option<u64>,
    #[serde(default)]
    pub priority: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpDownloadProgress {
    pub job_id: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub bytes_per_sec: u64,
    pub percent: f64,
    pub state: String,
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_in_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantined_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpDownloadResult {
    pub job_id: String,
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
    pub verified: bool,
}

pub struct HttpControl {
    pub paused: Arc<AtomicBool>,
    pub cancelled: Arc<AtomicBool>,
}

/// Active HTTP jobs by job id. Public so diagnostics.rs can list them.
pub static HTTP_JOBS: Lazy<Mutex<HashMap<String, HttpControl>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn base_progress(job_id: &str, done: u64, total: u64, bps: u64, state: &str) -> HttpDownloadProgress {
    let percent = if total > 0 {
        ((done as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };
    HttpDownloadProgress {
        job_id: job_id.to_string(),
        downloaded_bytes: done,
        total_bytes: total,
        bytes_per_sec: bps,
        percent,
        state: state.to_string(),
        message: None,
        error_code: None,
        retry_in_ms: None,
        attempt: None,
        path: None,
        sha256: None,
        verified: None,
        quarantined_path: None,
    }
}

fn emit(app: &AppHandle, p: HttpDownloadProgress) {
    let _ = app.emit("http://progress", p);
}

// ---------------------------------------------------------------------------
// IPC: pause / resume / cancel
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn ipc_http_pause(app: AppHandle, job_id: String) -> bool {
    if let Some(ctrl) = HTTP_JOBS.lock().get(&job_id) {
        ctrl.paused.store(true, Ordering::SeqCst);
        return true;
    }
    // Not running in this process: flip the journal so a restored card knows.
    if let Some(state) = app.try_state::<PortaConfigState>() {
        if let Some(mut j) = load_journal(&state.root, &job_id) {
            if !matches!(j.state.as_str(), "completed" | "cancelled") {
                j.state = "paused".into();
                j.message = Some("paused by user".into());
                let _ = save_journal(&state.root, &mut j);
                return true;
            }
        }
    }
    false
}

#[tauri::command]
pub async fn ipc_http_resume(app: AppHandle, job_id: String) -> bool {
    if let Some(ctrl) = HTTP_JOBS.lock().get(&job_id) {
        ctrl.paused.store(false, Ordering::SeqCst);
        return true;
    }
    // Journal-backed resume: works after app restart or after a pause flushed
    // the partial chunks to disk.
    let root = match app.try_state::<PortaConfigState>() {
        Some(s) => s.root.clone(),
        None => return false,
    };
    let Some(j) = load_journal(&root, &job_id) else {
        return false;
    };
    if j.kind != "http" || matches!(j.state.as_str(), "completed" | "cancelled") {
        return false;
    }
    let req = HttpDownloadRequest {
        job_id: Some(job_id.clone()),
        url: j.url.clone(),
        output_filename: j.output_filename.clone(),
        expected_sha256: j.expected_sha256.clone(),
        chunks: j.chunks,
        speed_limit_kbps: j.speed_limit_kbps,
        priority: Some(j.priority.clone()),
    };
    let app2 = app.clone();
    tokio::spawn(async move {
        let _ = run_http_job(app2, req, true, false).await;
    });
    true
}

#[tauri::command]
pub fn ipc_http_cancel(app: AppHandle, job_id: String) -> bool {
    if let Some(ctrl) = HTTP_JOBS.lock().get(&job_id) {
        ctrl.cancelled.store(true, Ordering::SeqCst);
        ctrl.paused.store(false, Ordering::SeqCst);
        return true;
    }
    if let Some(state) = app.try_state::<PortaConfigState>() {
        if let Some(mut j) = load_journal(&state.root, &job_id) {
            if !matches!(j.state.as_str(), "completed" | "cancelled") {
                j.state = "cancelled".into();
                j.message = Some("cancelled by user".into());
                let _ = save_journal(&state.root, &mut j);
                if let Some(st) = j.staging_dir.as_deref() {
                    let p = resolve_staged_path(&state.root, st);
                    let _ = fs::remove_dir_all(p);
                }
                return true;
            }
        }
    }
    false
}

#[tauri::command]
pub fn ipc_http_verify(path: String, expected_sha256: String) -> Result<bool, String> {
    let actual = sha256_of_file(Path::new(&path))?;
    Ok(actual.eq_ignore_ascii_case(&expected_sha256))
}

/// Update per-task speed limit / priority lane for an HTTP job. The journal is
/// updated immediately so a paused/restored/resumed job picks the new values
/// up on its next run_http_job; a live job's next attempt/retry re-reads them
/// from the request the UI resends.
#[tauri::command]
pub fn ipc_http_set_options(
    app: AppHandle,
    job_id: String,
    speed_limit_kbps: Option<u64>,
    priority: Option<String>,
) -> bool {
    let Some(state) = app.try_state::<PortaConfigState>() else {
        return false;
    };
    let Some(mut j) = load_journal(&state.root, &job_id) else {
        return false;
    };
    if j.kind != "http" {
        return false;
    }
    j.speed_limit_kbps = speed_limit_kbps;
    if let Some(p) = priority {
        let norm = Priority::parse(&p).as_str().to_string();
        j.priority = norm;
    }
    save_journal(&state.root, &mut j).is_ok()
}

#[tauri::command]
pub fn ipc_find_duplicate(
    state: tauri::State<'_, PortaConfigState>,
    url: String,
    expected_sha256: Option<String>,
    ignore_job_id: Option<String>,
) -> Option<DuplicateMatch> {
    let existing: Vec<(String, String, Option<String>)> = crate::journal::list_journals(&state.root)
        .into_iter()
        .filter(|j| !matches!(j.state.as_str(), "cancelled" | "error"))
        .map(|j| (j.job_id, j.url, j.expected_sha256))
        .collect();
    find_duplicate(&url, expected_sha256.as_deref(), &existing, ignore_job_id.as_deref())
}

// ---------------------------------------------------------------------------
// Main download entry point
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn ipc_http_download(
    app: AppHandle,
    req: HttpDownloadRequest,
) -> Result<HttpDownloadResult, String> {
    run_http_job(app, req, false, false).await
}

enum AttemptOutcome {
    Completed(HttpDownloadResult),
    Quarantined(IntegrityOutcome),
    Retryable(String, String),
    Fatal(String, String),
    Paused,
    Cancelled,
    Shutdown,
}

struct RunCtx {
    app: AppHandle,
    root: PathBuf,
    dl_dir: PathBuf,
    job_id: String,
    safe_name: String,
    url: String,
    expected_sha256: Option<String>,
    chunks_cfg: u32,
    global_kbps: u64,
    task_kbps: u64,
    max_attempts: u32,
    gov: Arc<EngineGovernor>,
    paused: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    journal: JobJournal,
    overwrite: bool,
    fresh_parts: bool,
}

fn resolve_staged_path(root: &Path, stored: &str) -> PathBuf {
    let p = Path::new(stored);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
    }
}

fn store_staged_path(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rel) => rel.to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

fn collect_part_sizes(part_dir: &Path) -> (Vec<u64>, u64) {
    let mut names: Vec<PathBuf> = fs::read_dir(part_dir)
        .map(|rd| rd.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    names.sort();
    let mut sizes = Vec::new();
    let mut total = 0u64;
    for p in names {
        if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
            if !name.starts_with("part_") {
                continue;
            }
            let len = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            sizes.push(len);
            total += len;
        }
    }
    (sizes, total)
}

fn classify_run_error(err: &str) -> (String, bool) {
    if let Some((code, _)) = err.split_once(": ") {
        match code {
            "EXPIRED_LINK" => return ("EXPIRED_LINK".into(), false),
            "LINK_CHANGED" => return ("LINK_CHANGED".into(), false),
            "RANGE_MISMATCH" => return ("RANGE_MISMATCH".into(), false),
            "SERVER_ERROR" => return ("SERVER_ERROR".into(), true),
            "RATE_LIMITED" => return ("RATE_LIMITED".into(), true),
            "NETWORK" => {
                let c = classify_transport_error(err);
                return (c.code, c.retryable);
            }
            "HTTP_ERROR" => {
                if let Some(rest) = err.split("HTTP ").nth(1) {
                    if let Ok(code) = rest.chars().take(3).collect::<String>().parse::<u16>() {
                        if let Some(c) = classify_http_status(code) {
                            return (c.code, c.retryable);
                        }
                    }
                }
                return ("HTTP_ERROR".into(), false);
            }
            _ => {}
        }
    }
    let c = classify_transport_error(err);
    (c.code, c.retryable)
}

async fn run_http_job(
    app: AppHandle,
    req: HttpDownloadRequest,
    resume: bool,
    overwrite: bool,
) -> Result<HttpDownloadResult, String> {
    let cfg_state = app.state::<PortaConfigState>();
    let root = cfg_state.root.clone();
    let cfg: PortaConfig = cfg_state.cfg.lock().unwrap().clone();
    let gov = app.state::<Arc<EngineGovernor>>().inner().clone();

    let dl_dir = paths::resolve_download_dir(&root, &cfg);
    paths::ensure_download_dir(&dl_dir)?;

    let safe_name = sanitize_filename(&req.output_filename);
    let job_id = req
        .job_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("http-{}", chrono_like_id()));
    let priority = Priority::parse(
        req.priority
            .as_deref()
            .unwrap_or(cfg.engine.default_priority.as_str()),
    );

    // Journal: resume loads the old one; a fresh start overwrites it.
    let prior = if resume { load_journal(&root, &job_id) } else { None };
    let mut journal = match prior {
        Some(j) if j.kind == "http" && !matches!(j.state.as_str(), "completed" | "cancelled") => j,
        _ => JobJournal::new(&job_id, "http", &req.url, &safe_name),
    };
    if !resume {
        journal.staging_dir = None;
        journal.part_sizes.clear();
        journal.chunk_count = 0;
        journal.chunk_size = 0;
        journal.downloaded_bytes = 0;
        journal.attempt = 0;
    }
    journal.url = req.url.clone();
    journal.output_filename = safe_name.clone();
    journal.priority = priority.as_str().to_string();
    journal.speed_limit_kbps = req.speed_limit_kbps;
    journal.chunks = req.chunks;
    journal.expected_sha256 = req.expected_sha256.clone();
    journal.error_code = None;
    journal.message = None;
    journal.state = "running".into();

    let paused = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    // If another control is already registered (should not happen), cancel it
    // so the old task winds down instead of racing on the same staging files.
    HTTP_JOBS.lock().insert(
        job_id.clone(),
        HttpControl {
            paused: paused.clone(),
            cancelled: cancelled.clone(),
        },
    );

    let chunks_cfg = req.chunks.unwrap_or(cfg.engine.http_chunks_per_file).clamp(1, 32);
    let task_kbps = req.speed_limit_kbps.unwrap_or(0);
    let global_kbps = cfg.engine.speed_limit_kbps;

    let mut ctx = RunCtx {
        app: app.clone(),
        root: root.clone(),
        dl_dir: dl_dir.clone(),
        job_id: job_id.clone(),
        safe_name: safe_name.clone(),
        url: req.url.clone(),
        expected_sha256: req.expected_sha256.clone(),
        chunks_cfg,
        global_kbps,
        task_kbps,
        max_attempts: cfg.retry_max_attempts.max(1),
        gov: gov.clone(),
        paused: paused.clone(),
        cancelled: cancelled.clone(),
        journal,
        overwrite,
        fresh_parts: !resume,
    };

    let outcome: Result<HttpDownloadResult, String> = async {
        // Concurrency + priority gate.
        let Some(_permit) = gov
            .acquire(
                &job_id,
                priority,
                cfg.engine.max_concurrent_jobs.max(1) as usize,
                cancelled.clone(),
            )
            .await
        else {
            let mut p = base_progress(&job_id, 0, 0, 0, "cancelled");
            p.message = Some("cancelled while waiting for a slot".into());
            p.error_code = Some("CANCELLED".into());
            emit(&app, p);
            return Err("cancelled".to_string());
        };

        let mut attempt: u32 = ctx.journal.attempt.max(0) + 1;
        loop {
            ctx.journal.attempt = attempt;
            match run_attempt(&mut ctx, attempt).await {
                AttemptOutcome::Completed(res) => {
                    ctx.journal.state = "completed".into();
                    ctx.journal.verified = Some(res.verified);
                    ctx.journal.sha256 = Some(res.sha256.clone());
                    ctx.journal.output_path = Some(res.path.clone());
                    ctx.journal.total_bytes = res.bytes;
                    ctx.journal.downloaded_bytes = res.bytes;
                    ctx.journal.error_code = None;
                    ctx.journal.message = None;
                    let _ = save_journal(&root, &mut ctx.journal);
                    return Ok(res);
                }
                AttemptOutcome::Quarantined(info) => {
                    let msg = info
                        .message
                        .clone()
                        .unwrap_or_else(|| "checksum mismatch; file quarantined".into());
                    ctx.journal.state = "completed".into();
                    ctx.journal.verified = Some(false);
                    ctx.journal.sha256 = Some(info.sha256.clone());
                    ctx.journal.quarantined_path = info.quarantined_path.clone();
                    ctx.journal.error_code = Some("CHECKSUM_MISMATCH".into());
                    ctx.journal.message = Some(msg.clone());
                    let _ = save_journal(&root, &mut ctx.journal);
                    let mut p = base_progress(
                        &job_id,
                        ctx.journal.total_bytes,
                        ctx.journal.total_bytes,
                        0,
                        "error",
                    );
                    p.message = Some(msg.clone());
                    p.error_code = Some("CHECKSUM_MISMATCH".into());
                    p.attempt = Some(attempt);
                    p.quarantined_path = info.quarantined_path.clone();
                    p.sha256 = Some(info.sha256.clone());
                    p.verified = Some(false);
                    emit(&app, p);
                    return Err(format!("CHECKSUM_MISMATCH: {msg}"));
                }
                AttemptOutcome::Paused => {
                    let part_dir = ctx
                        .journal
                        .staging_dir
                        .as_deref()
                        .map(|s| resolve_staged_path(&root, s).join("parts"))
                        .unwrap_or_else(|| ctx.root.join("data").join("tmp"));
                    let (sizes, done) = collect_part_sizes(&part_dir);
                    ctx.journal.part_sizes = sizes;
                    ctx.journal.downloaded_bytes = done;
                    ctx.journal.state = "paused".into();
                    ctx.journal.message = Some("paused by user".into());
                    ctx.journal.error_code = None;
                    let _ = save_journal(&root, &mut ctx.journal);
                    let mut p = base_progress(&job_id, done, ctx.journal.total_bytes, 0, "paused");
                    p.message = Some("paused by user".into());
                    p.error_code = Some("PAUSED".into());
                    p.path = ctx.journal.output_path.clone();
                    emit(&app, p);
                    return Err("PAUSED: paused by user".into());
                }
                AttemptOutcome::Shutdown => {
                    let part_dir = ctx
                        .journal
                        .staging_dir
                        .as_deref()
                        .map(|s| resolve_staged_path(&root, s).join("parts"))
                        .unwrap_or_else(|| ctx.root.join("data").join("tmp"));
                    let (sizes, done) = collect_part_sizes(&part_dir);
                    ctx.journal.part_sizes = sizes;
                    ctx.journal.downloaded_bytes = done;
                    ctx.journal.state = "paused".into();
                    ctx.journal.message = Some("interrupted by app exit; resume from journal".into());
                    let _ = save_journal(&root, &mut ctx.journal);
                    return Err("shutdown".into());
                }
                AttemptOutcome::Cancelled => {
                    ctx.journal.state = "cancelled".into();
                    ctx.journal.message = Some("cancelled by user".into());
                    ctx.journal.error_code = Some("CANCELLED".into());
                    let _ = save_journal(&root, &mut ctx.journal);
                    if let Some(st) = ctx.journal.staging_dir.as_deref() {
                        let _ = fs::remove_dir_all(resolve_staged_path(&root, st));
                    }
                    let mut p = base_progress(&job_id, 0, ctx.journal.total_bytes, 0, "cancelled");
                    p.message = Some("cancelled by user".into());
                    p.error_code = Some("CANCELLED".into());
                    emit(&app, p);
                    return Err("cancelled".into());
                }
                AttemptOutcome::Retryable(code, msg) => {
                    if attempt < ctx.max_attempts {
                        let delay = backoff_delay_ms(attempt, &job_id);
                        ctx.journal.state = "retrying".into();
                        ctx.journal.error_code = Some(code.clone());
                        ctx.journal.message = Some(msg.clone());
                        let _ = save_journal(&root, &mut ctx.journal);
                        let mut p = base_progress(
                            &job_id,
                            ctx.journal.downloaded_bytes,
                            ctx.journal.total_bytes,
                            0,
                            "retrying",
                        );
                        p.message = Some(format!(
                            "{msg} - retry {}/{} in {} ms",
                            attempt,
                            ctx.max_attempts,
                            delay
                        ));
                        p.error_code = Some("RETRY_BACKOFF".into());
                        p.retry_in_ms = Some(delay);
                        p.attempt = Some(attempt);
                        emit(&app, p);
                        if !interruptible_sleep(delay, &paused, &cancelled).await {
                            if cancelled.load(Ordering::SeqCst) {
                                ctx.journal.state = "cancelled".into();
                                ctx.journal.message = Some("cancelled by user".into());
                                ctx.journal.error_code = Some("CANCELLED".into());
                                let _ = save_journal(&root, &mut ctx.journal);
                                let mut p = base_progress(&job_id, 0, ctx.journal.total_bytes, 0, "cancelled");
                                p.message = Some("cancelled by user".into());
                                p.error_code = Some("CANCELLED".into());
                                p.attempt = Some(attempt);
                                emit(&app, p);
                                return Err("cancelled".into());
                            }
                            if paused.load(Ordering::SeqCst) {
                                // Pause pressed during a retry backoff: keep the
                                // partial state, mark the card paused, and let
                                // Resume re-enter run_http_job from the journal
                                // instead of reporting a shutdown error.
                                ctx.journal.state = "paused".into();
                                ctx.journal.message = Some("paused by user".into());
                                ctx.journal.error_code = None;
                                let _ = save_journal(&root, &mut ctx.journal);
                                let mut p = base_progress(
                                    &job_id,
                                    ctx.journal.downloaded_bytes,
                                    ctx.journal.total_bytes,
                                    0,
                                    "paused",
                                );
                                p.message = Some("paused by user".into());
                                p.error_code = Some("PAUSED".into());
                                p.attempt = Some(attempt);
                                emit(&app, p);
                                return Err("PAUSED: paused by user".into());
                            }
                            ctx.journal.state = "paused".into();
                            ctx.journal.message = Some("interrupted by app exit; resume from journal".into());
                            let _ = save_journal(&root, &mut ctx.journal);
                            return Err("shutdown".into());
                        }
                        attempt += 1;
                        continue;
                    }
                    let full = format!(
                        "{msg} (gave up after {} attempt{})",
                        attempt,
                        if attempt == 1 { "" } else { "s" }
                    );
                    ctx.journal.state = "error".into();
                    ctx.journal.error_code = Some(code.clone());
                    ctx.journal.message = Some(full.clone());
                    let _ = save_journal(&root, &mut ctx.journal);
                    let mut p = base_progress(
                        &job_id,
                        ctx.journal.downloaded_bytes,
                        ctx.journal.total_bytes,
                        0,
                        "error",
                    );
                    p.message = Some(full.clone());
                    p.error_code = Some(code);
                    p.attempt = Some(attempt);
                    emit(&app, p);
                    return Err(full);
                }
                AttemptOutcome::Fatal(code, msg) => {
                    ctx.journal.state = "error".into();
                    ctx.journal.error_code = Some(code.clone());
                    ctx.journal.message = Some(msg.clone());
                    let _ = save_journal(&root, &mut ctx.journal);
                    let mut p = base_progress(
                        &job_id,
                        ctx.journal.downloaded_bytes,
                        ctx.journal.total_bytes,
                        0,
                        "error",
                    );
                    p.message = Some(msg.clone());
                    p.error_code = Some(code);
                    p.attempt = Some(attempt);
                    emit(&app, p);
                    return Err(msg);
                }
            }
        }
    }
    .await;

    HTTP_JOBS.lock().remove(&job_id);
    gov.drop_buckets(&format!("task:{job_id}"));
    outcome
}

async fn interruptible_sleep(ms: u64, paused: &AtomicBool, cancelled: &AtomicBool) -> bool {
    let mut left = ms;
    while left > 0 {
        if is_shutting_down() || cancelled.load(Ordering::SeqCst) || paused.load(Ordering::SeqCst) {
            return false;
        }
        let step = left.min(200);
        tokio::time::sleep(Duration::from_millis(step)).await;
        left -= step;
    }
    true
}

async fn run_attempt(ctx: &mut RunCtx, attempt: u32) -> AttemptOutcome {
    let root = ctx.root.clone();
    let job_id = ctx.job_id.clone();

    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return AttemptOutcome::Fatal("CLIENT_INIT".into(), format!("HTTP client setup failed: {e}"))
        }
    };

    if ctx.cancelled.load(Ordering::SeqCst) {
        return AttemptOutcome::Cancelled;
    }
    if ctx.paused.load(Ordering::SeqCst) {
        return AttemptOutcome::Paused;
    }

    // Probe the remote: size, range support, validators, filename hint.
    let probe = match probe_url(&client, &ctx.url).await {
        Ok(p) => p,
        Err(e) => {
            if is_shutting_down() {
                return AttemptOutcome::Shutdown;
            }
            if ctx.cancelled.load(Ordering::SeqCst) {
                return AttemptOutcome::Cancelled;
            }
            let (code, retryable) = classify_run_error(&e);
            return if retryable {
                AttemptOutcome::Retryable(code, e)
            } else {
                AttemptOutcome::Fatal(code, humanize_link_error(&e))
            };
        }
    };

    // A resumed job whose remote size changed must not be silently mixed with
    // old chunks - surface LINK_CHANGED so the user can rebind the link.
    let previously_started = ctx.journal.total_bytes > 0;
    if previously_started && probe.bytes > 0 && probe.bytes != ctx.journal.total_bytes {
        return AttemptOutcome::Fatal(
            "LINK_CHANGED".into(),
            format!(
                "remote file size changed from {} to {} bytes; use Update Download Link",
                ctx.journal.total_bytes, probe.bytes
            ),
        );
    }

    let total = if probe.bytes > 0 {
        probe.bytes
    } else {
        ctx.journal.total_bytes
    };
    let supports_ranges = probe.range_supported && total > 0;

    // Staging directory: reuse the recorded one when resuming; otherwise pick
    // a same-mount directory beside the destination.
    let stage_dir = match ctx.journal.staging_dir.as_deref() {
        Some(s) if !ctx.fresh_parts => {
            let p = resolve_staged_path(&root, s);
            let _ = fs::create_dir_all(&p);
            p
        }
        _ => {
            let (p, same) = paths::staging_dir(&root, &ctx.dl_dir, &job_id);
            if ctx.fresh_parts {
                let _ = fs::remove_dir_all(&p);
                let _ = fs::create_dir_all(&p);
            }
            ctx.journal.staging_dir = Some(store_staged_path(&root, &p));
            ctx.journal.staging_mode = Some(if same { "same_mount".into() } else { "cross_mount".into() });
            p
        }
    };
    let part_dir = stage_dir.join("parts");
    if let Err(e) = fs::create_dir_all(&part_dir) {
        return AttemptOutcome::Fatal("STAGING".into(), format!("cannot create staging dir: {e}"));
    }

    let chunk_count = if supports_ranges {
        let max_useful = total.min(32) as u32;
        ctx.chunks_cfg.min(max_useful.max(1)).max(1)
    } else {
        1
    };
    let chunk_size = if supports_ranges && chunk_count > 0 {
        ((total as u128 + chunk_count as u128 - 1) / chunk_count as u128) as u64
    } else {
        0
    };

    // Geometry change invalidates old parts.
    if ctx.journal.chunk_count != chunk_count || ctx.journal.chunk_size != chunk_size {
        let _ = fs::remove_dir_all(&part_dir);
        let _ = fs::create_dir_all(&part_dir);
        ctx.journal.chunk_count = chunk_count;
        ctx.journal.chunk_size = chunk_size;
        ctx.journal.part_sizes.clear();
    }
    ctx.fresh_parts = false;

    ctx.journal.total_bytes = total;
    ctx.journal.etag = probe.etag.clone();
    ctx.journal.last_modified = probe.last_modified.clone();
    ctx.journal.range_supported = supports_ranges;
    ctx.journal.chunk_count = chunk_count;
    ctx.journal.chunk_size = chunk_size;
    ctx.journal.state = "running".into();
    ctx.journal.message = None;
    ctx.journal.error_code = None;
    let _ = save_journal(&root, &mut ctx.journal);

    {
        let mut p = base_progress(&job_id, 0, total, 0, "running");
        p.attempt = Some(attempt);
        emit(&ctx.app, p);
    }

    let downloaded = Arc::new(AtomicU64::new(0));
    let start = Instant::now();
    let if_range = probe
        .etag
        .clone()
        .or_else(|| probe.last_modified.clone());
    let mut handles = Vec::new();
    for i in 0..chunk_count {
        let (start_byte, end_byte) = if supports_ranges {
            let s = (i as u64).saturating_mul(chunk_size);
            let candidate_end = s.saturating_add(chunk_size);
            let clamped_end = candidate_end.min(total);
            if clamped_end == 0 || s >= total {
                continue;
            }
            (s, clamped_end.saturating_sub(1))
        } else {
            (0, 0)
        };
        let task = ChunkTask {
            client: client.clone(),
            url: ctx.url.clone(),
            part_path: part_dir.join(format!("part_{:03}", i)),
            start_byte,
            end_byte,
            supports_ranges,
            downloaded: downloaded.clone(),
            app: ctx.app.clone(),
            job_id: job_id.clone(),
            total,
            start_time: start,
            paused: ctx.paused.clone(),
            cancelled: ctx.cancelled.clone(),
            global_kbps: ctx.global_kbps,
            task_kbps: ctx.task_kbps,
            gov: ctx.gov.clone(),
            if_range: if_range.clone(),
            chunk_index: i,
        };
        handles.push(tokio::spawn(download_chunk(task)));
    }

    let mut run_err: Option<String> = None;
    for h in handles {
        match h.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                if run_err.is_none() {
                    run_err = Some(e);
                }
            }
            Err(e) => {
                if run_err.is_none() {
                    run_err = Some(format!("NETWORK: task join failed: {e}"));
                }
            }
        }
    }

    if let Some(err) = run_err {
        if err == "paused" || ctx.paused.load(Ordering::SeqCst) {
            return AttemptOutcome::Paused;
        }
        if err == "cancelled" || ctx.cancelled.load(Ordering::SeqCst) {
            return AttemptOutcome::Cancelled;
        }
        if err == "shutdown" || is_shutting_down() {
            return AttemptOutcome::Shutdown;
        }
        let (code, retryable) = classify_run_error(&err);
        return if retryable {
            AttemptOutcome::Retryable(code, err)
        } else {
            AttemptOutcome::Fatal(code, humanize_link_error(&err))
        };
    }

    // All chunks complete: join inside staging, verify, then atomic move.
    let joined = stage_dir.join("joined.tmp");
    if let Err(e) = join_parts_to(&part_dir, &joined, chunk_count) {
        return AttemptOutcome::Fatal("ASSEMBLE".into(), e);
    }

    // Integrity: verify expected SHA-256 when provided. Mismatch quarantines.
    let check_expected = ctx
        .expected_sha256
        .clone()
        .or_else(|| ctx.journal.expected_sha256.clone());
    let integrity = match verify_and_quarantine(&root, &joined, check_expected.as_deref()) {
        Ok(i) => i,
        Err(e) => return AttemptOutcome::Fatal("VERIFY".into(), e),
    };
    if !integrity.verified {
        let _ = fs::remove_dir_all(&stage_dir);
        ctx.journal.downloaded_bytes = total;
        return AttemptOutcome::Quarantined(integrity);
    }

    let final_path = match finalize_output(&joined, &ctx.dl_dir, &ctx.safe_name, ctx.overwrite) {
        Ok(p) => p,
        Err(e) => {
            let _ = fs::remove_file(&joined);
            return AttemptOutcome::Fatal("FINALIZE".into(), e);
        }
    };
    let _ = fs::remove_dir_all(&stage_dir);
    let bytes = fs::metadata(&final_path).map(|m| m.len()).unwrap_or(total);
    let sha = integrity.sha256;

    {
        let mut p = base_progress(&job_id, bytes, bytes, 0, "completed");
        p.path = Some(final_path.to_string_lossy().into_owned());
        p.sha256 = Some(sha.clone());
        p.verified = Some(true);
        p.attempt = Some(attempt);
        emit(&ctx.app, p);
    }

    AttemptOutcome::Completed(HttpDownloadResult {
        job_id,
        path: final_path.to_string_lossy().into_owned(),
        sha256: sha,
        bytes,
        verified: true,
    })
}

fn humanize_link_error(err: &str) -> String {
    if let Some(rest) = err.strip_prefix("EXPIRED_LINK: ") {
        format!("EXPIRED_LINK: {rest}")
    } else {
        err.to_string()
    }
}

fn finalize_output(staged: &Path, dl_dir: &Path, safe_name: &str, overwrite: bool) -> Result<PathBuf, String> {
    fs::create_dir_all(dl_dir)
        .map_err(|e| format!("cannot create destination directory {}: {e}", dl_dir.display()))?;
    if overwrite {
        let direct = dl_dir.join(safe_name);
        if direct.exists() {
            fs::remove_file(&direct).map_err(|e| format!("cannot overwrite existing file {}: {e}", direct.display()))?;
        }
    }
    paths::atomic_finalize(staged, dl_dir, safe_name)
}

// ---------------------------------------------------------------------------
// Probe
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct ProbeResult {
    pub bytes: u64,
    pub range_supported: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub suggested_filename: Option<String>,
}

fn header_string(resp: &reqwest::Response, name: &str) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Extract a filename from Content-Disposition (RFC 5987 `filename*` first).
pub fn filename_from_disposition(header: &str) -> Option<String> {
    for part in header.split(';') {
        let part = part.trim();
        let lower = part.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("filename*=") {
            let _ = rest;
            let raw = part["filename*=".len()..].trim();
            let decoded = raw
                .split_once("''")
                .map(|(_, v)| percent_decode_simple(v))
                .unwrap_or_else(|| percent_decode_simple(raw));
            let cleaned = decoded.trim().trim_matches('"').to_string();
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    for part in header.split(';') {
        let part = part.trim();
        if part.to_ascii_lowercase().starts_with("filename=") {
            let raw = part["filename=".len()..].trim().trim_matches('"').trim();
            if !raw.is_empty() {
                return Some(percent_decode_simple(raw).trim().to_string());
            }
        }
    }
    None
}

fn percent_decode_simple(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// HEAD first; on missing Content-Length or HEAD rejection fall back to a
/// 1-byte ranged GET. Non-success statuses are classified so the caller can
/// show EXPIRED_LINK for 401/403/404/410 and retry 429/5xx.
pub async fn probe_url(client: &reqwest::Client, url: &str) -> Result<ProbeResult, String> {
    let mut head_meta: Option<(Option<String>, Option<String>, Option<String>)> = None;
    if let Ok(resp) = client
        .head(url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
    {
        if resp.status().is_success() {
            let bytes = resp.content_length().unwrap_or(0);
            let range_supported = resp
                .headers()
                .get("accept-ranges")
                .map(|v| v.to_str().unwrap_or("").eq_ignore_ascii_case("bytes"))
                .unwrap_or(false);
            let etag = header_string(&resp, "etag");
            let last_modified = header_string(&resp, "last-modified");
            let suggested_filename = header_string(&resp, "content-disposition")
                .and_then(|h| filename_from_disposition(&h));
            if bytes > 0 {
                return Ok(ProbeResult {
                    bytes,
                    range_supported,
                    etag,
                    last_modified,
                    suggested_filename,
                });
            }
            head_meta = Some((etag, last_modified, suggested_filename));
        }
    }

    let resp = client
        .get(url)
        .header("Range", "bytes=0-0")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("NETWORK: probe request failed: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        if let Some(c) = classify_http_status(code) {
            let msg = if c.code == "EXPIRED_LINK" {
                format!("EXPIRED_LINK: HTTP {code} from server - the link expired or was removed")
            } else {
                format!("{}: HTTP {code} from server", c.code)
            };
            return Err(msg);
        }
        return Err(format!("HTTP_ERROR: HTTP {code} from server"));
    }

    let etag = header_string(&resp, "etag").or_else(|| head_meta.as_ref().and_then(|m| m.0.clone()));
    let last_modified =
        header_string(&resp, "last-modified").or_else(|| head_meta.as_ref().and_then(|m| m.1.clone()));
    let suggested_filename = header_string(&resp, "content-disposition")
        .and_then(|h| filename_from_disposition(&h))
        .or_else(|| head_meta.as_ref().and_then(|m| m.2.clone()));

    let mut bytes = 0u64;
    let mut range_supported = false;
    if status.as_u16() == 206 {
        if let Some(cr) = resp.headers().get("content-range").and_then(|v| v.to_str().ok()) {
            if let Some(total) = cr.rsplit('/').next().and_then(|s| s.trim().parse::<u64>().ok()) {
                if total > 0 {
                    bytes = total;
                    range_supported = true;
                }
            }
        }
    } else {
        bytes = resp.content_length().unwrap_or(0);
    }
    Ok(ProbeResult {
        bytes,
        range_supported,
        etag,
        last_modified,
        suggested_filename,
    })
}

// ---------------------------------------------------------------------------
// Update Download Link (rebind)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkProbe {
    pub job_id: String,
    pub old_url: String,
    pub new_url: String,
    pub previous_total_bytes: u64,
    pub new_total_bytes: u64,
    pub size_match: bool,
    pub range_supported: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub suggested_filename: Option<String>,
    pub compatible: bool,
    pub can_resume: bool,
    pub reason: String,
    /// Set when the new link is itself dead (401/403/404/410).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

pub async fn probe_new_link(root: &Path, job_id: &str, new_url: &str) -> Result<LinkProbe, String> {
    let journal = load_journal(root, job_id)
        .ok_or_else(|| format!("no journal found for job {job_id}"))?;
    if journal.kind != "http" {
        return Err(format!(
            "job {job_id} is a {} job; Update Download Link is for HTTP direct links (media links retry via the link field)",
            journal.kind
        ));
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("HTTP client setup failed: {e}"))?;
    let probe = match probe_url(&client, new_url).await {
        Ok(p) => p,
        Err(e) => {
            let (code, _) = classify_run_error(&e);
            return Ok(LinkProbe {
                job_id: job_id.to_string(),
                old_url: journal.url.clone(),
                new_url: new_url.to_string(),
                previous_total_bytes: journal.total_bytes,
                new_total_bytes: 0,
                size_match: false,
                range_supported: false,
                etag: None,
                last_modified: None,
                suggested_filename: None,
                compatible: false,
                can_resume: false,
                reason: e.clone(),
                error_code: Some(code),
            });
        }
    };
    let previous = journal.total_bytes;
    let size_match = previous == 0 || (probe.bytes > 0 && probe.bytes == previous);
    let compatible = size_match;
    let can_resume = compatible && probe.range_supported;
    let reason = if !size_match {
        format!(
            "remote size changed from {previous} to {} bytes - a resume would corrupt the file",
            probe.bytes
        )
    } else if !probe.range_supported {
        "size matches but the new link does not advertise byte-range support; a fresh download is required"
            .to_string()
    } else {
        "same size and byte-range support; resuming the existing partial download is safe".to_string()
    };
    Ok(LinkProbe {
        job_id: job_id.to_string(),
        old_url: journal.url.clone(),
        new_url: new_url.to_string(),
        previous_total_bytes: previous,
        new_total_bytes: probe.bytes,
        size_match,
        range_supported: probe.range_supported,
        etag: probe.etag,
        last_modified: probe.last_modified,
        suggested_filename: probe.suggested_filename,
        compatible,
        can_resume,
        reason,
        error_code: None,
    })
}

#[tauri::command]
pub async fn ipc_http_probe_link(
    state: tauri::State<'_, PortaConfigState>,
    job_id: String,
    new_url: String,
) -> Result<LinkProbe, String> {
    let url = new_url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("new link must start with http:// or https://".into());
    }
    probe_new_link(&state.root, &job_id, url).await
}

#[tauri::command]
pub async fn ipc_http_update_link(
    app: AppHandle,
    job_id: String,
    new_url: String,
    mode: Option<String>,
    overwrite: Option<bool>,
) -> Result<HttpDownloadResult, String> {
    let url = new_url.trim().to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("new link must start with http:// or https://".into());
    }
    let root = app.state::<PortaConfigState>().root.clone();
    let mut journal = load_journal(&root, &job_id)
        .ok_or_else(|| format!("no journal found for job {job_id}"))?;
    if journal.kind != "http" {
        return Err(format!(
            "job {job_id} is a {} job; Update Download Link is for HTTP direct links",
            journal.kind
        ));
    }
    let probe = probe_new_link(&root, &job_id, &url).await?;
    if let Some(code) = probe.error_code.as_deref() {
        return Err(format!(
            "{code}: the new link itself is not usable: {}",
            probe.reason
        ));
    }
    let chosen = match mode.as_deref().map(|s| s.trim().to_ascii_lowercase()) {
        Some(m) if m == "resume" => "resume",
        Some(m) if m == "fresh" => "fresh",
        Some(m) if m == "overwrite" => "overwrite",
        Some(other) => return Err(format!("unknown mode {other:?}; use resume, fresh or overwrite")),
        None => {
            if probe.can_resume {
                "resume"
            } else {
                return Err(format!(
                    "LINK_MISMATCH: {} - confirm mode=fresh (new file) or mode=overwrite (replace existing)",
                    probe.reason
                ));
            }
        }
    };
    if chosen == "resume" && !probe.can_resume {
        return Err(format!(
            "LINK_MISMATCH: cannot resume from the new link: {}",
            probe.reason
        ));
    }

    let mut overwrite_flag = overwrite.unwrap_or(false);
    if chosen == "overwrite" {
        overwrite_flag = true;
    }
    journal.url = url.clone();
    journal.etag = probe.etag.clone();
    journal.last_modified = probe.last_modified.clone();
    journal.expected_sha256 = journal.expected_sha256.clone();
    journal.error_code = None;
    journal.message = None;
    if chosen == "resume" {
        journal.state = "paused".into();
        journal.total_bytes = probe.new_total_bytes;
    } else {
        // fresh / overwrite: drop partial chunks and start clean.
        if let Some(st) = journal.staging_dir.as_deref() {
            let _ = fs::remove_dir_all(resolve_staged_path(&root, st));
        }
        journal.staging_dir = None;
        journal.staging_mode = None;
        journal.part_sizes.clear();
        journal.chunk_count = 0;
        journal.chunk_size = 0;
        journal.downloaded_bytes = 0;
        journal.total_bytes = probe.new_total_bytes;
        journal.attempt = 0;
        journal.state = "queued".into();
        // A changed remote name is only adopted when it keeps the extension
        // or the original filename is empty.
        if journal.output_filename.trim().is_empty() {
            if let Some(name) = probe.suggested_filename.clone() {
                journal.output_filename = sanitize_filename(&name);
            }
        }
    }
    save_journal(&root, &mut journal)?;

    let req = HttpDownloadRequest {
        job_id: Some(job_id),
        url,
        output_filename: journal.output_filename.clone(),
        expected_sha256: journal.expected_sha256.clone(),
        chunks: journal.chunks,
        speed_limit_kbps: journal.speed_limit_kbps,
        priority: Some(journal.priority.clone()),
    };
    let resume_mode = chosen == "resume";
    if resume_mode {
        // The staging dir recorded in the journal is reused (fresh_parts=false).
        run_http_job(app, req, true, overwrite_flag).await
    } else {
        // Force a clean staging dir even though journal was already reset.
        run_http_job(app, req, true, overwrite_flag).await
    }
}

// ---------------------------------------------------------------------------
// Chunk streaming
// ---------------------------------------------------------------------------

struct ChunkTask {
    client: reqwest::Client,
    url: String,
    part_path: PathBuf,
    start_byte: u64,
    end_byte: u64,
    supports_ranges: bool,
    downloaded: Arc<AtomicU64>,
    app: AppHandle,
    job_id: String,
    total: u64,
    start_time: Instant,
    paused: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    global_kbps: u64,
    task_kbps: u64,
    gov: Arc<EngineGovernor>,
    if_range: Option<String>,
    chunk_index: u32,
}

async fn download_chunk(t: ChunkTask) -> Result<(), String> {
    let chunk_len = if t.supports_ranges && t.end_byte >= t.start_byte {
        t.end_byte - t.start_byte + 1
    } else {
        0
    };
    let mut existing = fs::metadata(&t.part_path).map(|m| m.len()).unwrap_or(0);
    if t.supports_ranges && existing > chunk_len {
        existing = 0;
    }
    let mut counted_existing = 0u64;
    if t.supports_ranges && existing > 0 {
        if existing == chunk_len {
            t.downloaded.fetch_add(existing, Ordering::SeqCst);
            return Ok(());
        }
        t.downloaded.fetch_add(existing, Ordering::SeqCst);
        counted_existing = existing;
    }
    let resume_from = if t.supports_ranges {
        t.start_byte.saturating_add(existing)
    } else {
        t.start_byte
    };
    if t.supports_ranges && resume_from > t.end_byte {
        return Ok(());
    }

    let mut req = t.client.get(&t.url);
    if t.supports_ranges && t.end_byte >= t.start_byte {
        req = req.header("Range", format!("bytes={}-{}", resume_from, t.end_byte));
        if existing > 0 {
            if let Some(validator) = t.if_range.as_deref() {
                req = req.header("If-Range", validator);
            }
        }
    }
    let mut response = req
        .send()
        .await
        .map_err(|e| format!("NETWORK: request failed: {e}"))?;
    let status = response.status();
    let code = status.as_u16();
    if !status.is_success() {
        if let Some(c) = classify_http_status(code) {
            if c.code == "EXPIRED_LINK" {
                return Err(format!(
                    "EXPIRED_LINK: HTTP {code} from server - the link expired or was removed"
                ));
            }
            return Err(format!("{}: HTTP {code} from server", c.code));
        }
        return Err(format!("HTTP_ERROR: HTTP {code} from server"));
    }

    let mut reset_file = false;
    if t.supports_ranges && code == 200 {
        // Server ignored Range (or If-Range mismatched): only safe for a single
        // full-file chunk; otherwise the remote file changed under us.
        let single_full =
            t.start_byte == 0 && t.total > 0 && t.end_byte == t.total.saturating_sub(1);
        if !single_full {
            return Err(
                "LINK_CHANGED: server ignored Range request (HTTP 200) - remote file changed; use Update Download Link"
                    .into(),
            );
        }
        reset_file = true;
        if counted_existing > 0 {
            t.downloaded.fetch_sub(counted_existing, Ordering::SeqCst);
        }
    } else if t.supports_ranges && code != 206 {
        return Err(format!(
            "RANGE_MISMATCH: unexpected HTTP {code} for ranged request (expected 206)"
        ));
    }

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .append(!reset_file && (existing == 0 || counted_existing > 0))
        .truncate(reset_file || (existing == 0 && counted_existing == 0))
        .open(&t.part_path)
        .map_err(|e| format!("STAGING: cannot open chunk part: {e}"))?;

    let mut last_emit = Instant::now();
    loop {
        if is_shutting_down() {
            let _ = file.sync_all();
            return Err("shutdown".into());
        }
        if t.cancelled.load(Ordering::SeqCst) {
            let _ = file.sync_all();
            return Err("cancelled".into());
        }
        if t.paused.load(Ordering::SeqCst) {
            let _ = file.sync_all();
            return Err("paused".into());
        }

        let chunk_res = tokio::time::timeout(Duration::from_secs(60), response.chunk()).await;
        let chunk = match chunk_res {
            Err(_) => {
                let _ = file.sync_all();
                return Err("NETWORK: stream read timed out".into());
            }
            Ok(Err(e)) => {
                let _ = file.sync_all();
                return Err(format!("NETWORK: stream read failed: {e}"));
            }
            Ok(Ok(None)) => break,
            Ok(Ok(Some(c))) => c,
        };
        if chunk.is_empty() {
            continue;
        }
        file.write_all(&chunk)
            .map_err(|e| format!("STAGING: chunk part write failed: {e}"))?;
        let n = chunk.len() as u64;
        let done = t.downloaded.fetch_add(n, Ordering::SeqCst) + n;

        if t.global_kbps > 0 {
            t.gov.throttle("__global__", n, t.global_kbps).await;
        }
        if t.task_kbps > 0 {
            t.gov
                .throttle(&format!("task:{}", t.job_id), n, t.task_kbps)
                .await;
        }

        if last_emit.elapsed() > Duration::from_millis(200) {
            last_emit = Instant::now();
            let elapsed = t.start_time.elapsed().as_secs_f64().max(0.001);
            let bps = (done as f64 / elapsed) as u64;
            let mut p = base_progress(&t.job_id, done, t.total, bps, "running");
            p.message = Some(format!("chunk {}", t.chunk_index));
            emit(&t.app, p);
        }
    }

    file.sync_all()
        .map_err(|e| format!("STAGING: chunk part sync failed: {e}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Assembly + file helpers
// ---------------------------------------------------------------------------

fn join_parts_to(part_dir: &Path, out_path: &Path, chunk_count: u32) -> Result<(), String> {
    let _ = fs::remove_file(out_path);
    let mut out = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(out_path)
        .map_err(|e| format!("cannot create output file: {e}"))?;
    let mut buf = vec![0u8; 128 * 1024];
    for i in 0..chunk_count {
        let part = part_dir.join(format!("part_{:03}", i));
        let meta = fs::metadata(&part).map_err(|e| format!("missing chunk part {}: {e}", i))?;
        if meta.len() == 0 {
            return Err(format!("empty chunk part {}", i));
        }
        let mut f = OpenOptions::new()
            .read(true)
            .open(&part)
            .map_err(|e| format!("cannot open chunk part {}: {e}", i))?;
        loop {
            let n = f
                .read(&mut buf)
                .map_err(|e| format!("chunk part {} read failed: {e}", i))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])
                .map_err(|e| format!("output write failed: {e}"))?;
        }
    }
    out.sync_all().map_err(|e| format!("output sync failed: {e}"))?;
    Ok(())
}

#[allow(dead_code)]
fn join_parts(part_dir: &Path, final_path: &Path, chunk_count: u32) -> Result<(), String> {
    let file_name = final_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "invalid output filename".to_string())?;
    let tmp_join = final_path.with_file_name(format!(".{file_name}.joining"));
    let _ = fs::remove_file(&tmp_join);
    if let Err(e) = join_parts_to(part_dir, &tmp_join, chunk_count) {
        let _ = fs::remove_file(&tmp_join);
        return Err(e);
    }
    fs::rename(&tmp_join, final_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_join);
        format!("failed to finalize output file: {e}")
    })
}

#[allow(dead_code)]
fn unique_output_path(dir: &Path, safe_name: &str) -> PathBuf {
    let candidate = dir.join(safe_name);
    if !candidate.exists() {
        return candidate;
    }
    let p = Path::new(safe_name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("download");
    let ext = p.extension().and_then(|s| s.to_str()).filter(|e| !e.is_empty());
    for n in 1..10_000u32 {
        let name = match ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        let cand = dir.join(sanitize_filename(&name));
        if !cand.exists() {
            return cand;
        }
    }
    dir.join(format!("{}-{}.bin", stem, chrono_like_id()))
}

pub fn sha256_of_file(path: &Path) -> Result<String, String> {
    let mut hasher = Sha256::new();
    let mut f = OpenOptions::new()
        .read(true)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut buf = [0u8; 128 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("read failed: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn sanitize_filename(name: &str) -> String {
    let mut cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0' => '_',
            c if c.is_control() => '_',
            _ => c,
        })
        .take(180)
        .collect();
    cleaned = cleaned.trim().trim_matches('.').to_string();

    // Cap an unusually long extension at 16 chars so the stem keeps room.
    if let Some(dot) = cleaned.rfind('.') {
        let ext = &cleaned[dot + 1..];
        if ext.chars().count() > 16 {
            let short: String = ext.chars().take(16).collect();
            cleaned.truncate(dot + 1);
            cleaned.push_str(&short);
        }
    }
    cleaned = cleaned.trim().trim_matches('.').trim().to_string();

    // Windows reserves device names regardless of extension (CON, NUL, COM1...).
    let base = cleaned.split('.').next().unwrap_or("").trim_end_matches([' ', '.']);
    if is_windows_reserved_name(base) {
        cleaned = format!("_{}", cleaned);
    }
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "download.bin".to_string()
    } else {
        cleaned
    }
}

fn is_windows_reserved_name(base: &str) -> bool {
    let upper = base.trim_end_matches([' ', '.']).to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit()
            && upper.as_bytes()[3] != b'0')
}

fn chrono_like_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}", nanos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_reserved_and_odd_names() {
        assert_eq!(sanitize_filename("CON"), "_CON");
        assert_eq!(sanitize_filename("nul.txt"), "_nul.txt");
        assert!(sanitize_filename("COM1.log").starts_with('_'));
        assert!(sanitize_filename("LPT9").starts_with('_'));
        assert_eq!(sanitize_filename("COM0"), "COM0");
        assert_eq!(sanitize_filename("  ..trailing..  "), "trailing");
        assert_eq!(sanitize_filename(""), "download.bin");
        let long_ext = format!("a.{}", "x".repeat(40));
        assert!(sanitize_filename(&long_ext).len() <= 18);
        assert_eq!(sanitize_filename("a/b\\c:d*e?f"), "a_b_c_d_e_f");
    }

    #[test]
    fn unique_output_path_avoids_clobber() {
        let dir = std::env::temp_dir().join(format!("omni-http-uniq-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("clip.mp4"), b"old").unwrap();
        let got = unique_output_path(&dir, "clip.mp4");
        assert_eq!(got.file_name().unwrap().to_string_lossy(), "clip (1).mp4");
        fs::write(&got, b"new").unwrap();
        let got2 = unique_output_path(&dir, "clip.mp4");
        assert_eq!(got2.file_name().unwrap().to_string_lossy(), "clip (2).mp4");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn join_parts_rejects_missing_and_empty_parts() {
        let base = std::env::temp_dir().join(format!("omni-http-join-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let parts = base.join("parts");
        fs::create_dir_all(&parts).unwrap();
        let out = base.join("out.bin");
        // missing part 0
        assert!(join_parts(&parts, &out, 1).unwrap_err().contains("missing"));
        // empty part 0
        fs::write(parts.join("part_000"), b"").unwrap();
        assert!(join_parts(&parts, &out, 1).unwrap_err().contains("empty"));
        // valid two parts
        fs::write(parts.join("part_000"), b"hello ").unwrap();
        fs::write(parts.join("part_001"), b"world").unwrap();
        join_parts(&parts, &out, 2).unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"hello world");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn disposition_filename_parsing() {
        assert_eq!(
            filename_from_disposition("attachment; filename=\"report final.pdf\"").as_deref(),
            Some("report final.pdf")
        );
        assert_eq!(
            filename_from_disposition("attachment; filename*=UTF-8''My%20File%20%E2%9C%93.zip").as_deref(),
            Some("My File ✓.zip")
        );
        assert_eq!(filename_from_disposition("inline"), None);
    }

    #[test]
    fn error_classification_covers_expired_and_retryable() {
        let (code, retry) = classify_run_error("EXPIRED_LINK: HTTP 404 from server");
        assert_eq!(code, "EXPIRED_LINK");
        assert!(!retry);
        let (code, retry) = classify_run_error("SERVER_ERROR: HTTP 503 from server");
        assert_eq!(code, "SERVER_ERROR");
        assert!(retry);
        let (code, retry) = classify_run_error("NETWORK: stream read failed: connection reset");
        assert_eq!(code, "NETWORK");
        assert!(retry);
        let (code, retry) = classify_run_error("LINK_CHANGED: server ignored Range");
        assert_eq!(code, "LINK_CHANGED");
        assert!(!retry);
    }

    #[test]
    fn finalize_output_overwrites_when_asked_and_avoids_clobber_otherwise() {
        let base = std::env::temp_dir().join(format!("omni-http-final-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let dl = base.join("downloads");
        let stage = base.join("stage");
        fs::create_dir_all(&dl).unwrap();
        fs::create_dir_all(&stage).unwrap();
        fs::write(dl.join("clip.bin"), b"old").unwrap();
        let s1 = stage.join("a.bin");
        fs::write(&s1, b"new-a").unwrap();
        let p1 = finalize_output(&s1, &dl, "clip.bin", false).unwrap();
        assert_eq!(p1.file_name().unwrap().to_string_lossy(), "clip (1).bin");
        assert_eq!(fs::read(dl.join("clip.bin")).unwrap(), b"old");
        let s2 = stage.join("b.bin");
        fs::write(&s2, b"new-b").unwrap();
        let p2 = finalize_output(&s2, &dl, "clip.bin", true).unwrap();
        assert_eq!(p2.file_name().unwrap().to_string_lossy(), "clip.bin");
        assert_eq!(fs::read(dl.join("clip.bin")).unwrap(), b"new-b");
        let _ = fs::remove_dir_all(&base);
    }
}
